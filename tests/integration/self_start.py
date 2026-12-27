"""Run python3 tests/integration/self_start.py target/debug/rproxy on Unix."""
import http.client
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
from contextlib import closing, contextmanager
from pathlib import Path

from meridian_lifecycle import MODEL, alive, install_fixture, pids, routed, running, unused_ports, wait_for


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


def connect(cmd_env, binary):
    result = subprocess.run([binary, "settings"], env=cmd_env, input="c\n3\ny\nq\n", text=True,
                            capture_output=True, timeout=30)
    assert result.returncode == 0, (result.stdout, result.stderr)
    # With nothing to change there is no question, so the menu reads the "y" as a choice.
    expected = "Error: Choose one of the displayed actions\n" if "Already connected." in result.stdout else ""
    assert result.stderr == expected, result.stderr
    return result.stdout


def claude_connect_adds_one_startup_hook(binary):
    with profile(binary) as (state, env, cmd, port):
        env = {**env, "CLAUDE_CONFIG_DIR": str(state / "claude")}
        settings = state / "claude" / "settings.json"
        settings.parent.mkdir()
        mine = {"hooks": [{"type": "command", "command": "echo mine"}]}
        settings.write_text(json.dumps({"hooks": {"SessionStart": [mine]}}))
        assert "SessionStart hook" in connect(env, binary)
        first = settings.read_text()
        groups = json.loads(first)["hooks"]["SessionStart"]
        assert groups[0] == mine and len(groups) == 2, groups
        assert "Already connected." in connect(env, binary)
        assert settings.read_text() == first

        # A connect for another listener replaces the hook rather than adding a second.
        connect({**env, "PROXY_ADDR": "127.0.0.1:9"}, binary)
        assert len(json.loads(settings.read_text())["hooks"]["SessionStart"]) == 2
        connect(env, binary)

        [command] = [hook["command"] for hook in json.loads(settings.read_text())["hooks"]["SessionStart"][1]["hooks"]]

        def session_start():
            result = subprocess.run(["sh", "-c", command], env={"PATH": env["PATH"], "HOME": env["HOME"],
                                    "XDG_CONFIG_HOME": env["XDG_CONFIG_HOME"], "TEST_STATE": env["TEST_STATE"],
                                    "MERIDIAN_ADDR": env["MERIDIAN_ADDR"]},
                                    capture_output=True, text=True, timeout=90)
            assert (result.returncode, result.stdout, result.stderr) == (0, "", ""), result

        session_start()
        assert routed(port)
        ok(cmd("stop"))
        session_start()
        assert "stopped" in ok(cmd("status")).stdout


def route_commands_start_the_server(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("route", "explain", "genius"))
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            pass


def setup_starts_meridian(binary):
    with profile(binary) as (state, env, cmd, port):
        (state / "rproxy" / "settings.json").write_text(json.dumps({"version": 1, "connections": {}, "routes": {}}))
        rows = json.loads(ok(cmd("models", "--json")).stdout)
        assert "available" in json.dumps(rows) and MODEL in json.dumps(rows), rows
        [owned] = pids(state)
        ok(cmd("stop"))
        assert not alive(owned), "the daemon did not own the Meridian it started"
        # A server stopped on purpose stays stopped.
        assert "unreachable" in ok(cmd("models", "--json")).stdout
        assert len(pids(state)) == 1


def external_meridian_death_costs_no_request(binary):
    with profile(binary) as (state, env, cmd, port):
        upstream = env["MERIDIAN_ADDR"].split(":")[1]
        with running([str(state / "meridian")], {**env, "MERIDIAN_PORT": upstream}) as external:
            wait_for((state / "ready").exists, external, "external Meridian")
            ok(cmd("ensure"))
            assert routed(port) == external.pid
            external.terminate()
            external.wait(5)
            replacement = routed(port)
            assert replacement not in (None, external.pid), "the first request after the loss failed"


def meridian_found_without_path(binary):
    with profile(binary) as (state, env, cmd, port):
        folder = state / ".npm-global" / "bin"
        folder.mkdir(parents=True)
        (state / "meridian").rename(folder / "meridian")
        ok(cmd("ensure", PATH="/usr/bin:/bin"))
        assert routed(port) == pids(state)[0]


def missing_meridian_keeps_other_routes(binary):
    with profile(binary) as (state, env, cmd, port):
        (state / "meridian").unlink()
        ok(cmd("ensure", PATH="/usr/bin:/bin"))
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
            conn.request("GET", "/v1/models")
            assert conn.getresponse().status == 200


CASES = [
    setup_starts_meridian,
    external_meridian_death_costs_no_request,
    meridian_found_without_path,
    missing_meridian_keeps_other_routes,
    claude_connect_adds_one_startup_hook,
    route_commands_start_the_server,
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
