"""Exercise offline alias inspection and route edits against a real CLI."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

binary = str(Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory() as home:
    path = Path(home) / 'rproxy/settings.json'
    env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home, PROXY_ADDR='[::1]:8788',
               GENIUS_MODEL='SECRET_SEED_ONE', CHATGPT_MODEL='SECRET_SEED_TWO')
    def run(*args, ok=True):
        p = subprocess.run([binary, *args], env=env, text=True, capture_output=True)
        assert (p.returncode == 0) == ok, (args, p.stdout, p.stderr)
        return p.stdout + p.stderr
    run('settings', 'list')
    assert not path.exists(), 'settings list created settings'
    assert 'rproxy provider connect' in run('settings', 'test', 'ultra', ok=False)
    assert not path.exists(), 'settings test created settings'
    human = run('aliases')
    for name in ('ultra', 'genius', 'responsive', 'efficient'):
        assert name in human
    seeded = run('aliases', '--json')
    clean_env = dict(env)
    clean_env.pop('GENIUS_MODEL')
    clean_env.pop('CHATGPT_MODEL')
    clean = subprocess.run([binary, 'aliases', '--json'], env=clean_env, text=True, capture_output=True, check=True)
    assert seeded == clean.stdout
    data = json.loads(seeded)
    assert data['schema_version'] == 1 and data['gateway'] == 'http://[::1]:8788'
    rows = {r['id']: r for r in data['aliases']}
    assert set(rows) == {'ultra', 'genius', 'responsive', 'efficient'}
    assert rows['genius'] == dict(id='genius', label='Genius', status='unmapped', primary=None, fallback=None, transport=None)
    assert 'SECRET_SEED' not in human + json.dumps(data) and not path.exists()
    run('aliases', 'defaults', '--dry-run')
    assert not path.exists()
    run('alias', 'set', 'genius', '--fallback', 'chatgpt/gpt', ok=False)
    assert not path.exists()
    run('alias', 'set', 'genius', '--primary', 'meridian/opus', '--dry-run')
    assert not path.exists()
    run('alias', 'set', 'genius', '--primary', 'meridian/opus')
    run('alias', 'set', 'genius', '--fallback', 'chatgpt/gpt')
    run('alias', 'set', 'genius', '--primary', 'meridian/sonnet')
    rows = {r['id']: r for r in json.loads(run('aliases', '--json'))['aliases']}
    assert rows['genius']['primary']['model'] == 'sonnet'
    assert rows['genius']['fallback']['model'] == 'gpt'
    assert rows['genius']['transport'] == 'openai-responses'
    # A named route takes precedence over a legacy alias with the same ID.
    settings = json.loads(path.read_text())
    settings['connections'] = {'cloud': {'provider': 'ollama-cloud'}}
    settings['routes'] = {
        'genius': {'preferred': [{'connection': 'cloud', 'model': 'fixture'}]},
        'cloud-only': {'preferred': [{'connection': 'cloud', 'model': 'fixture'}]},
    }
    path.write_text(json.dumps(settings))
    shadowed = json.loads(run('aliases', '--json'))
    assert shadowed['schema_version'] == data['schema_version']
    assert shadowed['gateway'] == data['gateway']
    assert {r['id']: r for r in shadowed['aliases']} == {
        name: row for name, row in rows.items() if name != 'genius'
    }
    del settings['connections']
    del settings['routes']
    path.write_text(json.dumps(settings))
    run('alias', 'set', 'genius', '--fallback', 'chatgpt/gpt', '--no-fallback', ok=False)
    run('alias', 'set', 'genius', ok=False)
    run('alias', 'set', 'new', '--no-fallback', ok=False)
    run('alias', 'set', 'genius', '--no-fallback')
    assert json.loads(path.read_text())['aliases']['genius'].get('fallback') is None
    run('settings', 'set', 'genius', 'meridian/opus', 'chatgpt/gpt')
    run('settings', 'set', 'genius', 'meridian/sonnet')
    assert json.loads(path.read_text())['aliases']['genius'].get('fallback') is None
    settings = json.loads(path.read_text())
    del settings['aliases']['ultra']
    path.write_text(json.dumps(settings))
    before = path.read_bytes()
    preview = run('aliases', 'defaults', '--dry-run').lower()
    assert 'add' in preview and 'skip' in preview and path.read_bytes() == before
    run('aliases', 'defaults')
    assert json.loads(path.read_text())['aliases']['ultra'] == {}
    result = run('settings', 'test', 'ultra', ok=False)
    assert 'rproxy provider connect' in result
print('alias CLI checks passed')

# Exercise the real gateway and a local Meridian fixture. The test checks the
# reported route and the model received upstream, not merely the request status.
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class Upstream(BaseHTTPRequestHandler):
    calls = []
    def log_message(self, *args):
        pass
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"object":"list","data":[{"id":"claude-opus-5"}]}')
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.calls.append(body['model'])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        self.wfile.write(b'data: {"type":"content_block_delta","delta":{"text":"OK"}}\n\ndata: {"type":"message_stop"}\n\n')

with tempfile.TemporaryDirectory() as home, ThreadingHTTPServer(('127.0.0.1', 0), Upstream) as upstream:
    thread = threading.Thread(target=upstream.serve_forever)
    thread.start()
    try:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home, PROXY_ADDR=f'127.0.0.1:{port}', MERIDIAN_ADDR=f'127.0.0.1:{upstream.server_port}')
        subprocess.run([binary, 'alias', 'set', 'genius', '--primary', 'meridian/claude-opus-5'], env=env, check=True, capture_output=True)
        with subprocess.Popen([binary], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as gateway:
            try:
                for _ in range(100):
                    try:
                        with socket.create_connection(('127.0.0.1', port), timeout=.1):
                            break
                    except OSError:
                        time.sleep(.05)
                result = subprocess.run([binary, 'settings', 'test', 'genius'], env=env, text=True, capture_output=True)
                assert result.returncode == 0, (result.stdout, result.stderr)
                assert 'meridian/claude-opus-5 (primary)' in result.stdout
                assert Upstream.calls == ['claude-opus-5']
            finally:
                gateway.terminate()
                gateway.wait(timeout=5)
    finally:
        upstream.shutdown()
        thread.join()
print('alias routing fixture passed')
