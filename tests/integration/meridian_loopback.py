"""Run with python3 tests/integration/meridian_loopback.py PATH_TO_PROXY_BINARY."""

import http.client
import json
import socket
import subprocess
import sys
import tempfile
import threading
import time
from copy import deepcopy
from http.server import BaseHTTPRequestHandler
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


MODEL = "fixture-opus"
TOOL_ID = "toolu_fixture"
TOOL = {"type": "tool_use", "id": TOOL_ID, "name": "read", "input": {"path": "note"}}


def fixture_env(home):
    """Only fixture executables and credentials, with non-loopback HTTP blocked."""
    blocked = "http://127.0.0.1:1"
    return {
        "HOME": home, "XDG_CONFIG_HOME": home, "PATH": home,
        "RPROXY_TEST_SKIP_SYSTEM_PACKAGES": "1", "RPROXY_TEST_LOGIN_STATUS": "absent",
        "RPROXY_QUOTA_TEST_BASE_URL": blocked, "CHATGPT_API_BASE": blocked,
        "HTTP_PROXY": blocked, "HTTPS_PROXY": blocked, "ALL_PROXY": blocked,
        "NO_PROXY": "127.0.0.1,localhost,::1",
    }


def event(kind, **fields):
    data = json.dumps({"type": kind, **fields})
    return f"event: {kind}\ndata: {data}\n\n".encode()


START = event("message_start", message={"id": "msg_fixture", "model": MODEL,
              "type": "message", "role": "assistant", "content": [],
              "stop_reason": None, "usage": {"input_tokens": 1, "output_tokens": 0}})
TOOL_EVENTS = b"".join([
    event("content_block_start", index=0, content_block={**TOOL, "input": {}}),
    event("content_block_delta", index=0, delta={
        "type": "input_json_delta", "partial_json": json.dumps(TOOL["input"])}),
    event("content_block_stop", index=0),
    event("message_delta", delta={"stop_reason": "tool_use", "stop_sequence": None},
          usage={"output_tokens": 1}),
    event("message_stop"),
])
RATE_ERROR = b'{"type":"error","error":{"type":"rate_limit_error","message":"fixture"}}'
SUCCESS = json.dumps({
    "id": "msg_final", "type": "message", "role": "assistant", "model": MODEL,
    "content": [{"type": "text", "text": "done"}], "stop_reason": "end_turn",
    "usage": {"input_tokens": 1, "output_tokens": 1},
}).encode()


