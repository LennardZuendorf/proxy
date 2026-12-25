"""A 0.3.0 settings file keeps its names, targets, protocols and headers, and is never written."""
import hashlib
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

from hosted_routes import Fixture as Hosted

OPUS = 'claude-opus-5'
SETTINGS = {
    # Aliases must not follow this mode.
    'mode': 'saving',
    'aliases': {
        'ultra': {},
        'genius': {'primary': {'provider': 'meridian', 'model': 'auto'},
                   'fallback': {'provider': 'chatgpt', 'model': 'gpt-fixture'}},
        'pair': {'primary': {'provider': 'meridian', 'model': 'claude-first'},
                 'fallback': {'provider': 'meridian', 'model': 'auto'}},
        'seat': {'primary': {'provider': 'meridian', 'model': 'gpt-seat'}},
        'cloud-model': {'primary': {'provider': 'chatgpt', 'model': 'hidden'}},
    },
    'connections': {
        # Two profiles, and the name a generated connection would take.
        'meridian': {'provider': 'meridian', 'profile': 'work'},
        'home': {'provider': 'meridian', 'profile': 'home'},
        'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
        'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
    },
    'routes': {
        'cloud-model': {'mode': 'default', 'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'}]},
        'mixed': {'mode': 'default', 'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'},
                                                   {'connection': 'go', 'model': 'go-fixture'}]},
        'bound': {'mode': 'intelligent', 'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'}]},
    },
}
# Post-release catalog contract (85ba113). The published v0.3.0 used aliases --json.
CATALOG = json.loads('''{"schema_version":1,"gateway":"http://127.0.0.1:8788","models":[
{"id":"bound","label":"bound","capabilities":{"transports":["anthropic-messages"]}},
{"id":"cloud-model","label":"cloud-model","capabilities":{"transports":["anthropic-messages"]}},
{"id":"genius","label":"Genius","capabilities":{"transports":["openai-responses"]}},
{"id":"mixed","label":"mixed","capabilities":{"transports":["openai-responses"]}},
{"id":"pair","label":"pair","capabilities":{"transports":["anthropic-messages"]}},
{"id":"seat","label":"seat","capabilities":{"transports":["anthropic-messages"]}}]}''')


