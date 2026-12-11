#!/usr/bin/env python3
"""Exercise rproxy against a disposable executable named meridian."""

import http.client
import json
import os
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer


MODEL = "claude-opus-5"


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if os.environ.get("TEST_WRONG_SERVICE") or self.path != "/v1/models":
            self.send_error(404)
            return
        self.reply({"object": "list", "data": [
            {"id": MODEL, "object": "model", "owned_by": "anthropic"},
        ]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.reply({"model": body["model"], "pid": os.getpid()})


class LoopbackServer(ThreadingHTTPServer):
    def server_bind(self):
        # HTTPServer normally resolves a hostname after bind. The fixture
        # only needs its numeric loopback address, even when DNS is stalled.
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


def fake_meridian():
    state = Path(os.environ["TEST_STATE"])
    with (state / "pids").open("a") as log:
        log.write(f"{os.getpid()}\n")
    # Emulate an executable whose process exists before its HTTP service is ready.
    time.sleep(.15)
    with LoopbackServer(("127.0.0.1", int(os.environ["MERIDIAN_PORT"])), Fixture) as server:
        (state / "ready").touch()
        server.serve_forever()


def install_fixture(directory):
    fixture = directory / "meridian"
    # Use the same interpreter as the test runner even under the proxy's
    # isolated HOME and PATH. exec keeps the process ID owned by rproxy.
    command = shlex.join([sys.executable, "-u", str(Path(__file__).resolve()), "--fixture"])
    fixture.write_text(f"#!/bin/sh\nexec {command}\n")
    fixture.chmod(0o755)
    return fixture


def unused_ports():
    with socket.socket() as first, socket.socket() as second:
        first.bind(("127.0.0.1", 0))
        second.bind(("127.0.0.1", 0))
        return first.getsockname()[1], second.getsockname()[1]


@contextmanager
def running(args, env):
    process = subprocess.Popen(args, env=env)
    try:
        yield process
    finally:
        if process.poll() is None:
            process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            raise


def wait_for(predicate, process, description):
    deadline = time.monotonic() + 8
    while not predicate():
        if process.poll() is not None:
            raise AssertionError(f"exited {process.returncode} before {description}")
        if time.monotonic() > deadline:
            raise AssertionError(f"timed out waiting for {description}")
        time.sleep(.025)


def routed(port):
    try:
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=1)) as conn:
            payload = {"model": "genius", "max_tokens": 16,
                       "messages": [{"role": "user", "content": "ping"}]}
            conn.request("POST", "/v1/messages", json.dumps(payload),
                         {"Content-Type": "application/json"})
            response = conn.getresponse()
            if response.status == 200:
                body = json.loads(response.read())
                assert body["model"] == MODEL, body
                return body["pid"]
    except (OSError, http.client.RemoteDisconnected):
        pass


def pids(state):
    path = state / "pids"
    return [int(pid) for pid in path.read_text().splitlines()] if path.exists() else []


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def exercise(binary, state, scenario, env):
    proxy_port, upstream_port = unused_ports()
    env = {**env, "XDG_CONFIG_HOME": str(state / "config"), "TEST_STATE": str(state), "PROXY_ADDR": f"127.0.0.1:{proxy_port}",
           "MERIDIAN_ADDR": f"127.0.0.1:{upstream_port}"}
    if scenario != "hot_add":
        settings = state / "config/rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({"aliases":{"genius":{"primary":{"provider":"meridian","model":MODEL}}}}))
    if scenario == "hot_add":
        settings = state / "config/rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        aliases = {"chatgpt": {"primary": {"provider": "chatgpt", "model": "gpt-fixture"}}}
        settings.write_text(json.dumps({"aliases": aliases}))
        with running([binary], env) as proxy:
            def listed():
                try:
                    with closing(http.client.HTTPConnection("127.0.0.1", proxy_port, timeout=1)) as conn:
                        conn.request("GET", "/v1/models")
                        return conn.getresponse().status == 200
                except OSError:
                    return False
            wait_for(listed, proxy, "ChatGPT-only startup")
            assert not pids(state)
            aliases["genius"] = {"primary": {"provider": "meridian", "model": MODEL}}
            settings.write_text(json.dumps({"aliases": aliases}))
            wait_for(lambda: routed(proxy_port), proxy, "new Meridian alias")
            [owned] = pids(state)
            assert routed(proxy_port) == owned
        assert not alive(owned)
        return
    if scenario == "proxy_collision":
        with socket.socket() as claimed:
            claimed.bind(("127.0.0.1", proxy_port))
            claimed.listen()
            with running([binary], env) as proxy:
                assert proxy.wait(8) != 0, "proxy hid a bind failure"
            assert not any(alive(pid) for pid in pids(state)), "Meridian leaked after bind failure"
        return
    if scenario in ("attach", "upstream_collision"):
        external_env = {**env, "MERIDIAN_PORT": str(upstream_port)}
        if scenario == "upstream_collision":
            external_env["TEST_WRONG_SERVICE"] = "1"
        with running(["meridian"], external_env) as external:
            wait_for((state / "ready").exists, external, "external listener")
            with running([binary], env) as proxy:
                if scenario == "attach":
                    wait_for(lambda: routed(proxy_port) == external.pid, proxy, "existing Meridian")
                    proxy.terminate()
                    proxy.wait(5)
                else:
                    assert proxy.wait(8) != 0, "accepted an unrelated service"
            assert external.poll() is None
            assert pids(state) == [external.pid], "spawned over an existing listener"
        return

    with running([binary], env) as proxy:
        wait_for(lambda: routed(proxy_port), proxy, "first routed request")
        [owned] = pids(state)
        assert routed(proxy_port) == owned
        if scenario == "owned":
            proxy.terminate()
            proxy.wait(5)
        elif scenario == "child_exit":
            os.kill(owned, signal.SIGTERM)
            wait_for(lambda: not alive(owned), proxy, "Meridian child cleanup")
            assert proxy.poll() is None, "Meridian exit stopped independent providers"
            with closing(http.client.HTTPConnection("127.0.0.1", proxy_port, timeout=2)) as conn:
                conn.request("GET", "/v1/models")
                assert conn.getresponse().status == 200
        assert not alive(owned), "owned child survived proxy exit"


def main(binary):
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        install_fixture(root)
        env = {"PATH": f"{root}:{os.environ['PATH']}", "HOME": str(root)}
        for scenario in ("owned", "hot_add", "attach", "child_exit", "upstream_collision", "proxy_collision"):
            state = root / scenario
            state.mkdir()
            try:
                exercise(str(Path(binary).resolve()), state, scenario, env)
            except Exception:
                print(f"{scenario}: Meridian PIDs {pids(state)}, "
                      f"listener bound: {(state / 'ready').exists()}", file=sys.stderr)
                raise
            finally:
                for pid in pids(state):
                    if alive(pid):
                        os.kill(pid, signal.SIGTERM)
    print("Meridian lifecycle integration passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--fixture"]:
        fake_meridian()
    else:
        main(sys.argv[1])
