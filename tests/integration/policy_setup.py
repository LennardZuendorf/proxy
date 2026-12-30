"""Drive policy setup and the gated Meridian cutover with isolated settings."""
import copy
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

MODEL = "gpt-6.2-sol"
SEAT = "work-gpt"
CHAT = {"connection": "old-chat", "model": MODEL, "effort": "high", "weight": 4}
CLAUDE = {"connection": "claude", "model": "claude-opus-5-5"}


class Meridian(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_json(self, result, served_profile=None):
        data = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        if served_profile is not None:
            self.send_header("x-meridian-served-profile", served_profile)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.server.calls.append(("GET", self.path))
        if self.path == "/v1/models":
            self.send_json({"object": "list", "data": [{"id": MODEL}]})
        elif self.path == "/v1/usage/quota/all":
            now = int(time.time() * 1000) - 1
            self.send_json({"profiles": [{
                "id": SEAT, "type": "chatgpt", "fetchedAt": now, "creditsPolicy": "never",
                "windows": [{
                    "type": window,
                    "utilization": .1,
                    "resetsAt": now + duration,
                } for window, duration in (("five_hour", 18_000_000), ("seven_day", 604_800_000))],
            }]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append(("POST", self.path, self.headers.get("x-meridian-profile")))
        assert self.path == "/v1/responses" and body["model"] == MODEL, body
        assert body["store"] is False
        self.send_json(
            {"status": "completed", "model": MODEL},
            served_profile=SEAT if self.server.accept else "wrong-seat",
        )


@contextmanager
def upstream():
    with LoopbackServer(("127.0.0.1", 0), Meridian) as server:
        server.accept = True
        server.calls = []
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


def fixture(root, port):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        proxy_port = reservation.getsockname()[1]
    path = root / "rproxy/settings.json"
    path.parent.mkdir()
    env = {
        "HOME": str(root), "XDG_CONFIG_HOME": str(root), "PATH": os.environ["PATH"],
        "PROXY_ADDR": f"127.0.0.1:{proxy_port}", "MERIDIAN_ADDR": f"127.0.0.1:{port}",
    }
    settings = {
        "version": 1,
        "connections": {"old-chat": {"provider": "chatgpt"}, "claude": {"provider": "meridian"}},
        "routes": {"smart": {"targets": [CLAUDE, CHAT], "saving": [CHAT], "mode": "intelligent"}},
    }
    path.write_text(json.dumps(settings))
    return path, env


def run(binary, env, lines, *args):
    return subprocess.run(
        [binary, "policy", "setup", *args], env=env, input="\n".join(lines) + "\n",
        capture_output=True, text=True, timeout=30,
    )


def main(binary):
    with tempfile.TemporaryDirectory() as root, upstream() as server:
        path, env = fixture(Path(root), server.server_port)
        original = path.read_bytes()
        new_seat = ["mixed", "", "c", "gpt-seat", "chatgpt", SEAT]
        reply = run(binary, env, new_seat + ["m", "gpt-seat", "r"], "--dry-run")
        assert reply.returncode == 0 and "Would replace" in reply.stdout, reply
        assert path.read_bytes() == original and not server.calls

        reply = run(binary, env, new_seat + ["q"])
        assert reply.returncode == 0 and path.read_bytes() == original

        server.accept = False
        reply = run(binary, env, new_seat + ["m", "gpt-seat", "y", "r"])
        assert reply.returncode != 0 and "different seat" in reply.stdout, reply
        assert path.read_bytes() == original

        server.accept = True
        server.calls.clear()
        reply = run(binary, env, new_seat + [
            "c", "untested", "chatgpt", "other-seat",
            "m", "gpt-seat", "y",
            "t", "smart", "n", "untested/" + MODEL, "", "", "r", "y",
        ])
        assert reply.returncode != 0 and "verification expired" in reply.stderr, reply
        assert path.read_bytes() == original

        server.calls.clear()
        rules = {"reserves": {"weekly": {"kind": "per_day_remaining", "percent_per_day": 10}}}
        reply = run(binary, env, new_seat + [
            "t", "smart", "", "a", "provider", "claude",
            "r", "weekly", "per_day_remaining", "10", "", "",
            "m", "gpt-seat", "y", "r", "y",
        ])
        assert reply.returncode == 0 and "Saved routing profile mixed." in reply.stdout, reply
        settings = json.loads(path.read_text())
        assert settings["version"] == 2
        assert settings["provider_policies"]["claude"] == rules
        assert settings["routing_profiles"]["mixed"]["preset"] == "pace_allowance"
        route = copy.deepcopy(settings["routes"]["smart"])
        assert route["routing_profile"] == "mixed"
        expected = {**CHAT, "connection": "gpt-seat"}
        assert route["targets"] == [CLAUDE, expected] and route["saving"] == [expected], route
        assert settings["connections"]["old-chat"]["provider"] == "chatgpt"
        assert [call for call in server.calls if call[0] == "POST"] == [("POST", "/v1/responses", SEAT)]
        assert [backup.read_bytes() for backup in path.parent.glob("settings.v1.*.json")] == [original]

        server.calls.clear()
        reply = run(binary, env, [
            "mixed", "", "a", "route-selection", "smart", "exhaust_in_order", "{}", "r", "y",
        ])
        assert reply.returncode == 0, reply
        assert json.loads(path.read_text())["routes"]["smart"]["preset"] == "exhaust_in_order"
        assert not server.calls, server.calls
    print("Policy setup, offline draft, cancellation, wrong-seat refusal and verified cutover passed.")


if __name__ == "__main__":
    main(str(Path(sys.argv[1]).resolve()))
