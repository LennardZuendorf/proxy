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
    for name in ('genius', 'smart', 'responsive', 'efficient'):
        assert name in human
    assert 'ultra' not in human
    seeded = run('aliases', '--json')
    clean_env = dict(env)
    clean_env.pop('GENIUS_MODEL')
    clean_env.pop('CHATGPT_MODEL')
    clean = subprocess.run([binary, 'aliases', '--json'], env=clean_env, text=True, capture_output=True, check=True)
    assert seeded == clean.stdout
    data = json.loads(seeded)
    assert data['schema_version'] == 1 and data['gateway'] == 'http://[::1]:8788'
    rows = {r['id']: r for r in data['aliases']}
    assert set(rows) == {'genius', 'smart', 'responsive', 'efficient'}
    assert rows['genius'] == dict(id='genius', label='Genius', status='unmapped', primary=None, fallback=None, transport=None)
    assert 'SECRET_SEED' not in human + json.dumps(data) and not path.exists()
    assert json.loads(run('aliases', '--catalog')) == {
        'schema_version': 1, 'gateway': 'http://[::1]:8788', 'models': []
    }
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
    settings = json.loads(path.read_text())
    assert settings['version'] == 1 and settings['routes']['genius'] == {'targets': [
        {'connection': 'meridian', 'model': 'sonnet'}, {'connection': 'chatgpt', 'model': 'gpt'}]}
    # The plugins reject the whole --json list for one row they cannot read, so
    # it holds only the routes that its format can express.
    settings['connections'].update({
        'cloud': {'provider': 'ollama-cloud'}, 'go': {'provider': 'opencode-go'},
        'work': {'provider': 'meridian', 'profile': 'work'}, 'second': {'provider': 'meridian', 'quota_group': 'b'},
    })
    def on(connection, model='opus', **extra):
        return {'connection': connection, 'model': model, **extra}
    settings['routes'].update({
        'efficient': {'targets': [on('chatgpt', 'gpt')]},
        'cloud-only': {'targets': [on('cloud')]},
        'effort': {'targets': [on('meridian', effort='high')]},
        'mixed': {'targets': [on('cloud'), on('go')]},
        'profile': {'targets': [on('work')]},
        'same-model': {'targets': [on('meridian'), on('second')]},
        'saver': {'targets': [on('meridian')], 'saving': [on('meridian', 'haiku')]},
        'seat': {'targets': [on('meridian', 'gpt-6')]},
        'three': {'targets': [on('meridian'), on('meridian', 'sonnet'), on('chatgpt', 'gpt')]},
        'weighted': {'mode': 'spread', 'targets': [on('meridian', weight=3), on('second', 'sonnet')]},
    })
    path.write_text(json.dumps(settings))
    legacy = json.loads(run('aliases', '--json'))
    assert legacy['schema_version'] == data['schema_version']
    assert legacy['gateway'] == data['gateway']
    assert {r['id']: r for r in legacy['aliases']} == {
        **rows,
        'efficient': dict(id='efficient', label='Efficient', status='mapped',
                          primary={'provider': 'chatgpt', 'model': 'gpt'},
                          fallback=None, transport='openai-responses'),
        'weighted': dict(id='weighted', label='weighted', status='mapped',
                         primary={'provider': 'meridian', 'model': 'opus'},
                         fallback={'provider': 'meridian', 'model': 'sonnet'}, transport='anthropic-messages'),
    }
    saved = path.read_bytes()
    catalog = json.loads(run('aliases', '--catalog'))
    assert catalog['schema_version'] == 1 and catalog['gateway'] == legacy['gateway']
    messages, responses = ['anthropic-messages'], ['openai-responses']
    assert [(r['id'], r['label'], r['capabilities']['transports']) for r in catalog['models']] == [
        ('cloud-only', 'cloud-only', messages),
        ('efficient', 'Efficient', responses),
        ('effort', 'effort', messages),
        ('genius', 'Genius', responses),
        ('mixed', 'mixed', messages),
        ('profile', 'profile', messages),
        ('same-model', 'same-model', messages),
        ('saver', 'saver', messages),
        ('seat', 'seat', responses),
        ('three', 'three', responses),
        ('weighted', 'weighted', messages),
    ]
    for client in ('1', '2'):
        preview = subprocess.run([binary, 'settings'], env=env, input=f'c\n{client}\nn\nq\n',
                                 text=True, capture_output=True, check=True).stdout
        for model in catalog['models']:
            transport = model['capabilities']['transports'][0]
            assert f"rproxy/{model['id']}  {transport}" in preview, preview
        assert 'ultra' not in preview
    assert 'meridian/sonnet, chatgpt/gpt' in run('aliases')
    assert '3 targets' in run('alias', 'set', 'three', '--no-fallback', ok=False)
    assert '3 targets' in run('settings', 'set', 'three', 'meridian/opus', ok=False)
    # The menu keeps a target it cannot spell, here one on Ollama Cloud.
    menu = subprocess.run([binary, 'settings'], env=env, input='e\ncloud-only\n\n\nq\n',
                          text=True, capture_output=True, check=True)
    assert 'Saved cloud-only.' in menu.stdout, (menu.stdout, menu.stderr)
    assert json.loads(path.read_text())['routes']['cloud-only'] == settings['routes']['cloud-only']
    path.write_bytes(saved)
    # A wrong edit names its place in the file.
    settings['routes']['three']['targets'][1]['wieght'] = 2
    path.write_text(json.dumps(settings))
    assert 'routes.three.targets[1]: unknown field `wieght`' in run('aliases', ok=False)
    path.write_bytes(saved)
    def targets(name='genius'):
        return [f"{t['connection']}/{t['model']}" for t in json.loads(path.read_text())['routes'][name]['targets']]
    run('alias', 'set', 'genius', '--fallback', 'chatgpt/gpt', '--no-fallback', ok=False)
    run('alias', 'set', 'genius', ok=False)
    run('alias', 'set', 'new', '--no-fallback', ok=False)
    run('alias', 'set', 'genius', '--no-fallback')
    assert targets() == ['meridian/sonnet']
    run('settings', 'set', 'genius', 'meridian/opus', 'chatgpt/gpt')
    assert targets() == ['meridian/opus', 'chatgpt/gpt']
    run('settings', 'set', 'genius', 'meridian/sonnet')
    assert targets() == ['meridian/sonnet']
    edited = path.read_bytes()
    # An edit never moves a route to another account of the same provider.
    def account(connections, target):
        path.write_text(json.dumps({'version': 1, 'connections': connections,
                                    'routes': {'genius': {'targets': [target]}}}))
        return path.read_text()
    def route():
        file = json.loads(path.read_text())
        return file['connections'], file['routes']['genius']['targets']
    work = {'provider': 'meridian', 'profile': 'work'}
    plain = {'provider': 'meridian'}
    # The displayed text keeps the target as it is.
    kept = on('meridian', weight=3, effort='high')
    account({'meridian': work}, kept)
    assert 'meridian/opus' in run('aliases')
    run('alias', 'set', 'genius', '--primary', 'meridian/opus')
    assert route() == ({'meridian': work}, [kept])
    # Another model stays on the connection, whatever its name is.
    for name in ('meridian', 'office'):
        for command in (('alias', 'set', 'genius', '--primary'), ('settings', 'set', 'genius')):
            account({name: work}, on(name))
            run(*command, 'meridian/sonnet')
            assert route() == ({name: work}, [on(name, 'sonnet')])
    # A connection name selects that connection.
    both = {'meridian': plain, 'work': work, 'cloud': {'provider': 'ollama-cloud'}}
    for old, new in (('meridian', 'work'), ('work', 'meridian'), ('meridian', 'cloud')):
        account(both, on(old))
        run('alias', 'set', 'genius', '--primary', f'{new}/sonnet')
        assert route() == (both, [on(new, 'sonnet')])
    text = account(both, on('work'))
    assert 'connection' in run('alias', 'set', 'genius', '--primary', 'wrok/opus', ok=False)
    # A pinned route has one target.
    pinned = json.loads(text)
    pinned['routes']['genius']['mode'] = 'pinned'
    path.write_text(json.dumps(pinned))
    text = path.read_text()
    assert 'routes.genius.mode: ' in run('alias', 'set', 'genius', '--fallback', 'chatgpt/gpt', ok=False)
    assert path.read_text() == text
    path.write_bytes(edited)
    settings = json.loads(path.read_text())
    del settings['routes']['smart']
    path.write_text(json.dumps(settings))
    before = path.read_bytes()
    preview = run('aliases', 'defaults', '--dry-run').lower()
    assert 'add smart' in preview and 'skip genius' in preview and path.read_bytes() == before
    run('aliases', 'defaults')
    assert targets('smart') == []
    result = run('settings', 'test', 'smart', ok=False)
    assert 'rproxy provider connect' in result
