"""Check primary/fallback routing through both native protocols with temporary upstreams."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


class Provider(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        if self.path == "/v1/usage/quota/all":
            self.send_error(404)
            return
        assert self.path == "/v1/models"
        self.server.gets += 1
        self.send_response(self.server.catalog_status)
        self.end_headers()
        self.wfile.write(json.dumps({"object":"list", "data":[{"id":self.server.catalog_model}]}).encode())
        if self.server.next_catalog_model:
            self.server.catalog_model, self.server.next_catalog_model = self.server.next_catalog_model, None

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body, self.headers))
        code = self.server.codes.get(body["model"], 200)
        if self.server.fail_catalog_after_post:
            self.server.catalog_status = 503
            self.server.fail_catalog_after_post = False
        if code == "interrupt":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", "200")
            self.end_headers()
            self.wfile.write(b"event: ping\n\n")
            return
        self.send_response(code)
        self.send_header("Content-Type", "text/event-stream" if code == 200 else "application/json")
        self.end_headers()
        self.wfile.write(b'data: {"type":"response.completed"}\n\n' if code == 200 else b'{"error":"fixture"}')


@contextmanager
def provider():
    with LoopbackServer(("127.0.0.1", 0), Provider) as server:
        server.calls = []
        server.gets = 0
        server.catalog_model = "claude-opus-5"
        server.next_catalog_model = None
        server.codes = {}
        server.catalog_status = 200
        server.fail_catalog_after_post = False
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def target(provider, model):
    return {"provider": provider, "model": model}


def run(binary):
    with provider() as meridian, provider() as chatgpt, tempfile.TemporaryDirectory() as home:
        settings = Path(home) / ".config/rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        a = target("meridian", "claude-opus-5")
        b = target("chatgpt", "gpt-fixture")
        def route(primary, fallback):
            settings.write_text(json.dumps({"aliases": {"smart": {"primary": primary, "fallback": fallback}}}))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=str(settings.parent.parent),
                   PROXY_ADDR=f"127.0.0.1:{port}", MERIDIAN_ADDR=f"127.0.0.1:{meridian.server_port}",
                   MERIDIAN_API_KEY="meridian-key", CHATGPT_ACCESS_TOKEN="chatgpt-key",
                   CHATGPT_API_BASE=f"http://127.0.0.1:{chatgpt.server_port}", CHATGPT_ACCOUNT_ID="fixture")
        with subprocess.Popen([binary], env=env) as proc:
            try:
                def post(path="/v1/responses", expected_route="primary", check_route=False, **options):
                    body = {"model": "smart", "input": "hello", "stream": True, **options}
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                    try:
                        conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json", "x-api-key":"client-key"})
                        resp = conn.getresponse()
                        resp.read()
                        if resp.status == 200 or check_route:
                            assert resp.getheader("x-rproxy-route") == expected_route
                        return resp.status, resp.getheader("x-rproxy-provider"), resp.getheader("x-rproxy-model")
                    finally:
                        conn.close()

                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    try:
                        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
                        conn.request("GET", "/v1/models")
                        response = conn.getresponse()
                        assert json.loads(response.read())["data"] == []
                        conn.close()
                        break
                    except ConnectionError: time.sleep(.025)
                else: raise RuntimeError("proxy failed to start")
                assert not meridian.gets and not meridian.calls
                conn = http.client.HTTPConnection("127.0.0.1", port)
                conn.request("POST", "/v1/responses", json.dumps({"model":"genius", "input":"hello"}))
                response = conn.getresponse()
                assert response.status == 400
                assert json.loads(response.read())["error"] == {"type":"configuration_error", "message":"Alias genius is unmapped. Run rproxy provider connect."}
                conn.close()
                assert post(model="ultra")[0] == 400
                assert post(model="unknown")[0] == 404
                assert not meridian.gets and not meridian.calls
                route(a, b)
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if proc.poll() is not None: raise RuntimeError("proxy exited")
                    try:
                        assert post() == (200, "meridian", "claude-opus-5")
                        break
                    except ConnectionError: time.sleep(.025)
                else: raise RuntimeError("proxy failed to start")
                saved = settings.read_bytes()
                meridian.catalog_model = "claude-opus-new"
                assert post() == (200, "meridian", "claude-opus-5")
                assert settings.read_bytes() == saved
                meridian.catalog_model = "claude-opus-5"
                assert not chatgpt.calls
                path, body, hdr = meridian.calls[-1]
                assert path == "/v1/responses" and body["input"] == "hello" and hdr["x-api-key"] == "meridian-key"
                meridian.codes["claude-opus-5"] = 429
                assert post(expected_route="fallback") == (200, "chatgpt", "gpt-fixture")
                assert len(chatgpt.calls) == 1
                path, body, hdr = chatgpt.calls[-1]
                assert path == "/responses" and hdr["Authorization"] == "Bearer chatgpt-key" and hdr["x-api-key"] is None
                # Stored history does not stop the primary. It only cannot move.
                for bound in ({"previous_response_id": "resp_private"}, {"store": True},
                              {"input": [{"type":"item_reference","id":"msg_private"}]},
                              {"prompt": {"id": "pmpt_fixture"}}):
                    before = len(meridian.calls)
                    assert post(check_route=True, **bound)[0] == 429
                    assert len(meridian.calls) == before + 1 and len(chatgpt.calls) == 1
                    meridian.codes.clear()
                    assert post(**bound) == (200, "meridian", "claude-opus-5")
                    meridian.codes["claude-opus-5"] = 429
                assert post(input=[{"type":"function_call_output","call_id":"orphan","output":"ok"}])[0] == 429
                assert post("/v1/messages")[0] == 400
                assert len(chatgpt.calls) == 1
                meridian.codes["claude-opus-5"] = 401
                assert post()[0] == 401 and len(chatgpt.calls) == 1
                route(b, a)
                meridian.codes.clear()
                chatgpt.codes["gpt-fixture"] = 503
                assert post(expected_route="fallback") == (200, "meridian", "claude-opus-5")
                assert len(chatgpt.calls) == 2
                route(a, target("meridian", "claude-secondary"))
                meridian.codes["claude-opus-5"] = 529
                assert post("/v1/messages", expected_route="fallback", messages=[{"role":"user","content":"hello"}],max_tokens=10) == (200,"meridian","claude-secondary")
                before = len(meridian.calls)
                meridian.codes["claude-secondary"] = 503
                assert post("/v1/messages",messages=[{"role":"user","content":"hello"}],max_tokens=10)[0] == 503
                assert len(meridian.calls) == before + 2
                route(a, b)
                meridian.codes["claude-opus-5"] = "interrupt"
                before = len(chatgpt.calls)
                try:
                    post()
                except (http.client.IncompleteRead, http.client.RemoteDisconnected): pass
                assert len(chatgpt.calls) == before
                route(target("meridian", "auto"), a)
                meridian.codes["claude-opus-5"] = 429
                before_calls = len(meridian.calls)
                assert post(check_route=True)[0] == 429
                assert len(meridian.calls) == before_calls + 1
                route(target("meridian", "claude-secondary"), target("meridian", "auto"))
                meridian.codes["claude-secondary"] = 429
                meridian.codes.pop("claude-opus-5", None)
                meridian.catalog_model = "claude-opus-5"
                meridian.next_catalog_model = "claude-opus-new"
                before_gets = meridian.gets
                assert post(expected_route="fallback") == (200, "meridian", "claude-opus-5")
                assert meridian.gets == before_gets + 1
                assert meridian.calls[-1][1]["model"] == "claude-opus-5"
                route(target("meridian", "auto"), b)
                meridian.catalog_status = 403
                assert post()[0] == 403
                assert len(chatgpt.calls) == before
                meridian.catalog_status = 200
                meridian.catalog_model = "claude-opus-5"
                meridian.codes["claude-opus-5"] = 502
                meridian.fail_catalog_after_post = True
                route(target("meridian", "auto"), a)
                before_calls, before_gets = len(meridian.calls), meridian.gets
                assert post(check_route=True) == (502, "meridian", "claude-opus-5")
                assert len(meridian.calls) == before_calls + 1
                assert meridian.gets == before_gets + 1

                # Version 1 routes: any number of targets, and the same rules.
                def routes(**named):
                    settings.write_text(json.dumps({
                        "version": 1,
                        "connections": {"claude": {"provider": "meridian"}, "gpt": {"provider": "chatgpt"}},
                        "routes": {name: {"targets": [dict(zip(("connection", "model"), t.split("/"))) for t in targets]}
                                   for name, targets in named.items()}}))
                messages = {"messages": [{"role":"user","content":"hello"}], "max_tokens": 10}
                meridian.catalog_status = 200
                meridian.codes = {"claude-opus-5": 429}
                chatgpt.codes.clear()
                routes(smart=["claude/auto", "claude/claude-opus-5", "gpt/gpt-fixture"],
                       genius=["claude/claude-secondary"], seat=["claude/gpt-seat"])
                # `auto` was the second target already, so the third is next.
                before = len(meridian.calls)
                assert post(expected_route="named") == (200, "chatgpt", "gpt-fixture")
                assert len(meridian.calls) == before + 1
                assert post("/v1/messages", **messages)[0] == 400
                assert post(expected_route="named", model="ultra") == (200, "meridian", "claude-secondary")
                assert post("/v1/messages", expected_route="named", model="ultra", **messages) == (200, "meridian", "claude-secondary")
                # GPT models speak only Responses, also through Meridian.
                before = len(meridian.calls)
                assert post(model="seat")[0] == 503 and len(meridian.calls) == before
                paid = json.loads(settings.read_text())
                paid["connections"]["claude"]["allow_paid"] = paid["routes"]["seat"]["allow_paid"] = True
                settings.write_text(json.dumps(paid))
                assert post(expected_route="named", model="seat") == (200, "meridian", "gpt-seat")
                assert post("/v1/messages", model="seat", **messages)[0] == 400
                conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                conn.request("GET", "/v1/models")
                assert [m["id"] for m in json.loads(conn.getresponse().read())["data"]] == ["genius", "seat", "smart"]
                conn.close()
                routes(genius=["claude/claude-secondary"], ultra=["gpt/gpt-fixture"])
                assert post(expected_route="named", model="ultra") == (200, "chatgpt", "gpt-fixture")
                print("Live config reload, primary/fallback protocol, nonretryable and state-bound requests passed")
            finally:
                proc.terminate()
                proc.wait(timeout=8)


if __name__ == "__main__":
    run(str(Path(sys.argv[1]).resolve()))
