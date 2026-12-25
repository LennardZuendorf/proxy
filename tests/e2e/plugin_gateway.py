"""Run native OMP and OpenCode through built rproxy and a loopback SSE upstream.

Usage: python3 tests/e2e/plugin_gateway.py /path/to/rproxy
"""

import http.client
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import urlsplit
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

ROOT = Path(__file__).resolve().parents[2]
PROMPT = "Read marker.txt. Fixture prompt for the named route."
MARKER = "rproxy-local-file-content"
ANSWER = "rproxy-streamed-fixture-answer"
CALL_ID = "call_read_fixture"
CLOUD_PATHS = ("/v1/messages", "/v1/responses")
GO_MESSAGES = "/inference/go/anthropic/v1/messages"


def event(kind, **fields):
    payload = json.dumps({"type": kind, **fields})
    return f"event: {kind}\ndata: {payload}\n\n".encode()


def message_blocks(body):
    return [
        block
        for message in body["messages"]
        if isinstance(message.get("content"), list)
        for block in message["content"]
    ]


def messages_events(body, name, arguments):
    message = {
        "id": "msg_fixture", "type": "message", "role": "assistant", "model": body["model"],
        "content": [], "stop_reason": None, "stop_sequence": None,
        "usage": {"input_tokens": 1, "output_tokens": 0},
    }
    if name:
        block = {"type": "tool_use", "id": CALL_ID, "name": name, "input": {}}
        delta = {"type": "input_json_delta", "partial_json": json.dumps(arguments)}
    else:
        block = {"type": "text", "text": ""}
        delta = {"type": "text_delta", "text": ANSWER}
    return [
        event("message_start", message=message),
        event("content_block_start", index=0, content_block=block),
        event("content_block_delta", index=0, delta=delta),
        event("content_block_stop", index=0),
        event("message_delta", delta={"stop_reason": "tool_use" if name else "end_turn",
                                      "stop_sequence": None}, usage={"output_tokens": 1}),
        event("message_stop"),
    ]


def responses_events(body, name, arguments):
    response = {
        "id": "resp_fixture", "object": "response", "created_at": 1, "model": body["model"],
        "status": "in_progress", "output": [], "error": None, "incomplete_details": None,
    }
    if name:
        arguments_json = json.dumps(arguments)
        item_id = "fc_fixture"
        item = {"id": item_id, "type": "function_call", "status": "completed",
                "call_id": CALL_ID, "name": name, "arguments": arguments_json}
        initial = {**item, "status": "in_progress", "arguments": ""}
        output = [
            event("response.function_call_arguments.delta", item_id=item_id, output_index=0,
                  delta=arguments_json),
            event("response.function_call_arguments.done", item_id=item_id, output_index=0,
                  arguments=arguments_json),
        ]
    else:
        item_id = "msg_fixture"
        part = {"type": "output_text", "text": ANSWER, "annotations": []}
        item = {"id": item_id, "type": "message", "role": "assistant", "status": "completed",
                "content": [part]}
        initial = {**item, "status": "in_progress", "content": []}
        position = {"item_id": item_id, "output_index": 0, "content_index": 0}
        output = [
            event("response.content_part.added", **position, part={**part, "text": ""}),
            event("response.output_text.delta", **position, delta=ANSWER),
            event("response.output_text.done", **position, text=ANSWER),
            event("response.content_part.done", **position, part=part),
        ]
    usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2,
             "input_tokens_details": {"cached_tokens": 0},
             "output_tokens_details": {"reasoning_tokens": 0}}
    return [
        event("response.created", response=response),
        event("response.output_item.added", output_index=0, item=initial),
        *output,
        event("response.output_item.done", output_index=0, item=item),
        event("response.completed", response={**response, "status": "completed",
                                               "output": [item], "usage": usage}),
    ]


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def begin_reply(self, content_type, length):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(length))
        self.end_headers()

    def do_GET(self):
        reset = "2030-01-01T00:00:00Z"
        balance = {"remaining_percent": 80, "resets_at": reset}
        usage = {"status": "ok", "percent": 20, "resetsAt": reset}
        bodies = {
            "/api/tags": {"models": [{"name": "cloud-fixture"}]},
            "/api/balance": {"included": {"session": balance, "weekly": balance}},
            "/inference/go/v1/models": {"data": [{
                "id": "go-fixture", "type": "chat", "capabilities": {"tools": {"supported": True}},
                "modalities": {"input": ["text"], "output": ["text"]},
            }]},
            "/inference/go/v1/usage": {"usage": dict.fromkeys(("rolling", "weekly", "monthly"), usage)},
        }
        if self.path not in bodies:
            self.send_error(404)
            return
        payload = json.dumps(bodies[self.path]).encode()
        self.begin_reply("application/json", len(payload))
        self.wfile.write(payload)

    def do_POST(self):
        path = urlsplit(self.path).path
        if path not in (*CLOUD_PATHS, GO_MESSAGES):
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        headers = {key.lower(): value for key, value in self.headers.items()}
        self.server.calls.append((path, body, headers))
        responses = path == "/v1/responses"
        history = body["input"] if responses else message_blocks(body)
        has_result = any(item.get("type") == ("function_call_output" if responses else "tool_result")
                         for item in history)
        read_tool = next((tool for tool in body.get("tools", [])
                          if tool.get("name", "").lstrip("_").lower() == "read"), None)
        name = None
        arguments = {}
        if read_tool and not has_result:
            name = read_tool["name"]
            schema = read_tool["parameters" if responses else "input_schema"]
            path_key = "filePath" if "filePath" in schema.get("properties", {}) else "path"
            arguments = {path_key: str(self.server.marker)}
        frames = responses_events(body, name, arguments) if responses else messages_events(body, name, arguments)
        self.begin_reply("text/event-stream", sum(map(len, frames)))
        for frame in frames:
            self.wfile.write(frame)
            self.wfile.flush()


