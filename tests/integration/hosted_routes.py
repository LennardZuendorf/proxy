"""Loopback coverage for named hosted routes and legacy model visibility."""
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

    def log_message(self, *args):
        pass

    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def record(self, body=None):
        self.calls.append((self.command, self.path, dict(self.headers), body))

    def do_GET(self):
        self.record()
        reset = '2030-01-01T00:00:00Z'
        if self.path == '/api/balance':
            self.reply({'included': {'session': {'remaining_percent': 80, 'resets_at': reset}, 'weekly': {'remaining_percent': 70, 'resets_at': reset}}})
        elif self.path == '/inference/go/v1/usage':
            self.reply({'usage': {name: {'percent': 20, 'status': 'ok', 'resetsAt': reset} for name in ('rolling', 'weekly', 'monthly')}})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud-fixture'}]})
        elif self.path == '/inference/go/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'go-fixture', 'object': 'model', 'type': 'chat', 'capabilities': {'tools': {'supported': True}}, 'limit': {'context': 128000, 'output': 8192}, 'modalities': {'input': ['text'], 'output': ['text']}}]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.record(body)
        self.reply({'id': 'fixture-response', 'status': 'completed', 'type': 'message', 'stop_reason': 'end_turn', 'content': [{'type': 'text', 'text': 'ok'}], 'output': [{'type': 'message', 'content': [{'type': 'output_text', 'text': 'ok'}]}], 'usage': {'opencode': {'billing_source': 'subscription', 'cost': 0}}})


def run(binary):
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            config.write_text(json.dumps({
                'aliases': {'legacy': {'primary': {'provider': 'chatgpt', 'model': 'legacy-model'}}},
                'connections': {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True}, 'go': {'provider': 'opencode-go', 'included_only_confirmed': True}},
                'routes': {'cloud-model': {'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'}]}, 'go-model': {'preferred': [{'connection': 'go', 'model': 'go-fixture'}]}},
            }))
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
                    assert status == 200 and {m['id'] for m in json.loads(data)['data']} == {'legacy', 'cloud-model', 'go-model'}, data
                    for alias in ('cloud-model', 'go-model'):
                        for _ in range(200):
                            status, data = request('GET', '/internal/routes/explain?alias=' + alias)
                            if status == 200 and isinstance(json.loads(data).get('decision'), dict):
                                break
                            time.sleep(.025)
                        else:
                            raise AssertionError(('cached route did not become ready', alias, data))
                    for alias, provider, key, prefix in [('cloud-model', 'cloud-fixture', 'fixture-ollama-secret', ''), ('go-model', 'go-fixture', 'fixture-go-secret', '/inference/go')]:
                        for protocol in ('responses', 'messages'):
                            body = {'model': alias, 'input': 'hello', 'store': False} if protocol == 'responses' else {'model': alias, 'messages': [{'role': 'user', 'content': 'hello'}], 'max_tokens': 16}
                            headers = {'Content-Type': 'application/json', 'Authorization': 'Bearer browser-secret', 'x-api-key': 'browser-api-secret', 'x-rproxy-client': 'fixture-client', 'x-rproxy-session': f'{alias}-{protocol}', 'x-rproxy-session-state': 'new'}
                            before = len(Fixture.calls)
                            status, data = request('POST', '/v1/' + protocol, body, headers)
                            assert status == 200, (alias, protocol, status, data)
                            posts = [call for call in Fixture.calls[before:] if call[0] == 'POST']
                            assert len(posts) == 1, posts
                            _, path, upstream_headers, upstream_body = posts[0]
                            expected = '/v1/' + protocol if not prefix else prefix + ('/openai/v1/responses' if protocol == 'responses' else '/anthropic/v1/messages')
                            assert path == expected and upstream_body['model'] == provider, posts
                            lower = {k.lower(): v for k, v in upstream_headers.items()}
                            assert lower.get('authorization') == 'Bearer ' + key and 'x-api-key' not in lower, lower
                            assert 'browser-secret' not in str(lower) and 'browser-api-secret' not in str(lower), lower
                            if prefix:
                                assert lower.get('x-opencode-session'), lower
                            if protocol == 'messages':
                                assert lower.get('anthropic-version') == '2023-06-01', lower
                    # Claude Code sends only its own session header, which is also the last choice.
                    body = {'model': 'go-model', 'messages': [{'role': 'user', 'content': 'hello'}], 'max_tokens': 16}
                    claude = {'Content-Type': 'application/json', 'x-claude-code-session-id': 'fixture-claude'}
                    others = ('x-opencode-session', 'session-id', 'session_id', 'x-session-affinity', 'x-rproxy-session')
                    for extra, session in [({}, 'fixture-claude')] + [({name: 'fixture-other'}, 'fixture-other') for name in others]:
                        before = len(Fixture.calls)
                        status, data = request('POST', '/v1/messages', body, {**claude, **extra})
                        assert status == 200, (extra, status, data)
                        posts = [call for call in Fixture.calls[before:] if call[0] == 'POST']
                        assert [call[1] for call in posts] == ['/inference/go/anthropic/v1/messages'], posts
                        lower = {k.lower(): v for k, v in posts[0][2].items()}
                        assert lower.get('x-opencode-session') == session, (extra, lower)
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    run(os.path.abspath(sys.argv[1]))
    print('quota routing fixtures passed')
