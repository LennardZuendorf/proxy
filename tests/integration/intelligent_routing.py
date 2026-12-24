"""Synthetic loopback test for intelligent routing and session binding."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


class Fixture(BaseHTTPRequestHandler):
    calls = []
    go_exhausted = True

    def log_message(self, *args):
        pass

    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.calls.append(('GET', self.path))
        reset = '2030-01-01T00:00:00Z'
        if self.path == '/api/balance':
            self.reply({'included': {'session': {'remaining_percent': 90, 'resets_at': reset}, 'weekly': {'remaining_percent': 90, 'resets_at': reset}}})
        elif self.path == '/inference/go/v1/usage':
            self.reply({'usage': {name: {'percent': 100 if name == 'monthly' and self.go_exhausted else 10, 'status': 'rate-limited' if name == 'monthly' and self.go_exhausted else 'ok', 'resetsAt': reset} for name in ('rolling', 'weekly', 'monthly')}})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud-fixture'}]})
        elif self.path == '/inference/go/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'go-fixture', 'type': 'chat', 'capabilities': {'tools': {'supported': True}}, 'limit': {'context': 128000, 'output': 8192}, 'modalities': {'input': ['text'], 'output': ['text']}}]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.calls.append(('POST', self.path, body, dict(self.headers)))
        self.reply({'id': 'fixture-response', 'status': 'completed', 'output': [{'type': 'message', 'content': [{'type': 'output_text', 'text': 'ok'}]}]})


def run(binary):
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            config.write_text(json.dumps({'aliases': {}, 'connections': {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True}, 'go': {'provider': 'opencode-go', 'included_only_confirmed': True}}, 'routes': {'smart': {'mode': 'intelligent', 'preferred': [{'connection': 'go', 'model': 'go-fixture'}, {'connection': 'cloud', 'model': 'cloud-fixture'}]}}}))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            env = dict(os.environ, XDG_CONFIG_HOME=home, PROXY_ADDR=f'127.0.0.1:{port}', RPROXY_QUOTA_TEST_BASE_URL=f'http://127.0.0.1:{server.server_port}', OLLAMA_API_KEY='fixture-ollama-secret', OPENCODE_API_KEY='fixture-go-secret')
            with subprocess.Popen([binary], env=env) as proc:
                try:
                    def request(method, path, body=None, headers=None):
                        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
                        conn.request(method, path, json.dumps(body) if body is not None else None, headers or {})
                        response = conn.getresponse()
                        result = response.status, response.read()
                        conn.close()
                        return result
                    for _ in range(100):
                        try:
                            status, data = request('GET', '/v1/models')
                            break
                        except (ConnectionError, OSError):
                            time.sleep(.025)
                    else:
                        raise AssertionError('proxy did not start')
                    assert status == 200, data
                    for _ in range(200):
                        status, data = request('GET', '/internal/routes/explain?alias=smart')
                        explain = json.loads(data)
                        if status == 200 and (explain.get('decision') or {}).get('connection') == 'cloud':
                            break
                        time.sleep(.025)
                    else:
                        raise AssertionError(('cached cloud route did not become ready', data))
                    assert not [call for call in Fixture.calls if call[0] == 'POST'], Fixture.calls
                    body = {'model': 'smart', 'input': 'hello', 'store': False}
                    headers = {'Content-Type': 'application/json', 'x-rproxy-client': 'fixture-client', 'x-rproxy-session': 'session-1', 'x-rproxy-session-state': 'new'}
                    status, data = request('POST', '/v1/responses', body, headers)
                    assert status == 200, (status, data)
                    posts = [call for call in Fixture.calls if call[0] == 'POST']
                    assert len(posts) == 1 and posts[0][1] == '/v1/responses' and posts[0][2]['model'] == 'cloud-fixture', posts
                    Fixture.go_exhausted = False
                    headers['x-rproxy-session-state'] = 'continue'
                    status, data = request('POST', '/v1/responses', body, headers)
                    assert status == 200, (status, data)
                    posts = [call for call in Fixture.calls if call[0] == 'POST']
                    assert len(posts) == 2 and posts[-1][1] == '/v1/responses' and posts[-1][2]['model'] == 'cloud-fixture', posts
                    headers['x-rproxy-session'] = 'missing-session'
                    status, data = request('POST', '/v1/responses', body, headers)
                    assert status >= 400, (status, data)
                    assert len([call for call in Fixture.calls if call[0] == 'POST']) == 2, Fixture.calls
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    run(os.path.abspath(sys.argv[1]))
    print('smart quota routing fixtures passed')
