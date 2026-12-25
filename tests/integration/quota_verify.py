#!/usr/bin/env python3
import json, os, subprocess, sys, threading, tempfile
from pathlib import Path
from http.server import BaseHTTPRequestHandler
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

binary = os.path.abspath(sys.argv[1])
class Fixture(BaseHTTPRequestHandler):
    calls = []
    malformed = False
    def log_message(self, *args): pass
    def reply(self, body):
        data = json.dumps(body).encode(); self.send_response(200); self.send_header('Content-Length', str(len(data))); self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        self.calls.append((self.command, self.path, self.headers.get('Authorization')))
        if self.path == '/api/balance': self.reply({'included': {'session': {'remaining_percent': 80, 'resets_at': '2030-01-01T00:00:00Z'}, 'weekly': {'remaining_percent': 70, 'resets_at': '2030-01-07T00:00:00Z'}}})
        elif self.path == '/inference/go/v1/usage': self.reply({'usage': {'rolling': {'status': 'ok', 'percent': 20, 'resetsAt': '2030-01-01T00:00:00Z'}, 'weekly': {'status': 'ok', 'percent': 30, 'resetsAt': '2030-01-07T00:00:00Z'}, 'monthly': {'status': 'ok', 'percent': 40, 'resetsAt': '2030-02-01T00:00:00Z'}}})
        elif self.path == '/v1/key': self.reply({'data': {'limit': 10, 'limit_remaining': 4, 'limit_reset': None, 'usage_monthly': 6}})
        else: self.send_error(404)
    def do_POST(self):
        self.calls.append((self.command, self.path, self.headers.get('Authorization'), self.headers.get('anthropic-version'), self.headers.get('x-opencode-session')))
        self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.malformed:
            self.reply({'id':'fixture-response'}); return
        self.reply({'id':'fixture-response', 'status':'completed', 'type':'message', 'stop_reason':'end_turn', 'content':[{'type':'text','text':'ok'}], 'output':[{'type':'message','content':[{'type':'output_text','text':'ok'}]}]})

server = LoopbackServer(('127.0.0.1', 0), Fixture)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:%d' % server.server_port
config = tempfile.TemporaryDirectory()
settings = Path(config.name) / 'rproxy/settings.json'
settings.parent.mkdir()
settings.write_text(json.dumps({'connections': {'my-cloud': {'provider': 'ollama-cloud', 'key_env': 'CUSTOM_QUOTA_KEY'}, 'ollama-cloud': {'provider': 'opencode-go', 'key_env': 'CUSTOM_QUOTA_KEY'}, 'unsupported': {'provider': 'chatgpt'}}}))
try:
    def run(provider, infer=False):
        env = os.environ.copy(); env.update({'XDG_CONFIG_HOME':config.name, 'MERIDIAN_ADDR':base.removeprefix('http://'), 'MERIDIAN_API_KEY':'fixture-meridian-key', 'RPROXY_QUOTA_TEST_BASE_URL':base, 'CUSTOM_QUOTA_KEY':'fixture-custom-secret', 'OLLAMA_API_KEY':'fixture-ollama-secret', 'OPENCODE_API_KEY':'fixture-go-secret', 'OLLAMA_QUOTA_PROBE_MODEL':'fixture-model', 'OPENCODE_GO_QUOTA_PROBE_MODEL':'fixture-model', 'OPENROUTER_API_KEY':'fixture-router-secret', 'OPENROUTER_QUOTA_PROBE_MODEL':'fixture-model'})
        args = [binary, 'quota', 'verify', provider, '--json'] + (['--inference'] if infer else [])
        p = subprocess.run(args, env=env, text=True, capture_output=True)
        assert p.returncode == 0, (p.returncode, p.stderr)
        assert 'fixture-ollama-secret' not in p.stdout + p.stderr and 'fixture-go-secret' not in p.stdout + p.stderr
        return json.loads(p.stdout)
    settings.write_text('{}')
    for provider, key, path in [('ollama-cloud','fixture-ollama-secret','/api/balance'), ('opencode-go','fixture-go-secret','/inference/go/v1/usage'), ('openrouter','fixture-router-secret','/v1/key')]:
        Fixture.calls.clear(); result = run(provider)
        assert result['status'] == 'unavailable' and result['evidence'] == 'quota_only', result
        assert Fixture.calls == [('GET', path, 'Bearer '+key)], Fixture.calls
        Fixture.calls.clear(); result = run(provider, True)
        assert result['status'] == 'verified' and result['evidence'] == 'fixture_same_credential', result
        assert len(Fixture.calls) == 3 and all(c[2] == 'Bearer '+key for c in Fixture.calls), Fixture.calls
        prefix = '/v1' if provider != 'opencode-go' else '/inference/go'
        assert Fixture.calls[1][1] == (prefix + ('/responses' if provider != 'opencode-go' else '/openai/v1/responses'))
        assert Fixture.calls[2][1] == (prefix + ('/messages' if provider != 'opencode-go' else '/anthropic/v1/messages'))
        assert Fixture.calls[2][3] == '2023-06-01'
        if provider == 'opencode-go': assert Fixture.calls[1][4] == Fixture.calls[2][4] == 'fixture-session'
    settings.write_text(json.dumps({'connections': {'my-cloud': {'provider': 'ollama-cloud', 'key_env': 'CUSTOM_QUOTA_KEY'}, 'ollama-cloud': {'provider': 'opencode-go', 'key_env': 'CUSTOM_QUOTA_KEY'}, 'unsupported': {'provider': 'chatgpt'}}}))
    Fixture.calls.clear(); result = run('my-cloud', True)
    assert result['evidence'] == 'fixture_same_credential' and len(Fixture.calls) == 3, result
    assert all(call[2] == 'Bearer fixture-custom-secret' for call in Fixture.calls), Fixture.calls
    Fixture.calls.clear(); result = run('ollama-cloud', True)
    assert result['evidence'] == 'fixture_same_credential' and Fixture.calls[0][1] == '/inference/go/v1/usage', result
    assert all(call[2] == 'Bearer fixture-custom-secret' for call in Fixture.calls), Fixture.calls
    Fixture.calls.clear(); result = run('unsupported', True)
    assert result['status'] == 'unavailable' and not Fixture.calls, result
    settings.write_text('{}')
    Fixture.malformed = True
    result = run('ollama-cloud', True)
    assert result['status'] == 'unavailable' and result['evidence'] == 'quota_only', result
    Fixture.malformed = False
    # Meridian gets one read, and this fixture has no such page. `--inference` sends it nothing.
    for provider, reads in [('meridian', [('GET', '/v1/usage/quota/all', None)]), ('chatgpt', [])]:
        Fixture.calls.clear(); result = run(provider, True)
        assert result['status'] == 'unavailable' and Fixture.calls == reads, (result, Fixture.calls)
finally:
    server.shutdown(); server.server_close(); config.cleanup()
print('quota identity fixtures passed')