with tempfile.TemporaryDirectory() as home:
    home = Path(home)
    path = home / 'rproxy/settings.json'
    path.parent.mkdir()
    # Keep the 120-character IDs distinct without matching the key-like ID filter.
    aliases = {('a'*116)+f'{i:04d}': {'primary': {'provider': 'meridian', 'model': 'fixture'}}
               for i in range(2300)}
    path.write_text(json.dumps({'aliases': aliases}))
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home), PROXY_ADDR='127.0.0.1:8788')
    legacy = subprocess.check_output([binary, 'aliases', '--json'], env=env)
    catalog = subprocess.check_output([binary, 'aliases', '--catalog'], env=env)
    assert 800_000 < len(legacy) < 1024*1024 < len(legacy) + len(catalog)
    assert set(json.loads(legacy)) == {'schema_version', 'gateway', 'aliases'}
    assert len(json.loads(catalog)['models']) == len(aliases)
print('alias CLI checks passed')

# Exercise the real gateway and a local Meridian fixture. The test checks the
# reported route and the model received upstream, not merely the request status.
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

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

with tempfile.TemporaryDirectory() as home, LoopbackServer(('127.0.0.1', 0), Upstream) as upstream:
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
                assert 'meridian/claude-opus-5 (named)' in result.stdout
                assert Upstream.calls == ['claude-opus-5']
            finally:
                gateway.terminate()
                gateway.wait(timeout=5)
    finally:
        upstream.shutdown()
        thread.join()
print('alias routing fixture passed')
