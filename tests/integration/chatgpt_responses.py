"""Run python3 tests/integration/chatgpt_responses.py target/debug/rproxy on loopback."""

import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler

from meridian_loopback import Meridian
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


MODEL = "fixture-responses-model"
IDENTITY = "fixture-session"
CALL = {"type": "function_call", "name": "read", "arguments": '{"path":"marker"}',
        "id": "fc_fixture", "call_id": "call_fixture"}
TOOL = {"type": "function", "name": "read", "description": "Read a file",
        "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}}


def frame(kind, **fields):
    data = json.dumps({"type": kind, **fields})
    return f"event: {kind}\ndata: {data}\n\n".encode()


FIRST = frame("response.created", response={"id": "resp_fixture", "status": "in_progress"})
LAST = frame("response.output_item.done", output_index=0, item=CALL) + frame(
    "response.completed", response={"id": "resp_fixture", "status": "completed", "output": [CALL]})


class ChatGPT(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.records.append((self.path, self.headers, body))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(FIRST + LAST)))
        self.end_headers()
        self.wfile.write(FIRST)
        self.wfile.flush()
        if self.server.release.wait(5):
            self.wfile.write(LAST)


@contextmanager
def serve(handler):
    with LoopbackServer(("127.0.0.1", 0), handler) as server:
        server.records = []
        server.release = threading.Event()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.release.set()
            server.shutdown()
            thread.join()


def wait_for_proxy(process, port):
    deadline = time.monotonic() + 8
    while process.poll() is None and time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=.2):
                return
        except ConnectionRefusedError:
            time.sleep(.025)
    raise RuntimeError("proxy failed to start")


def post(port, body, upstream):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request("POST", "/v1/responses?probe=1", json.dumps(body), {
            "Content-Type": "application/json", "Authorization": "Bearer client-only",
            "x-api-key": "client-only", "Cookie": "client-only", "ChatGPT-Account-Id": "client-only",
        })
        with connection.getresponse() as response:
            assert response.status == 200, (response.status, response.read(150))
            assert response.getheader("Content-Type").startswith("text/event-stream")
            assert response.read(len(FIRST)) == FIRST
            upstream.release.set()
            assert response.read() == LAST
    finally:
        connection.close()


def run(binary):
    with tempfile.TemporaryDirectory() as home, serve(Meridian) as meridian, serve(ChatGPT) as upstream:
        settings = Path(home) / ".config/rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({"aliases":{"genius":{"primary":{"provider":"meridian","model":"fixture-opus"}},"chatgpt":{"primary":{"provider":"chatgpt","model":MODEL}}}}))
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            port = reserve.getsockname()[1]
        env = {"PATH": os.environ["PATH"], "HOME": home, "PROXY_ADDR": f"127.0.0.1:{port}",
               "MERIDIAN_ADDR": f"127.0.0.1:{meridian.server_port}",
               "MERIDIAN_API_KEY": "fixture-key", "CHATGPT_ACCESS_TOKEN": "fixture-token",
               "CHATGPT_ACCOUNT_ID": "fixture-account",
               "CHATGPT_API_BASE": f"http://127.0.0.1:{upstream.server_port}"}
        process = subprocess.Popen([str(Path(binary).resolve())], env=env)
        try:
            wait_for_proxy(process, port)
            body = {"model": "chatgpt", "instructions": "Read the requested file.",
                    "input": [{"role": "user", "content": [{"type": "input_text", "text": "Read marker"}]}],
                    "stream": True, "store": False, "tools": [TOOL], "prompt_cache_key": IDENTITY}
            for turn in range(2):
                if turn:
                    body["input"] += [CALL, {"type": "function_call_output", "call_id": CALL["call_id"],
                                            "output": "fixture contents"}]
                upstream.release.clear()
                post(port, body, upstream)
                path, headers, received = upstream.records[-1]
                assert path.split("?")[0] == "/responses", path
                assert headers.get("Authorization") == "Bearer fixture-token"
                assert headers.get("chatgpt-account-id") == "fixture-account"
                assert headers.get("session-id") == IDENTITY
                assert not headers.get("cookie") and not headers.get("x-api-key")
                assert received["model"] == MODEL and received["stream"] is True
                assert received["input"] == body["input"], received["input"]
                # Rig explicitly requests non-strict mode for unmarked function tools.
                assert received["tools"] == [{**TOOL, "strict": False}], received["tools"]
            assert len(upstream.records) == 2
        finally:
            process.terminate()
            process.wait(8)
    print("Rig ChatGPT Responses streaming, tool-result replay and credential isolation passed")


if __name__ == "__main__":
    run(sys.argv[1])