class Upstream(Hosted):
    codes = {}
    posts = []

    def do_GET(self):
        if self.path == '/v1/models':
            self.reply({'object': 'list', 'data': [{'id': OPUS}]})
        else:
            super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.posts.append((self.path, body['model'], self.headers.get('x-meridian-profile')))
        code = self.codes.get(body['model'], 200)
        data = b'data: {"type":"response.completed"}\n\n' if code == 200 else b'{"error":"fixture"}'
        self.send_response(code)
        self.send_header('Content-Type', 'text/event-stream' if code == 200 else 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def stored_binding(base, key):
    """A session on `bound`, in the form 0.3.0 saved it."""
    account = hashlib.sha256(b'\0'.join([b'rproxy-hosted-credential-v1', b'Ollama', base.encode(), key.encode()]))
    now = int(time.time())
    return {'entries': [[{'namespace': 'fixture-client', 'session': 'saved'}, {
        'target': {'connection': 'cloud', 'account': 'hosted-v1-' + account.hexdigest(), 'model': 'cloud-fixture',
                   'effort': '', 'mode': 'intelligent', 'alias': 'bound', 'protocol': '/v1/responses'},
        'committed': True, 'last_activity': now, 'lease_until': now, 'reservations': []}]]}


def run(binary):
    with tempfile.TemporaryDirectory() as home, LoopbackServer(('127.0.0.1', 0), Upstream) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        path = Path(home) / 'rproxy/settings.json'
        path.parent.mkdir()
        path.write_text(json.dumps(SETTINGS))
        original = path.read_bytes()
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        base = f'http://127.0.0.1:{server.server_port}'
        env = {'PATH': os.environ['PATH'], 'HOME': home, 'XDG_CONFIG_HOME': home}
        path.with_name('session-routes.json').write_text(json.dumps(stored_binding(base, 'fixture-ollama-secret')))

        def cli(*args):
            return subprocess.run([binary, *args], env=env, capture_output=True, text=True, timeout=10)

        catalog = cli('aliases', '--catalog')
        assert json.loads(catalog.stdout) == CATALOG, catalog

        daemon_env = dict(env, PROXY_ADDR=f'127.0.0.1:{port}', MERIDIAN_ADDR=f'127.0.0.1:{server.server_port}',
                          MERIDIAN_API_KEY='fixture-meridian', CHATGPT_ACCESS_TOKEN='fixture-chatgpt',
                          CHATGPT_ACCOUNT_ID='fixture', CHATGPT_API_BASE=base, RPROXY_QUOTA_TEST_BASE_URL=base,
                          OLLAMA_API_KEY='fixture-ollama-secret', OPENCODE_API_KEY='fixture-go-secret')
        log = Path(home) / 'log'
        with log.open('w') as stderr, subprocess.Popen([binary], env=daemon_env, stderr=stderr) as proc:
            try:
                check(port, proc, path)
            finally:
                proc.terminate()
                proc.wait(timeout=8)
                server.shutdown()
        # The checks end with the original file in place.
        assert path.read_bytes() == original
        assert [p.name for p in path.parent.iterdir() if 'settings' in p.name] == ['settings.json']
        text = log.read_text()
        assert 'Migration pending: run rproxy settings migrate.' in text, text
        assert 'fixture-' not in text, text

        for args in (('alias', 'set', 'genius', '--primary', 'meridian/opus'), ('aliases', 'defaults'),
                     ('settings', 'set', 'genius', 'meridian/opus')):
            result = cli(*args)
            assert result.returncode != 0 and 'rproxy settings migrate' in result.stderr, result
            assert path.read_bytes() == original


def check(port, proc, path):
    def request(method, target, body=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            conn.request(method, target, json.dumps(body) if body is not None else None, headers or {})
            response = conn.getresponse()
            data = response.read()
            route = tuple(response.getheader(f'x-rproxy-{name}') for name in ('provider', 'model', 'route'))
            return response.status, route, data
        finally:
            conn.close()

    def post(model, codes=None, messages=False, headers=None, **extra):
        Upstream.codes = codes or {}
        Upstream.posts.clear()
        body = {'model': model, 'stream': True, **extra}
        if messages:
            body.update(messages=[{'role': 'user', 'content': 'hello'}], max_tokens=16)
        else:
            body = {'input': 'hello', 'store': False, **body}
        endpoint = '/v1/messages' if messages else '/v1/responses'
        status, route, _ = request('POST', endpoint, body, {'Content-Type': 'application/json', **(headers or {})})
        return status, route, [(path, name) for path, name, _ in Upstream.posts]

    for _ in range(200):
        try:
            if all(post(name)[0] == 200 for name in ('cloud-model', 'mixed', 'bound')):
                break
        except OSError:
            assert proc.poll() is None, 'router exited at startup'
        time.sleep(.025)
    else:
        raise AssertionError('hosted catalogs did not become ready')

    names = [row['id'] for row in json.loads(request('GET', '/v1/models')[2])['data']]
    assert names == [row['id'] for row in CATALOG['models']], names

    # Targets, protocols and response headers per name.
    opus, gpt = ('/v1/responses', OPUS), ('/responses', 'gpt-fixture')
    first = ('/v1/messages', 'claude-first')
    assert post('genius') == (200, ('meridian', OPUS, 'primary'), [opus])
    # Meridian gets no profile, although two are configured.
    assert Upstream.posts[0][2] is None
    assert post('genius', {OPUS: 429}) == (200, ('chatgpt', 'gpt-fixture', 'fallback'), [opus, gpt])
    assert post('genius', {OPUS: 401}) == (401, ('meridian', OPUS, 'primary'), [opus])
    assert post('genius', messages=True)[0] == 400 and not Upstream.posts
    assert post('pair', messages=True) == (200, ('meridian', 'claude-first', 'primary'), [first])
    assert post('pair', {'claude-first': 529}, messages=True) == (
        200, ('meridian', OPUS, 'fallback'), [first, ('/v1/messages', OPUS)])
    # Legacy aliases cannot bypass spending protection when usage is unavailable.
    assert post('seat', messages=True)[0] == 503 and not Upstream.posts
    assert post('cloud-model', messages=True)[:2] == (200, ('ollama-cloud', 'cloud-fixture', 'named'))
    assert post('mixed')[:2] == (200, ('ollama-cloud', 'cloud-fixture', 'named'))
    assert post('mixed', messages=True)[0] == 400
    assert post('ultra')[0] == 400 and post('smart')[0] == 404

    # Session headers mean nothing on an alias, except that it cannot be continued.
    session = {'x-rproxy-client': 'fixture-client', 'x-rproxy-session': 'saved'}

    def binding(name):
        return json.loads(request('GET', f'/internal/routes/binding?alias={name}&protocol=responses',
                                  headers=session)[2])['state']

    assert post('genius', headers={**session, 'x-rproxy-session-state': 'new'})[0] == 200
    assert post('genius', headers={**session, 'x-rproxy-session-state': 'odd'})[0] == 200
    for name in ('genius', 'smart', 'ultra'):
        assert post(name, headers={**session, 'x-rproxy-session-state': 'continue'})[0] == 409, name
    # A session bound before the upgrade goes on.
    assert (binding('bound'), binding('genius')) == ('bound', 'conflict')
    assert post('bound', headers={**session, 'x-rproxy-session-state': 'continue'})[0] == 200

    # A broken edit is reported without its contents, and undoing it is enough.
    original = path.read_bytes()
    broken = json.loads(original)
    broken['routes']['mixed']['preferred'][0]['connection'] = 'fixture-pasted-secret'
    path.write_text(json.dumps(broken))
    for name in ('mixed', 'genius'):
        status, _, data = request('POST', '/v1/responses', {'model': name, 'input': 'hello'})
        assert status == 500 and json.loads(data)['error']['type'] == 'configuration_error', data
        assert b'fixture-' not in data, data
    assert request('GET', '/v1/models')[0] == 500
    path.write_bytes(original)
    assert post('genius')[0] == 200 and post('mixed')[0] == 200


if __name__ == '__main__':
    run(str(Path(sys.argv[1]).resolve()))
    print('0.3.0 settings compatibility passed')
