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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Provider(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        assert self.path == "/v1/models"
        self.send_response(self.server.catalog_status)
        self.end_headers()
        self.wfile.write(b'{"object":"list","data":[{"id":"claude-opus-5"}]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body, self.headers))
        code = self.server.codes.get(body["model"], 200)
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
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.calls = []
        server.codes = {}
        server.catalog_status = 200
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
        route(a, b)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=str(settings.parent.parent),
                   PROXY_ADDR=f"127.0.0.1:{port}", MERIDIAN_ADDR=f"127.0.0.1:{meridian.server_port}",
                   MERIDIAN_API_KEY="meridian-key", CHATGPT_ACCESS_TOKEN="chatgpt-key",
                   CHATGPT_API_BASE=f"http://127.0.0.1:{chatgpt.server_port}", CHATGPT_ACCOUNT_ID="fixture")
        with subprocess.Popen([binary], env=env) as proc:
            try:
                def post(path="/v1/responses", expected_route="primary", **options):
                    body = {"model": "smart", "input": "hello", "stream": True, **options}
                    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                    try:
                        conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json", "x-api-key":"client-key"})
                        resp = conn.getresponse()
                        resp.read()
                        if resp.status == 200:
                            assert resp.getheader("x-rproxy-route") == expected_route
                        return resp.status, resp.getheader("x-rproxy-provider"), resp.getheader("x-rproxy-model")
                    finally:
                        conn.close()

                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if proc.poll() is not None: raise RuntimeError("proxy exited")
                    try:
                        assert post() == (200, "meridian", "claude-opus-5")
                        break
                    except ConnectionError: time.sleep(.025)
                else: raise RuntimeError("proxy failed to start")
                assert not chatgpt.calls
                path, body, hdr = meridian.calls[-1]
                assert path == "/v1/responses" and body["input"] == "hello" and hdr["x-api-key"] == "meridian-key"
                meridian.codes["claude-opus-5"] = 429
                assert post(expected_route="fallback") == (200, "chatgpt", "gpt-fixture")
                assert len(chatgpt.calls) == 1
                path, body, hdr = chatgpt.calls[-1]
                assert path == "/responses" and hdr["Authorization"] == "Bearer chatgpt-key" and hdr["x-api-key"] is None
                before = len(meridian.calls)
                assert post(previous_response_id="resp_private")[0] == 400
                assert post(store=True)[0] == 400
                assert post(input=[{"type":"item_reference","id":"msg_private"}])[0] == 400
                assert len(meridian.calls) == before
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
                route(target("meridian", "auto"), b)
                meridian.catalog_status = 403
                assert post()[0] == 403
                assert len(chatgpt.calls) == before
                print("Live config reload, primary/fallback protocol, nonretryable and state-bound requests passed")
            finally:
                proc.terminate()
                proc.wait(timeout=8)


if __name__ == "__main__":
    run(str(Path(sys.argv[1]).resolve()))
