"""Run python3 tests/integration/background_control.py target/debug/rproxy on Unix."""
import fcntl
import os
import json
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from meridian_lifecycle import MODEL, alive, install_fixture, pids, running, unused_ports, wait_for


def owner_lock(env):
    """The lock file of a profile, by the rule in src/service.rs."""
    value = 0xcbf29ce484222325
    for byte in f"{env['XDG_CONFIG_HOME']}/rproxy/settings.json\0{env['PROXY_ADDR']}".encode():
        value = (value ^ byte) * 0x100000001b3 % 2**64
    return Path(f"/tmp/rproxy-{os.geteuid()}/{value:016x}.owner")


def starts_beside_status(binary, env):
    """A server starts while `status` looks, and a second one is still refused quickly."""
    done = threading.Event()

    def look():
        while not done.is_set():
            subprocess.run([binary, "status"], env=env, capture_output=True, timeout=20)

    lookers = [threading.Thread(target=look) for _ in range(8)]
    for looker in lookers:
        looker.start()
    try:
        for attempt in range(10):
            # A `status` that the system interrupts holds the lock longer. Without this,
            # only about one start in 250 met one.
            slow = owner_lock(env).open("r+b")
            while True:
                try:
                    fcntl.flock(slow, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    pass
            with subprocess.Popen([binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True) as server:
                try:
                    time.sleep(.15)
                    slow.close()
                    for _ in range(400):
                        try:
                            socket.create_connection(("127.0.0.1", int(env["PROXY_ADDR"].split(":")[1])), timeout=1).close()
                            break
                        except OSError:
                            assert server.poll() is None, (attempt, server.stderr.read())
                            time.sleep(.01)
                    else:
                        raise AssertionError("server did not start")
                    if attempt == 0:
                        began = time.monotonic()
                        second = subprocess.run([binary], env=env, capture_output=True, text=True, timeout=20)
                        assert second.returncode != 0 and "already running" in second.stderr, second
                        assert time.monotonic() - began < 3
                finally:
                    server.terminate()
                    server.wait(timeout=20)
    finally:
        done.set()
        for looker in lookers:
            looker.join()


def main(binary):
    binary = str(Path(binary).resolve())
    with tempfile.TemporaryDirectory() as temp:
        state = Path(temp)
        helper = install_fixture(state)
        proxy_port, upstream_port = unused_ports()
        env = {
            "PATH": f"{temp}:{os.environ['PATH']}", "HOME": temp, "XDG_CONFIG_HOME": temp,
            "TEST_STATE": temp, "PROXY_ADDR": f"127.0.0.1:{proxy_port}",
            "MERIDIAN_ADDR": f"127.0.0.1:{upstream_port}",
        }

        config = state / "rproxy" / "settings.json"
        config.parent.mkdir()
        config.write_text(json.dumps({"aliases": {"genius": {"primary": {"provider": "meridian", "model": MODEL}}}}))

        def cmd(action, success=True):
            result = subprocess.run([binary, action], env=env, text=True, capture_output=True, timeout=60)
            assert (result.returncode == 0) == success, (action, result.stdout, result.stderr)
            return result.stdout.strip()

        try:
            assert "stopped" in cmd("status")
            first = subprocess.Popen([binary, "start"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            assert "running" in cmd("start")
            assert first.communicate(timeout=50)[1] == b""
            assert first.returncode == 0
            assert len(pids(state)) == 1
            owned = pids(state)[0]
            assert alive(owned)
            assert "running" in cmd("status")
            # Start exited, but the server still accepts real connections.
            with socket.create_connection(("127.0.0.1", proxy_port), timeout=1):
                pass
            assert "running" in cmd("restart")
            assert not alive(owned)
            assert len(pids(state)) == 2
            assert "stopped" in cmd("stop")
            assert not alive(pids(state)[1])
            assert "stopped" in cmd("stop")

            starts_beside_status(binary, env)

            with socket.socket() as claimed:
                claimed.bind(("127.0.0.1", proxy_port))
                claimed.listen()
                cmd("start", success=False)
                assert "stopped" in cmd("stop")
                # The unrelated socket still listens.
                with socket.create_connection(claimed.getsockname(), timeout=1):
                    pass

            # Foreground instances participate in CLI control too. An
            # external Meridian must outlive both graceful and crashed routers.
            (state / "ready").unlink(missing_ok=True)
            with running([str(helper)], {**env, "MERIDIAN_PORT": str(upstream_port)}) as external:
                wait_for((state / "ready").exists, external, "external Meridian")
                with running([binary], env) as foreground:
                    wait_for(lambda: "running" in cmd("status"), foreground, "ready router")
                    foreground.kill()
                    foreground.wait(5)
                assert "stopped" in cmd("status")
                assert "running" in cmd("start")
                assert "stopped" in cmd("stop")
                assert external.poll() is None
            print("Background control, concurrent starts, restart, stale socket and ownership passed")
        finally:
            subprocess.run([binary, "stop"], env=env, capture_output=True, timeout=20)
            for pid in pids(state):
                if alive(pid):
                    os.kill(pid, signal.SIGTERM)


if __name__ == "__main__":
    main(sys.argv[1])
