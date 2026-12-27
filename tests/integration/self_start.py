"""Run python3 tests/integration/self_start.py target/debug/rproxy on Unix."""
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

from meridian_lifecycle import MODEL, alive, install_fixture, pids, routed, unused_ports, wait_for


@contextmanager
def profile(binary):
    """A disposable profile with one Meridian route. Stops whatever it started."""
    with tempfile.TemporaryDirectory() as temp:
        state = Path(temp)
        install_fixture(state)
        proxy_port, upstream_port = unused_ports()
        env = {
            "PATH": f"{temp}:{os.environ['PATH']}", "HOME": temp, "XDG_CONFIG_HOME": temp,
            "TEST_STATE": temp, "PROXY_ADDR": f"127.0.0.1:{proxy_port}",
            "MERIDIAN_ADDR": f"127.0.0.1:{upstream_port}",
        }
        config = state / "rproxy" / "settings.json"
        config.parent.mkdir()
        config.write_text(json.dumps({"aliases": {"genius": {"primary": {"provider": "meridian", "model": MODEL}}}}))

        def cmd(*args, **overrides):
            return subprocess.run([binary, *args], env={**env, **overrides}, text=True,
                                  capture_output=True, timeout=90)

        try:
            yield state, env, cmd, proxy_port
        finally:
            cmd("stop")
            for pid in pids(state):
                if alive(pid):
                    os.kill(pid, signal.SIGTERM)


def ok(result):
    assert result.returncode == 0, (result.args, result.stdout, result.stderr)
    return result


def ensure_starts_a_stopped_server(binary):
    with profile(binary) as (state, env, cmd, port):
        result = ok(cmd("ensure"))
        assert result.stdout == "" and result.stderr == "", result
        assert routed(port) == pids(state)[0]
        ok(cmd("ensure"))
        assert len(pids(state)) == 1


def concurrent_ensure_gives_one_server(binary):
    with profile(binary) as (state, env, cmd, port):
        callers = [subprocess.Popen([binary, "ensure"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                   for _ in range(20)]
        for caller in callers:
            _, err = caller.communicate(timeout=90)
            assert caller.returncode == 0, err
        assert len(pids(state)) == 1


def ensure_respects_stop_until_start(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("stop"))
        refused = cmd("ensure")
        assert refused.returncode != 0 and "rproxy start" in refused.stderr, refused
        assert not pids(state)
        ok(cmd("start"))
        ok(cmd("restart"))
        ok(cmd("ensure"))


def stop_from_another_boot_is_ignored(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("stop"))
        [marker] = (state / "rproxy").glob("stopped-*")
        marker.write_text("00000000-0000-0000-0000-000000000000")
        ok(cmd("ensure"))
        assert routed(port)


def ensure_leaves_a_foreign_listener(binary):
    with profile(binary) as (state, env, cmd, port):
        with socket.socket() as claimed:
            claimed.bind(("127.0.0.1", port))
            claimed.listen()
            result = cmd("ensure")
            assert result.returncode != 0 and result.stderr.startswith("Error:"), result
            assert len(result.stderr.strip().splitlines()) == 1, result.stderr
            with socket.create_connection(claimed.getsockname(), timeout=1):
                pass


def ensure_keeps_profiles_apart(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        other, _ = unused_ports()
        ok(cmd("ensure", PROXY_ADDR=f"127.0.0.1:{other}"))
        with socket.create_connection(("127.0.0.1", other), timeout=1):
            pass
        ok(cmd("stop", PROXY_ADDR=f"127.0.0.1:{other}"))
        assert routed(port)


CASES = [
    ensure_starts_a_stopped_server,
    concurrent_ensure_gives_one_server,
    ensure_respects_stop_until_start,
    stop_from_another_boot_is_ignored,
    ensure_leaves_a_foreign_listener,
    ensure_keeps_profiles_apart,
]


def main(binary):
    binary = str(Path(binary).resolve())
    wanted = sys.argv[2:]
    for case in CASES:
        if wanted and case.__name__ not in wanted:
            continue
        case(binary)
        print(f"ok {case.__name__}")


if __name__ == "__main__":
    main(sys.argv[1])