class Meridian(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_GET(self):
        if self.path != "/v1/models":
            self.send_error(404)
            return
        if self.headers.get("x-api-key") != "fixture-key":
            self.send_error(401)
            return
        catalog = json.dumps({"object": "list", "data": [
            {"id": MODEL, "object": "model", "owned_by": "anthropic"},
        ]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(catalog)))
        self.end_headers()
        self.wfile.write(catalog)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append((self.path, self.headers, body))
        mode = self.server.mode
        streaming = mode in ("stream", "disconnect")
        payload = RATE_ERROR if mode == "rate_limit" else SUCCESS
        self.send_response(429 if mode == "rate_limit" else 200)
        self.send_header("Content-Type", "text/event-stream" if streaming else "application/json")
        if mode == "rate_limit":
            self.send_header("Retry-After", "17")
        size = len(START + TOOL_EVENTS) if streaming else len(payload)
        self.send_header("Content-Length", str(size))
        self.end_headers()
        if streaming:
            self.wfile.write(START)
            self.wfile.flush()
            # The reader must receive the first event while the rest is held back.
            if self.server.release.wait(10) and mode == "stream":
                self.wfile.write(TOOL_EVENTS)
            # Returning early in disconnect mode truncates the advertised body.
        else:
            self.wfile.write(payload)


def request(port, body, session):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    encoded = json.dumps(body).encode() if isinstance(body, dict) else body
    conn.request("POST", "/v1/messages", encoded, {
        "Content-Type": "application/json", "anthropic-version": "2023-06-01",
        "x-meridian-agent": "pi", "X-Claude-Code-Session-Id": session,
        "x-api-key": "incoming-placeholder", "Authorization": "Bearer client-placeholder",
        "Connection": "x-client-local", "x-client-local": "hop-only",
    })
    return conn.getresponse()


def check_forwarded(upstream, original, session):
    path, headers, body = upstream.requests[-1]
    assert path == "/v1/messages"
    assert body == {**original, "model": MODEL}, body
    assert headers["x-meridian-agent"] == "pi"
    assert headers["anthropic-version"] == "2023-06-01"
    assert headers["X-Claude-Code-Session-Id"] == session
    assert not headers.get("x-client-local")
    assert headers.get("Authorization") in (None, "Bearer fixture-key")
    assert headers.get("x-api-key") in (None, "fixture-key")
    assert headers.get("x-api-key") or headers.get("Authorization")


def run(port, upstream):
    initial = {
        "model": "genius", "stream": True, "max_tokens": 120,
        "system": [{"type": "text", "text": "Read notes.", "cache_control": {"type": "ephemeral"}}],
        "metadata": {"user_id": json.dumps({"session_id": "primary"})},
        "tools": [{"name": "read", "description": "Read a note", "input_schema": {
            "type": "object", "properties": {"path": {"type": "string"}}}}],
        "messages": [{"role": "user", "content": "Read note"}],
    }
    upstream.mode = "stream"
    with request(port, initial, "primary") as response:
        assert response.status == 200 and "text/event-stream" in response.getheader("Content-Type")
        assert response.read(len(START)) == START
        upstream.release.set()
        assert response.read() == TOOL_EVENTS
    check_forwarded(upstream, initial, "primary")

    upstream.mode = "json"
    followup = deepcopy(initial)
    followup["stream"] = False
    followup["messages"] += [
        {"role": "assistant", "content": [TOOL]},
        {"role": "user", "content": [{"type": "tool_result", "tool_use_id": TOOL_ID, "content": "note text"}]},
    ]
    for session in ("primary", "primary:side:1", "independent"):
        body = deepcopy(followup if session != "independent" else initial)
        body["stream"] = False
        if session == "independent":
            body["metadata"]["user_id"] = json.dumps({"session_id": session})
        with request(port, body, session) as response:
            assert response.status == 200
            assert json.loads(response.read())["content"] == json.loads(SUCCESS)["content"]
        check_forwarded(upstream, body, session)

    count = len(upstream.requests)
    for invalid in ({**initial, "model": "other"}, b'{"model":"genius"'):
        with request(port, invalid, "primary") as response:
            assert 400 <= response.status < 500
            response.read()
    assert len(upstream.requests) == count, "invalid request reached Meridian"
    upstream.mode = "rate_limit"
    with request(port, initial, "primary") as response:
        assert response.status == 429
        assert response.getheader("Retry-After") == "17" and response.read() == RATE_ERROR

    upstream.release.clear()
    upstream.mode = "disconnect"
    count = len(upstream.requests)
    with request(port, initial, "primary") as response:
        assert response.status == 200 and response.read(len(START)) == START
        upstream.release.set()
        try:
            tail = response.read()
        except http.client.IncompleteRead as error:
            tail = error.partial
        assert b"message_stop" not in tail
    assert len(upstream.requests) == count + 1, "truncated stream was replayed"


def main(binary):
    with (
        tempfile.TemporaryDirectory() as config_home,
        LoopbackServer(("127.0.0.1", 0), Meridian) as upstream,
    ):
        settings = Path(config_home) / "rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({"aliases":{"genius":{"primary":{"provider":"meridian","model":MODEL}}}}))
        upstream.requests = []
        upstream.release = threading.Event()
        upstream.mode = "json"
        worker = threading.Thread(target=upstream.serve_forever)
        worker.start()
        try:
            with socket.socket() as reservation:
                reservation.bind(("127.0.0.1", 0))
                port = reservation.getsockname()[1]
            env = {**fixture_env(config_home),
                   "PROXY_ADDR": f"127.0.0.1:{port}",
                   "MERIDIAN_ADDR": f"127.0.0.1:{upstream.server_port}",
                   "MERIDIAN_API_KEY": "fixture-key"}
            with subprocess.Popen([str(Path(binary).resolve())], env=env) as process:
                try:
                    deadline = time.monotonic() + 5
                    while True:
                        if process.poll() is not None:
                            raise RuntimeError(f"proxy exited during startup ({process.returncode})")
                        try:
                            with socket.create_connection(("127.0.0.1", port), timeout=.2):
                                break
                        except OSError:
                            if time.monotonic() >= deadline:
                                raise
                            time.sleep(.025)
                    run(port, upstream)
                    upstream.shutdown()
                    upstream.server_close()
                    payload = {"model": "genius", "max_tokens": 16,
                               "messages": [{"role": "user", "content": "ping"}]}
                    with request(port, payload, "primary") as response:
                        assert 500 <= response.status < 600, f"after Meridian shutdown: HTTP {response.status}"
                        response.read()
                finally:
                    upstream.release.set()
                    process.terminate()
        finally:
            upstream.shutdown()
            worker.join()
    print("Meridian loopback integration passed")


if __name__ == "__main__":
    main(sys.argv[1])