def wait_for_gateway(process, port):
    for _ in range(100):
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
        try:
            conn.request("GET", "/v1/models")
            response = conn.getresponse()
            assert response.status == 200
            return {model["id"] for model in json.loads(response.read())["data"]}
        except OSError:
            if process.poll() is not None:
                break
            time.sleep(.05)
        finally:
            conn.close()
    raise AssertionError("rproxy did not start")


def assert_wire(calls, path, model, key, session=None):
    trace = [(call_path, body["model"]) for call_path, body, _ in calls]
    assert len(trace) >= 2 and all(call == (path, model) for call in trace), trace
    assert all(headers.get("authorization") == f"Bearer {key}" for _, _, headers in calls)
    assert PROMPT in json.dumps(calls[0][1]), calls
    if session:
        assert all(headers.get("x-opencode-session") == session
                   for _, _, headers in calls), calls
    if path == "/v1/responses":
        for _, body, _ in calls:
            assert body.get("store") is False
            assert all(body.get(field) is None for field in ("previous_response_id", "conversation", "prompt"))
            assert all(tool["type"] == "function" for tool in body.get("tools", []))
            assert all(item.get("type") not in {"item_reference", "reasoning", "custom_tool_call",
                                               "custom_tool_call_output"} for item in body["input"])
        follow_up = calls[-1][1]["input"]
        assert any(item.get("type") == "function_call" and item["call_id"] == CALL_ID
                   for item in follow_up), follow_up
        assert any(item.get("type") == "function_call_output" and item["call_id"] == CALL_ID
                   and MARKER in json.dumps(item["output"]) for item in follow_up), follow_up
    else:
        follow_up = message_blocks(calls[-1][1])
        assert any(item.get("type") == "tool_use" and item["id"] == CALL_ID
                   for item in follow_up), follow_up
        assert any(item.get("type") == "tool_result" and item["tool_use_id"] == CALL_ID
                   and MARKER in json.dumps(item["content"]) for item in follow_up), follow_up


