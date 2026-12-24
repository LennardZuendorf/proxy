"""Exercise installed OMP and OpenCode through rproxy with local Anthropic SSE.

Usage: python3 tests/smoke_omp_opencode.py /path/to/rproxy
"""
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
from loopback import LoopbackServer

MARKER = 'fixture-prompt-8742'
ANSWER = 'fixture-answer-8742'
MODEL = 'claude-sonnet-4-5'


def event(name, **fields):
    return ('event: ' + name + '\ndata: ' + json.dumps({'type': name, **fields}) + '\n\n').encode()


class Fixture(BaseHTTPRequestHandler):
    calls = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == '/api/balance':
            body = {'included': {'session': {'remaining_percent': 80, 'resets_at': '2030-01-01T00:00:00Z'}, 'weekly': {'remaining_percent': 70, 'resets_at': '2030-01-01T00:00:00Z'}}}
        elif self.path == '/api/tags':
            body = {'models': [{'name': 'cloud-fixture'}]}
        else:
            self.send_error(404)
            return
        payload = json.dumps(body).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.calls.append((self.path, body, dict(self.headers)))
        is_followup = any(part.get('type') == 'tool_result' for message in body.get('messages', []) for part in (message.get('content') if isinstance(message.get('content'), list) else []) if isinstance(part, dict))
        tools = body.get('tools', [])
        read_tool = next((t for t in tools if t.get('name', '').lower() == 'read'), None)
        if not is_followup and read_tool:
            properties = read_tool.get('input_schema', {}).get('properties', {})
            path_key = 'filePath' if 'filePath' in properties else 'path'
            tool_events = [event('content_block_start', index=0, content_block={'type': 'tool_use', 'id': 'toolu_fixture', 'name': read_tool['name'], 'input': {}}), event('content_block_delta', index=0, delta={'type': 'input_json_delta', 'partial_json': json.dumps({path_key: 'marker.txt'})}), event('content_block_stop', index=0)]
        else:
            tool_events = [event('content_block_start', index=0, content_block={'type': 'text', 'text': ''}), event('content_block_delta', index=0, delta={'type': 'text_delta', 'text': ANSWER}), event('content_block_stop', index=0)]
        payload = b''.join([
            event('message_start', message={'id': 'msg_fixture', 'type': 'message', 'role': 'assistant', 'model': 'cloud-fixture', 'content': [], 'stop_reason': None, 'usage': {'input_tokens': 10, 'output_tokens': 0}}),
            *tool_events,
            event('message_delta', delta={'stop_reason': 'tool_use' if not is_followup and read_tool else 'end_turn', 'stop_sequence': None}, usage={'output_tokens': 5}),
            event('message_stop'),
        ])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main(binary):
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for d in ('home', 'config/rproxy', 'data', 'cache', 'state', 'work'):
                (root / d).mkdir(parents=True, exist_ok=True)
            (root / 'work/marker.txt').write_text('fixture-file-8742')
            settings = {'connections': {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True}}, 'routes': {MODEL: {'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'}]}}}
            (root / 'config/rproxy/settings.json').write_text(json.dumps(settings))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            base = f'http://127.0.0.1:{port}'
            env = {'PATH': os.environ['PATH'], 'HOME': str(root / 'home'), 'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_DATA_HOME': str(root / 'data'), 'XDG_CACHE_HOME': str(root / 'cache'), 'XDG_STATE_HOME': str(root / 'state'), 'TMPDIR': temp, 'PROXY_ADDR': f'127.0.0.1:{port}', 'RPROXY_QUOTA_TEST_BASE_URL': f'http://127.0.0.1:{server.server_port}', 'OLLAMA_API_KEY': 'fixture-upstream-key', 'ANTHROPIC_API_KEY': 'fixture-client-key', 'ANTHROPIC_BASE_URL': base, 'OPENCODE_DISABLE_MODELS_FETCH': 'true', 'HTTP_PROXY': 'http://127.0.0.1:1', 'HTTPS_PROXY': 'http://127.0.0.1:1', 'ALL_PROXY': 'http://127.0.0.1:1', 'NO_PROXY': '127.0.0.1,localhost', 'NO_COLOR': '1'}
            config = {'$schema': 'https://opencode.ai/config.json', 'provider': {'anthropic': {'options': {'baseURL': base + '/v1', 'apiKey': 'fixture-client-key'}, 'models': {MODEL: {'name': MODEL}}}}}
            (root / 'config/opencode').mkdir()
            (root / 'config/opencode/opencode.json').write_text(json.dumps(config))
            proxy_profile = f'(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:{server.server_port}"))'
            client_profile = '(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))'
            with tempfile.TemporaryFile(mode='w+') as proxy_log, subprocess.Popen(['/usr/bin/sandbox-exec', '-p', proxy_profile, binary], env=env, stdout=proxy_log, stderr=subprocess.STDOUT) as proxy:
                try:
                    for _ in range(100):
                        try:
                            c = http.client.HTTPConnection('127.0.0.1', port, timeout=1)
                            c.request('GET', '/v1/models')
                            c.getresponse().read()
                            c.close()
                            break
                        except OSError:
                            if proxy.poll() is not None:
                                proxy_log.seek(0)
                                raise RuntimeError('proxy exited: ' + proxy_log.read())
                            time.sleep(.05)
                    else:
                        raise RuntimeError('proxy did not start')
                    commands = [
                        ['omp', '-p', '--model', 'anthropic/' + MODEL, '--offline', '--no-tools', '--tools', 'read', '--auto-approve', '--no-extensions', '--no-skills', '--no-rules', '--no-context-files', '--no-session', '--no-title', MARKER],
                        ['opencode', 'run', '--standalone', '--model', 'anthropic/' + MODEL, '--title', 'fixture', '--auto', MARKER],
                    ]
                    for cmd in commands:
                        before = len(Fixture.calls)
                        p = subprocess.run(['/usr/bin/sandbox-exec', '-p', client_profile, *cmd], env=env, cwd=root / 'work', capture_output=True, text=True, timeout=60)
                        print('COMMAND:', ' '.join(cmd), '\nEXIT:', p.returncode, '\nSTDOUT:', p.stdout, '\nSTDERR:', p.stderr, flush=True)
                        calls = Fixture.calls[before:]
                        print('FIXTURE:', [(path, body.get('model'), MARKER in json.dumps(body)) for path, body, _ in calls], flush=True)
                        assert p.returncode == 0 and ANSWER in p.stdout, cmd[0] + ' failed'
                        assert len(calls) >= 2 and all(path == '/v1/messages' and body['model'] == 'cloud-fixture' and MARKER in json.dumps(body) for path, body, _ in calls)
                        assert 'fixture-file-8742' in json.dumps(calls[-1][1]), 'client did not send file contents'
                        assert {k.lower(): v for k, v in calls[0][2].items()}.get('authorization') == 'Bearer fixture-upstream-key'
                finally:
                    if proxy.poll() is None:
                        proxy.terminate()
                        try:
                            proxy.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            proxy.kill()
                            proxy.wait()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    main(os.path.abspath(sys.argv[1]))
