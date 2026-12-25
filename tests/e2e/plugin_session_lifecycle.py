"""Trace OMP and OpenCode session metadata through a real rproxy binary."""
import base64
import http.client
import json
import os
import select
import socket
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import ExitStack, contextmanager
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import unquote, urlsplit
from uuid import uuid4

from plugin_gateway import ANSWER, MARKER, PROMPT, Upstream, assert_wire, wait_for_gateway
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


ROOT = Path(__file__).resolve().parents[2]
CLIENT = "x-rproxy-client"
SESSION = "x-rproxy-session"
STATE = "x-rproxy-session-state"
BOUND = "x-rproxy-session-bound"


class FlakyUpstream(Upstream):
    def do_POST(self):
        if status := self.server.fail_once:
            self.server.fail_once = None
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.server.failed_calls.append((self.path, body["model"]))
            data = b'{"error":{"message":"fixture upstream rejection"}}'
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            if status == 429:
                self.send_header("Retry-After", "0")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        super().do_POST()


class WireTrace(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def forward(self, body=None):
        headers = {key.lower(): value for key, value in self.headers.items()}
        request_headers = {key: value for key, value in headers.items()
                           if key not in {"host", "connection", "transfer-encoding"}}
        conn = http.client.HTTPConnection("127.0.0.1", self.server.router_port, timeout=15)
        try:
            conn.request(self.command, self.path, body, request_headers)
            response = conn.getresponse()
            if body is not None:
                self.server.calls.append({
                    "path": self.path, "headers": headers, "body": json.loads(body),
                    "status": response.status, "bound": response.getheader(BOUND),
                })
            self.send_response(response.status)
            for key, value in response.getheaders():
                if key.lower() not in {"connection", "transfer-encoding", "server", "date"}:
                    self.send_header(key, value)
            self.end_headers()
            while chunk := response.read1(8192):
                self.wfile.write(chunk)
                self.wfile.flush()
        finally:
            conn.close()

    def do_GET(self):
        if self.path.startswith("/internal/routes/binding?") and self.server.lookup_status:
            self.send_error(self.server.lookup_status)
            return
        self.forward()

    def do_POST(self):
        self.forward(self.rfile.read(int(self.headers["Content-Length"])))


@contextmanager
def serve(handler):
    with LoopbackServer(("127.0.0.1", 0), handler) as server:
        server.calls = []
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


def wait_for_route(process, port):
    wait_for_gateway(process, port)
    for _ in range(120):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
        try:
            conn.request("GET", "/internal/routes/explain?alias=smart-messages")
            if json.loads(conn.getresponse().read()).get("decision"):
                return
        finally:
            conn.close()
        time.sleep(.025)
    raise AssertionError("gateway did not publish the fixture route")


def primary(wire, alias, host):
    return [call for call in wire
            if call["body"]["model"] == alias and call["headers"].get(CLIENT) == host]


def states(calls):
    return [(call["headers"].get(STATE), call["status"], call["bound"]) for call in calls]


def omp_compact_and_fork(sandbox, env, cwd, args, session, wire):
    with subprocess.Popen([*sandbox, "omp", *args, "--session-id", session, "--mode", "rpc", "--no-ui"],
                          cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, bufsize=0) as host:
        def send(command, **fields):
            seq = str(uuid4())
            host.stdin.write((json.dumps({"id": seq, "type": command, **fields}) + "\n").encode())
            return seq

        def await_event(predicate):
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if not select.select([host.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
                    break
                line = host.stdout.readline()
                if not line:
                    break
                event = json.loads(line)
                if predicate(event):
                    return event
            raise AssertionError("OMP did not emit the expected RPC message")

        try:
            before = len(wire.calls)
            compact = send("compact", customInstructions="lifecycle compaction audit")
            reply = await_event(lambda event: event.get("id") == compact)
            assert reply["success"], reply
            auxiliary = wire.calls[before:]
            assert auxiliary, ("OMP compaction did not reach rproxy", reply)
            assert all(STATE not in call["headers"] and SESSION not in call["headers"]
                       and call["bound"] is None for call in auxiliary), auxiliary
            fork = send("fork")
            reply = await_event(lambda event: event.get("id") == fork)
            assert reply["success"] and not reply["data"]["cancelled"], reply
            info = send("get_state")
            reply = await_event(lambda event: event.get("id") == info)
            fork_id = reply["data"]["sessionId"]
            assert fork_id != session, reply
            prompt = send("prompt", message="fork follow-up")
            reply = await_event(lambda event: event.get("id") == prompt)
            assert reply["success"], reply
            await_event(lambda event: event.get("type") == "agent_end")
            return fork_id
        finally:
            host.terminate()
            host.wait(timeout=5)


def opencode_generate(sandbox, env, cwd, session):
    env = {**env, "OPENCODE_PASSWORD": "fixture-only"}
    with subprocess.Popen([*sandbox, "opencode", "serve", "--stdio", "--port", "0"],
                          cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as host:
        try:
            assert select.select([host.stdout], [], [], 15)[0], "OpenCode server did not start"
            startup = json.loads(host.stdout.readline())
            origin = urlsplit(startup.get("url") or startup["origin"])
            username = unquote(origin.username or "opencode")
            password = unquote(origin.password or env["OPENCODE_PASSWORD"])
            auth = base64.b64encode(f"{username}:{password}".encode()).decode()
            conn = http.client.HTTPConnection(origin.hostname, origin.port, timeout=15)
            try:
                payload = json.dumps({"prompt": "lifecycle generate audit"})
                conn.request("POST", f"/api/session/{session}/generate", payload, {
                    "Authorization": f"Basic {auth}", "Content-Type": "application/json",
                })
                response = conn.getresponse()
                data = response.read()
                assert response.status == 200 and ANSWER.encode() in data, (response.status, data)
            finally:
                conn.close()
        finally:
            host.terminate()
            host.wait(timeout=5)


def check_opencode_host_lookup(sandbox, env, work, config, opencode_plugin, fresh, resume, alias, session, wire):
    failing_plugin = config.parent / "opencode-session-failure"
    failing_plugin.mkdir()
    (failing_plugin / "package.json").write_text(json.dumps({
        "name": "rproxy-opencode-session-failure", "type": "module",
        "exports": {"./server": "./index.ts"},
    }))
    (failing_plugin / "index.ts").write_text(
        f"import plugin from {json.dumps(str(opencode_plugin / 'index.ts'))};\n"
        "export default { ...plugin, setup: (ctx) => {\n"
        "  let reads = 0;\n"
        "  return plugin.setup({ ...ctx, session: { ...ctx.session, get: async (args) => {\n"
        "    if (++reads === Number(process.env.RPROXY_FIXTURE_FAIL_SESSION_READ)) {\n"
        "      throw new Error('fixture host lookup failure');\n"
        "    }\n"
        "    return ctx.session.get(args);\n"
        "  }, context: async (args) => {\n"
        "    if (process.env.RPROXY_FIXTURE_FAIL_SESSION_READ === 'history') {\n"
        "      throw new Error('fixture host history failure');\n"
        "    }\n"
        "    return ctx.session.context(args);\n"
        "  } } });\n"
        "} };\n"
    )
    config.write_text(json.dumps({"plugins": [str(failing_plugin)]}))
    before = len(wire.calls)
    try:
        for read, args in (("1", resume), ("2", resume), ("history", fresh)):
            failed = subprocess.run(
                [*sandbox, *args, "host lookup outage"], cwd=work,
                env={**env, "RPROXY_FIXTURE_FAIL_SESSION_READ": read},
                capture_output=True, text=True, timeout=70,
            )
            assert "OpenCode could not read this session" in failed.stdout + failed.stderr, (
                read, failed.returncode, failed.stdout, failed.stderr,
            )
            assert len(wire.calls) == before, wire.calls[before:]
    finally:
        config.write_text(json.dumps({"plugins": [str(opencode_plugin)]}))
    recovered = subprocess.run(
        [*sandbox, *resume, "host lookup recovered"], cwd=work, env=env,
        capture_output=True, text=True, timeout=70,
    )
    assert recovered.returncode == 0 and ANSWER in recovered.stdout, (recovered.stdout, recovered.stderr)
    calls = primary(wire.calls[before:], alias, "opencode")
    assert states(calls) == [("continue", 200, "1")], states(calls)
    assert calls[0]["headers"][SESSION] == session
    print("OpenCode host lookup failure blocks inference and the bound session recovers", flush=True)


def run(binary):
    with ExitStack() as stack:
        home = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="rproxy-plugin-life-")))
        upstream = stack.enter_context(serve(FlakyUpstream))
        wire = stack.enter_context(serve(WireTrace))
        wire.lookup_status = None
        work = home / "work"
        work.mkdir()
        omp_config = home / "omp-config.yml"
        omp_config.write_text("compaction:\n  keepRecentTokens: 25\n")
        upstream.marker = work / "marker.txt"
        upstream.marker.write_text(MARKER)
        upstream.fail_once = None
        upstream.failed_calls = []
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            wire.router_port = reservation.getsockname()[1]
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            omp_daemon_port = reservation.getsockname()[1]
        env = {
            "PATH": f"{binary.parent}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(home), "TMPDIR": str(home), "TERM": "dumb", "NO_COLOR": "1",
            "OMP_DAEMON_TCP": f"127.0.0.1:{omp_daemon_port}", "OMP_DAEMON_DIR": str(home / "omp-daemon"),
            "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1",
            "ALL_PROXY": "http://127.0.0.1:1", "NO_PROXY": "127.0.0.1,localhost",
            "OPENCODE_DISABLE_MODELS_FETCH": "true",
            "PROXY_ADDR": f"127.0.0.1:{wire.server_port}",
            "RPROXY_QUOTA_TEST_BASE_URL": f"http://127.0.0.1:{upstream.server_port}",
            "OLLAMA_API_KEY": "fixture-cloud-key", "OPENCODE_API_KEY": "fixture-go-key",
        }
        for kind in ("CONFIG", "DATA", "CACHE", "STATE"):
            folder = home / kind.lower()
            folder.mkdir()
            env[f"XDG_{kind}_HOME"] = str(folder)
        settings = home / "config/rproxy/settings.json"
        settings.parent.mkdir()
        cloud = {"connection": "cloud", "model": "cloud-fixture"}
        go = {"connection": "go", "model": "go-fixture"}
        settings.write_text(json.dumps({
            "aliases": {},
            "connections": {
                "cloud": {"provider": "ollama-cloud", "included_only_confirmed": True},
                "go": {"provider": "opencode-go", "included_only_confirmed": True},
            },
            "routes": {
                "smart-messages": {"mode": "intelligent", "preferred": [cloud]},
                "smart-responses": {"mode": "intelligent", "preferred": [cloud], "saving": [go]},
                "default-messages": {"preferred": [cloud]},
            },
        }))
        opencode_config = work / "opencode.json"
        opencode_plugin = ROOT / "plugins/opencode"
        opencode_config.write_text(json.dumps({"plugins": [str(opencode_plugin)]}))
        sandbox = []
        if sys.platform == "darwin" and Path("/usr/bin/sandbox-exec").is_file():
            sandbox = ["/usr/bin/sandbox-exec", "-p",
                       '(version 1)(allow default)(deny network-outbound)'
                       '(allow network-outbound (remote ip "localhost:*"))']

        def host_run(*args, expected_error=None):
            result = subprocess.run([*sandbox, *args], cwd=work, env=env, capture_output=True,
                                    text=True, timeout=70)
            if expected_error:
                output = result.stdout + result.stderr
                assert expected_error in output, (args, output)
                return output
            assert result.returncode == 0, (args, result.stdout, result.stderr)
            return result.stdout

        daemon_env = {**env, "PROXY_ADDR": f"127.0.0.1:{wire.router_port}"}
        with subprocess.Popen([*sandbox, str(binary)], cwd=work, env=daemon_env) as router:
            try:
                wait_for_route(router, wire.router_port)
                host_run("omp", "plugin", "link", str(ROOT / "plugins/omp"), "--scope=user")
                print(host_run("omp", "--version").strip(), flush=True)
                print(host_run("opencode", "--version").strip(), flush=True)
                for host in ("omp", "opencode"):
                    for protocol in ("messages", "responses"):
                        alias = f"smart-{protocol}"
                        wire_before = len(wire.calls)
                        upstream_before = len(upstream.calls)
                        if host == "omp":
                            session = str(uuid4())
                            omp_args = ("--config", str(omp_config), "--model", f"rproxy/{alias}", "--tools", "read",
                                        "--auto-approve", "--no-title", "--offline", "--no-lsp", "--no-pty")
                            run_args = ("omp", *omp_args, "--session-id", session, "-p")
                        else:
                            run_args = ("opencode", "run", "--standalone", "--model", "rproxy/" + alias,
                                        "--title", "fixture", "--auto", "--format", "json")
                        retry = host == "opencode" and protocol == "messages"
                        upstream.fail_once = 429 if retry else None
                        first = host_run(*run_args, PROMPT)
                        assert ANSWER in first, first
                        if host == "opencode":
                            events = [json.loads(line) for line in first.splitlines() if line.startswith("{")]
                            session = next(item["sessionID"] for item in events if item.get("sessionID"))
                        calls = primary(wire.calls[wire_before:], alias, host)
                        expected = [("new", 429, None)] if retry else []
                        expected += [("new", 200, "1"), ("continue", 200, "1")]
                        assert states(calls) == expected, (host, protocol, states(calls))
                        assert all(call["headers"][SESSION] == session for call in calls), calls
                        assert_wire(upstream.calls[upstream_before:], f"/v1/{protocol}", "cloud-fixture",
                                    "fixture-cloud-key")
                        resume_args = run_args if host == "omp" else (*run_args, "--session", session)
                        if protocol == "messages":
                            wire.lookup_status = 503
                        try:
                            resumed = host_run(*resume_args, "resumed primary turn")
                        finally:
                            wire.lookup_status = None
                        assert ANSWER in resumed, resumed
                        calls = primary(wire.calls[wire_before:], alias, host)
                        assert states(calls)[len(expected):] == [("continue", 200, "1")], states(calls)
                        if protocol == "messages":
                            fork_before = len(wire.calls)
                            if host == "omp":
                                fork_id = omp_compact_and_fork(sandbox, env, work, omp_args, session, wire)
                            else:
                                opencode_generate(sandbox, env, work, session)
                                auxiliary = [call for call in wire.calls[fork_before:]
                                             if call["headers"].get("x-meridian-source") == "subagent-generate"]
                                assert auxiliary, "OpenCode auxiliary generation did not reach rproxy"
                                assert all(STATE not in call["headers"] and SESSION not in call["headers"]
                                           and "x-opencode-session" not in call["headers"]
                                           and call["bound"] is None for call in auxiliary), auxiliary
                                forked = host_run(*resume_args, "--fork", "fork follow-up")
                                events = [json.loads(line) for line in forked.splitlines() if line.startswith("{")]
                                fork_id = next(item["sessionID"] for item in events if item.get("sessionID"))
                            fork_calls = primary(wire.calls[fork_before:], alias, host)
                            assert fork_id != session and fork_calls, (fork_id, session, fork_calls)
                            assert all(call["headers"][SESSION] == fork_id for call in fork_calls), fork_calls
                            assert all(state is None and marker is None for state, _, marker in states(fork_calls)), states(fork_calls)
                        print(f"{host} {protocol} start, tool continuation, resume and lifecycle controls passed", flush=True)
                        if host == "opencode" and protocol == "responses":
                            check_opencode_host_lookup(
                                sandbox, env, work, opencode_config, opencode_plugin,
                                run_args, resume_args, alias, session, wire,
                            )

                retry_args = ("opencode", "run", "--standalone", "--model", "rproxy/smart-responses",
                              "--title", "fixture", "--auto", "--format", "json")
                before = len(wire.calls)
                upstream_before = len(upstream.calls)
                failed_before = len(upstream.failed_calls)
                upstream.fail_once = 400
                host_run(*retry_args, "rejected first turn", expected_error="Upstream rejected the request")
                calls = primary(wire.calls[before:], "smart-responses", "opencode")
                assert states(calls) == [("new", 400, None)], states(calls)
                failed_session = calls[0]["headers"][SESSION]
                assert len(upstream.calls) == upstream_before
                assert upstream.failed_calls[failed_before:] == [("/v1/responses", "cloud-fixture")]

                before = len(wire.calls)
                recovered = host_run(*retry_args, "--session", failed_session, "continue after rejection")
                assert ANSWER in recovered, recovered
                resumed = primary(wire.calls[before:], "smart-responses", "opencode")
                assert resumed and all(state == ("continue", 200, "1") for state in states(resumed)), states(resumed)
                assert all(call["headers"][SESSION] == failed_session for call in resumed)
                assert [(path, body["model"]) for path, body, _ in upstream.calls[upstream_before:]] == [
                    ("/v1/responses", "cloud-fixture"),
                ] * len(resumed)
                print("OpenCode resumes the same target after a rejected first turn", flush=True)

                start = len(wire.calls)
                default_args = ("opencode", "run", "--standalone", "--model", "rproxy/default-messages",
                                "--title", "fixture", "--auto", "--format", "json")
                output = host_run(*default_args, PROMPT)
                assert ANSWER in output, output
                events = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
                default_session = next(item["sessionID"] for item in events if item.get("sessionID"))
                calls = primary(wire.calls[start:], "default-messages", "opencode")
                assert calls and all(state is None and marker is None for state, _, marker in states(calls)), states(calls)

                before = len(wire.calls)
                upstream_before = len(upstream.calls)
                wire.lookup_status = 503
                try:
                    output = host_run(*default_args, "--session", default_session, "lookup outage")
                finally:
                    wire.lookup_status = None
                assert ANSWER in output, output
                # The daemon observed this session, so its `continue` routes unbound.
                calls = primary(wire.calls[before:], "default-messages", "opencode")
                assert states(calls) == [("continue", 200, None)], states(calls)
                assert len(upstream.calls) == upstream_before + 1

                before = len(wire.calls)
                recovered = host_run(*default_args, "--session", default_session, "lookup recovered")
                assert ANSWER in recovered, recovered
                calls = primary(wire.calls[before:], "default-messages", "opencode")
                assert states(calls) == [(None, 200, None)], states(calls)
                assert calls[0]["headers"][SESSION] == default_session

                config = json.loads(settings.read_text())
                config["routes"]["default-messages"]["mode"] = "intelligent"
                settings.write_text(json.dumps(config))
                before = len(wire.calls)
                upstream_before = len(upstream.calls)
                output = host_run(*default_args, "--session", default_session, "resume after the mode change")
                assert ANSWER in output, output
                calls = primary(wire.calls[before:], "default-messages", "opencode")
                assert states(calls) == [("continue", 200, "1")], states(calls)
                assert len(upstream.calls) == upstream_before + 1

                wire.lookup_status = 404
                before = len(wire.calls)
                output = host_run(*default_args, "legacy lookup fixture")
                assert ANSWER in output, output
                calls = primary(wire.calls[before:], "default-messages", "opencode")
                assert calls and all(state is None and marker is None for state, _, marker in states(calls)), states(calls)
                print("default-route success, lookup outage, mode change and older gateway compatibility passed", flush=True)
            finally:
                router.terminate()
                router.wait(timeout=5)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