def run(binary):
    for host in ("omp", "opencode"):
        assert shutil.which(host), f"{host} must be on PATH"
    with tempfile.TemporaryDirectory(prefix="rproxy-plugin-gateway-") as directory, \
            LoopbackServer(("127.0.0.1", 0), Upstream) as server:
        home = Path(directory)
        work = home / "work"
        work.mkdir()
        server.marker = work / "marker.txt"
        server.marker.write_text(MARKER)
        server.calls = []
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        env = {
            "PATH": f"{binary.parent}{os.pathsep}{os.environ['PATH']}", "HOME": str(home),
            "TMPDIR": str(home), "TERM": "dumb", "NO_COLOR": "1",
            "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1",
            "ALL_PROXY": "http://127.0.0.1:1", "NO_PROXY": "127.0.0.1,localhost",
            "OPENCODE_DISABLE_MODELS_FETCH": "true",
            "PROXY_ADDR": f"127.0.0.1:{port}",
            "RPROXY_QUOTA_TEST_BASE_URL": f"http://127.0.0.1:{server.server_port}",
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
            "version": 1,
            "connections": {
                "cloud": {"provider": "ollama-cloud", "included_only_confirmed": True},
                "go": {"provider": "opencode-go", "included_only_confirmed": True},
                "gpt": {"provider": "chatgpt"},
            },
            "routes": {
                "named-messages": {"targets": [cloud]},
                # A ChatGPT target makes the route speak Responses. The saving list is not used here.
                "named-responses": {"targets": [cloud], "saving": [{"connection": "gpt", "model": "gpt-fixture"}]},
                "named-go": {"targets": [go]},
            },
        }))
        config = work / "opencode.json"
        config.write_text(json.dumps({"plugins": [str(ROOT / "plugins/opencode")]}))
        sandbox = []
        if sys.platform == "darwin" and Path("/usr/bin/sandbox-exec").is_file():
            sandbox = ["/usr/bin/sandbox-exec", "-p",
                       '(version 1)(allow default)(deny network-outbound)'
                       '(allow network-outbound (remote ip "localhost:*"))']

        def run_host(*cmd):
            result = subprocess.run([*sandbox, *cmd], cwd=work, env=env, text=True,
                                    capture_output=True, timeout=60)
            assert result.returncode == 0, (cmd, result.stdout, result.stderr)
            return result.stdout

        run_host("omp", "plugin", "link", str(ROOT / "plugins/omp"), "--scope=user")
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            with tempfile.TemporaryFile(mode="w+") as log, subprocess.Popen(
                [*sandbox, str(binary)], cwd=work, env=env, stdout=log, stderr=subprocess.STDOUT,
            ) as process:
                try:
                    models = wait_for_gateway(process, port)
                    assert models == {"named-messages", "named-responses", "named-go"}, models
                    print(run_host("omp", "--version").strip(), flush=True)
                    print(run_host("opencode", "--version").strip(), flush=True)
                    for host in ("omp", "opencode"):
                        for alias, path in zip(("named-messages", "named-responses"), CLOUD_PATHS):
                            before = len(server.calls)
                            if host == "omp":
                                output = run_host(
                                    host, "--model", "rproxy/" + alias, "--tools", "read",
                                    "--auto-approve", "--no-title", "--offline", "--no-lsp",
                                    "--no-pty", "--no-session", "-p", PROMPT,
                                )
                            else:
                                output = run_host(
                                    host, "run", "--standalone", "--model", "rproxy/" + alias,
                                    "--title", "fixture", "--auto", "--format", "json", PROMPT,
                                )
                            assert ANSWER in output, (host, alias, output)
                            assert_wire(server.calls[before:], path, "cloud-fixture", "fixture-cloud-key")
                            print(f"{host} {alias} streamed tool round trip passed", flush=True)

                    before = len(server.calls)
                    output = run_host("omp", "--model", "rproxy/named-go", "--tools", "read",
                                      "--auto-approve", "--no-title", "--offline", "--no-lsp",
                                      "--no-pty", "--no-session", "-p", PROMPT)
                    assert ANSWER in output, output
                    calls = server.calls[before:]
                    session = calls[0][2].get("x-opencode-session") if calls else None
                    assert session, calls
                    assert_wire(calls, GO_MESSAGES, "go-fixture", "fixture-go-key", session)
                    print("OMP Go streamed tool round trip and coding identity passed", flush=True)

                    before = len(server.calls)
                    output = run_host("opencode", "run", "--standalone", "--model", "rproxy/named-go",
                                      "--title", "fixture", "--auto", "--format", "json", PROMPT)
                    assert ANSWER in output, output
                    events = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
                    session = next(item["sessionID"] for item in events if item.get("sessionID"))
                    assert_wire(server.calls[before:], GO_MESSAGES, "go-fixture", "fixture-go-key", session)
                    print("OpenCode Go streamed tool round trip and coding identity passed", flush=True)
                finally:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
                    if sys.exc_info()[0] is not None:
                        log.seek(0)
                        print(log.read(), file=sys.stderr)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
