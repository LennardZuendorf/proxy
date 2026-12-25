"""Re-run the ignored Rust controller test with an isolated CLI and loopback upstream."""
import json
from pathlib import Path
import socket
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tests" / "integration"))
from live_usage import CLAUDE, router, usage


def cycle(binary, harness):
    settings = {
        "connections": {"canary-connection": {"provider": "meridian"}},
        "routes": {"smart": {"mode": "pinned", "targets": [
            {"connection": "canary-connection", "model": CLAUDE}
        ]}},
    }
    with router(binary, settings, usage(claude=.25), start=False) as daemon:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            daemon.port = sock.getsockname()[1]
        home = str(daemon.home)
        env = {**daemon.env(), "PROXY_ADDR": f"127.0.0.1:{daemon.port}", "PATH": home,
               "XDG_DATA_HOME": home, "XDG_CACHE_HOME": home, "XDG_STATE_HOME": home,
               "TMPDIR": home, "RPROXY_TEST_BIN": binary, "RPROXY_MENU_FIXTURE": home}
        args = [harness, "--ignored", "--exact", "controller::tests::controller_candidate_cycle", "--nocapture"]
        with subprocess.Popen(args, cwd=home, env=env) as child:
            try:
                deadline = time.monotonic() + 60
                while not (daemon.home / "started").exists():
                    assert child.poll() is None and time.monotonic() < deadline, "controller did not start"
                    time.sleep(.025)
                # Service readiness precedes the first asynchronous profile reading.
                daemon.ready("smart", ["preferred"])
                assert daemon.sent("smart", "canary-session", content="canary-prompt") == (CLAUDE, "ada@example.test")
                status = subprocess.run([binary, "status", "--json"], env=env, capture_output=True,
                                        timeout=3, check=True)
                for marker in (home, "canary-", "ada@example.test", "fixture-", "grace"):
                    assert marker.encode() not in status.stdout + status.stderr
                assert json.loads(status.stdout)["recent_routes"][0]["model"] == CLAUDE
                (daemon.home / "sent").touch()
                assert child.wait(timeout=100) == 0
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
                subprocess.run([binary, "stop"], env=env, capture_output=True, timeout=20, check=True)


if __name__ == "__main__":
    cycle(*sys.argv[1:])
