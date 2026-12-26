"""Hosted providers through Rig, on loopback: python3 tests/integration/hosted_rig.py target/debug/rproxy."""
import contextlib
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

KEYS = {'OLLAMA_API_KEY': 'fixture-ollama-secret', 'OPENCODE_API_KEY': 'fixture-go-secret',
        'OPENROUTER_API_KEY': 'fixture-router-secret', 'CREDITS_KEY': 'fixture-credits-secret',
        'FLIGHT_KEY': 'fixture-flight-secret', 'BUDGET_KEY': 'fixture-budget-secret',
        'DENIED_KEY': 'fixture-denied-secret', 'BUSY_KEY': 'fixture-busy-secret',
        'CHATGPT_ACCESS_TOKEN': 'fixture-chatgpt-secret', 'MERIDIAN_API_KEY': 'fixture-meridian-secret'}
ROUTER_KEYS = [value for name, value in KEYS.items() if name in
               ('OPENROUTER_API_KEY', 'CREDITS_KEY', 'FLIGHT_KEY', 'BUDGET_KEY', 'DENIED_KEY', 'BUSY_KEY')]
FIRST = b'event: fixture.start\ndata: {"type":"fixture.start","odd":  1.0}\n\n'
LAST = b': comment\n\ndata: {"type":"fixture.end"}\n\ndata: [DONE]\n\n'
BOTH = ['/api/v1/chat/completions', '/api/v1/messages', '/api/v1/responses']
# As large as the real catalog can get.
PADDING = 'x' * (2 * 1024 * 1024)
ROUTER_MODELS = [
    {'id': 'vendor/full', 'endpoints': BOTH, 'description': PADDING,
     'supported_parameters': ['tools', 'reasoning_effort', 'reasoning'],
     'reasoning': {'supported_efforts': ['low', 'high']}, 'pricing': {'prompt': '0.1'},
     'architecture': {'input_modalities': ['text', 'image'], 'output_modalities': ['text']}},
    {'id': 'vendor/text', 'endpoints': BOTH, 'supported_parameters': ['temperature'],
     'architecture': {'input_modalities': ['text'], 'output_modalities': ['text']}},
    {'id': 'vendor/messages', 'endpoints': ['/api/v1/messages']},
    {'id': 'vendor/silent'}, {'id': 'vendor/twice'}, {'id': 'vendor/twice'}, {'id': 7}, 'bad row',
]
IMAGE = [{'role': 'user', 'content': [{'type': 'input_image', 'image_url': 'data:image/png;base64,AA=='}]}]
OPAQUE = [{'type': 'reasoning', 'id': 'rs_1', 'summary': [], 'encrypted_content': 'fixture-opaque'},
          {'role': 'user', 'content': [{'type': 'input_text', 'text': 'go on'}]}]


class Fixture(BaseHTTPRequestHandler):
    calls = []
    release = threading.Event()
    # What the `failing` route answers.
    failure = (500, {})

    def log_message(self, *args):
        pass

    def reply(self, body, status=200, headers=None):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def key(self):
        return (self.headers.get('Authorization') or '').removeprefix('Bearer ')

    def do_GET(self):
        self.calls.append(('GET', self.path, self.key(), None, None))
        reset = '2030-01-01T00:00:00Z'
        if self.path == '/api/balance':
            window = {'remaining_percent': 90, 'resets_at': reset}
            self.reply({'included': {'session': window, 'weekly': window}})
        elif self.path == '/inference/go/v1/usage':
            window = {'percent': 10, 'status': 'ok', 'resetsAt': reset}
            self.reply({'usage': {name: window for name in ('rolling', 'weekly', 'monthly')}})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud'}]})
        elif self.path == '/inference/go/v1/models':
            self.reply({'data': [{'id': 'go', 'type': 'chat', 'capabilities': {'tools': {'supported': True}},
                                  'modalities': {'input': ['text'], 'output': ['text']}}]})
        elif self.path == '/v1/models' and self.key() in ROUTER_KEYS:
            self.reply({'data': ROUTER_MODELS})
        elif self.path == '/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'claude'}]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        key = self.key()
        self.calls.append(('POST', self.path, key, {k.lower(): v for k, v in self.headers.items()}, body))

        def spent(source, **headers):
            self.reply({'error': {'code': 402, 'message': 'spent by ' + key,
                                  'metadata': {'limit_source': source}}}, 402, headers)
        if key == KEYS['CREDITS_KEY']:
            spent('openrouter_credits' if body['model'] == 'vendor/full' else 'fixture-new-source')
        elif key == KEYS['FLIGHT_KEY']:
            spent('openrouter_in_flight_budget', **({'Retry-After': '2'} if body['model'] == 'vendor/full' else {}))
        elif key == KEYS['DENIED_KEY']:
            self.reply({'error': 'bad key ' + key}, 401)
        elif key == KEYS['BUSY_KEY'] and body['model'] == 'vendor/silent':
            status, headers = self.failure
            self.reply({'error': {'message': 'fixture-upstream-text'}}, status, headers)
        elif key == KEYS['BUSY_KEY']:
            self.reply({'error': 'busy'}, 429)
        elif body.get('stream') is True:
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(FIRST + LAST)))
            self.end_headers()
            self.wfile.write(FIRST)
            self.wfile.flush()
            if self.release.wait(5):
                self.wfile.write(LAST)
        else:
            self.reply({'id': 'fixture', 'status': 'completed', 'output': [], 'type': 'message', 'content': []})


def router(**fields):
    return {'provider': 'openrouter', 'allow_paid': True, **fields}


def on(connection, model, **fields):
    return {'connection': connection, 'model': model, **fields}


CLOUD, GO = on('cloud', 'cloud'), on('go', 'go')
FULL, TEXT = on('router', 'vendor/full'), on('router', 'vendor/text')
SETTINGS = {'version': 1, 'connections': {
    'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
    'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
    'router': router(),
    'no-consent': {'provider': 'openrouter', 'included_only_confirmed': True, 'key_env': 'BUDGET_KEY'},
    'budget': router(key_env='BUDGET_KEY', monthly_budget_usd=20),
    'credits': router(key_env='CREDITS_KEY'), 'flight': router(key_env='FLIGHT_KEY'),
    'denied': router(key_env='DENIED_KEY'), 'busy': router(key_env='BUSY_KEY'),
    'gpt': {'provider': 'chatgpt'}, 'claude': {'provider': 'meridian'},
}, 'routes': {name: {'allow_paid': True, 'targets': targets} for name, targets in {
    'cloud': [CLOUD], 'go': [GO], 'router': [FULL], 'text': [TEXT], 'silent': [on('router', 'vendor/silent')],
    'router-effort': [{**FULL, 'effort': 'high'}], 'gpt-effort': [on('gpt', 'gpt', effort='high')],
    'claude-effort': [on('claude', 'claude', effort='high')],
    'effort-unlisted': [{**FULL, 'effort': 'max'}],
    'messages': [on('router', 'vendor/messages')], 'twice': [on('router', 'vendor/twice')],
    'absent': [on('router', 'vendor/absent')], 'budget': [on('budget', 'vendor/full'), CLOUD],
    'connection-refuses': [on('no-consent', 'vendor/full'), CLOUD],
    'image': [CLOUD, TEXT, on('gpt', 'gpt'), FULL], 'image-nowhere': [CLOUD, TEXT], 'gpt': [on('gpt', 'gpt')],
    'image-pending': [CLOUD, on('router', 'vendor/absent')],
    'credits': [on('credits', 'vendor/full'), CLOUD], 'new-source': [on('credits', 'vendor/text')],
    'credits-image': [CLOUD, on('credits', 'vendor/full')],
    'flight': [on('flight', 'vendor/full'), CLOUD], 'flight-now': [on('flight', 'vendor/silent'), CLOUD],
    'failing': [on('busy', 'vendor/silent')],
    'denied': [on('denied', 'vendor/full'), CLOUD], 'busy': [on('busy', 'vendor/full'), CLOUD],
}.items()}}
SETTINGS['routes']['route-refuses'] = {'targets': [FULL, CLOUD]}
SETTINGS['routes']['bound'] = {'allow_paid': True, 'mode': 'intelligent', 'targets': [CLOUD, FULL]}


@contextlib.contextmanager
def proxy(binary, output):
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home, open(Path(home) / 'log', 'w+b') as log:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            config.write_text(json.dumps(SETTINGS))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            base = f'http://127.0.0.1:{server.server_port}'
            env = {'PATH': os.environ['PATH'], 'HOME': home, 'XDG_CONFIG_HOME': home, 'RUST_LOG': 'trace',
                   'PROXY_ADDR': f'127.0.0.1:{port}', 'RPROXY_QUOTA_TEST_BASE_URL': base,
                   'MERIDIAN_ADDR': f'127.0.0.1:{server.server_port}', 'CHATGPT_API_BASE': base,
                   'CHATGPT_ACCOUNT_ID': 'fixture', **KEYS}

            def request(method, path, body=None, headers=None, first=None):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
                try:
                    conn.request(method, path, json.dumps(body) if body is not None else None,
                                 {'Content-Type': 'application/json', **(headers or {})})
                    response = conn.getresponse()
                    data = response.read(len(first)) if first else b''
                    if first:
                        # The first event arrives while the provider still holds the rest.
                        assert data == first, data
                        Fixture.release.set()
                    data += response.read()
                    output.append(repr(response.getheaders()).encode() + data)
                    return response.status, data, response
                finally:
                    conn.close()

            with subprocess.Popen([binary], env=env, stdout=log, stderr=log) as proc:
                try:
                    for _ in range(200):
                        try:
                            request('GET', '/v1/models')
                            break
                        except OSError:
                            assert proc.poll() is None, 'router exited at startup'
                            time.sleep(.025)
                    else:
                        raise AssertionError('router did not start')
                    yield request
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
            log.seek(0)
            output.append(log.read())
            output.append(config.with_name('session-routes.json').read_bytes())
    finally:
        server.shutdown()
        server.server_close()


def explain(request, route, protocol='responses'):
    return json.loads(request('GET', f'/internal/routes/explain?alias={route}&protocol={protocol}')[1])['candidates']


def send(request, route, body=None, protocol='responses', headers=None, first=None):
    """The status, the answer and the inference calls it caused."""
    if protocol == 'messages':
        body = {'messages': [{'role': 'user', 'content': 'hello'}], 'max_tokens': 16, **(body or {})}
    else:
        body = {'input': 'hello', **(body or {})}
    before = len(Fixture.calls)
    status, data, response = request('POST', '/v1/' + protocol, {'model': route, **body},
                                     {'x-opencode-session': 'fixture-session', **(headers or {})}, first)
    return status, data, response, [call for call in Fixture.calls[before:] if call[0] == 'POST']


def expect(request, want, route, *args, **kwargs):
    """`want` is the status and the models that were sent a request."""
    status, data, _, calls = send(request, route, *args, **kwargs)
    assert (status, [call[4]['model'] for call in calls]) == want, (route, status, data, calls)
    return data


def ready(request):
    for _ in range(400):
        pending = [(name, row) for name in SETTINGS['routes'] for row in explain(request, name)
                   if row['reason'].startswith('catalog')
                   # Without consent to pay, these get nothing before their usage is read.
                   or row['connection'] in ('cloud', 'go') and row['reason'] != 'preferred']
        if not pending:
            return
        time.sleep(.025)
    raise AssertionError(('catalogs or usage did not load', pending))


def streams(request):
    tool = {'type': 'function', 'name': 'read', 'parameters': {'type': 'object'}}
    responses = {'stream': True, 'store': False, 'tools': [tool], 'reasoning': {'summary': 'auto'}, 'unknown': [1.0, None],
                 'input': [{'role': 'user', 'content': [{'type': 'input_text', 'text': 'hi'}]},
                           {'type': 'function_call', 'call_id': 'call:1/odd', 'name': 'read', 'arguments': '{ }'},
                           {'type': 'function_call_output', 'call_id': 'call:1/odd', 'output': 'ok'}]}
    marker = {'cache_control': {'type': 'ephemeral'}}
    messages = {'stream': True, 'max_tokens': 16, 'unknown': [1.0, None], 'thinking': {'type': 'adaptive'},
                'tools': [{'name': 'read', 'input_schema': {'type': 'object'}, **marker}],
                'messages': [{'role': 'user', 'content': [{'type': 'text', 'text': 'hi', **marker}]}]}
    for route, model, provider, key, prefixes in (
            ('cloud', 'cloud', 'ollama-cloud', 'OLLAMA_API_KEY', ('', '')),
            ('go', 'go', 'opencode-go', 'OPENCODE_API_KEY', ('/inference/go/openai', '/inference/go/anthropic')),
            ('router', 'vendor/full', 'openrouter', 'OPENROUTER_API_KEY', ('', ''))):
        for protocol, body, prefix in zip(('responses', 'messages'), (responses, messages), prefixes):
            if provider == 'openrouter' and protocol == 'responses':
                body = {**body, 'input': OPAQUE + IMAGE + body['input'],
                        'tools': [tool, {'type': 'custom', 'name': 'patch'}]}
            Fixture.release.clear()
            client = {'Authorization': 'Bearer client-secret', 'x-api-key': 'client-secret', 'Cookie': 'client-secret'}
            status, data, response, calls = send(request, route, body, protocol, client, FIRST)
            assert (status, data) == (200, FIRST + LAST), (status, data)
            assert response.getheader('x-rproxy-provider') == provider
            assert response.getheader('content-type') == 'text/event-stream'
            [(_, path, _, headers, sent)] = calls
            assert path == f'{prefix}/v1/{protocol}', path
            assert sent == {'model': model, **body}, sent
            assert headers['authorization'] == 'Bearer ' + KEYS[key], headers
            assert 'client-secret' not in str(headers) and 'x-api-key' not in headers, headers
            assert headers.get('anthropic-version') == ('2023-06-01' if protocol == 'messages' else None), headers
            assert headers.get('x-opencode-session') == ('fixture-session' if route == 'go' else None), headers
            if route != 'go':
                assert set(headers) <= {'authorization', 'content-type', 'content-length', 'accept', 'host',
                                        'anthropic-version'}, headers


def anthropic_headers(request):
    """OpenRouter gets the client's own version and beta features, the others the plain ones."""
    beta = 'fixture-one-2026-01-01, fixture-two-2026-01-01'
    client = {'anthropic-version': '2024-01-01', 'anthropic-beta': beta, 'x-api-key': 'client-secret'}
    for route, headers, version, betas in (
            ('router', client, '2024-01-01', beta), ('router', {'anthropic-beta': beta}, '2023-06-01', beta),
            ('router', {}, '2023-06-01', None),
            ('cloud', client, '2023-06-01', None), ('go', client, '2023-06-01', None)):
        *_, [(_, _, _, sent, _)] = send(request, route, protocol='messages', headers=headers)
        assert (sent.get('anthropic-version'), sent.get('anthropic-beta')) == (version, betas), (route, sent)
        assert 'client-secret' not in str(sent), sent
    # They mean nothing to the Responses API.
    *_, [(_, _, _, sent, _)] = send(request, 'router', headers=client)
    assert not any(name.startswith('anthropic') for name in sent), sent


def retry_after(request):
    """The client learns when to retry, and nothing else of what the provider said."""
    for status in (429, 500, 503, 529):
        for value, seen in (('7', '7'), (None, None), ('soon', None), ('0', None), ('-5', None),
                            ('Wed, 21 Oct 2015 07:28:00 GMT', None)):
            Fixture.failure = status, {'Retry-After': value} if value else {}
            answer, data, response, calls = send(request, 'failing')
            assert (answer, response.getheader('retry-after'), len(calls)) == (status, seen, 1), (status, value, answer, data)
            assert b'fixture-upstream-text' not in data, data


def consent(request):
    """OpenRouter spends money, so both flags are needed, also with a fixture."""
    for route in ('route-refuses', 'connection-refuses'):
        assert explain(request, route)[0]['reason'] == 'billing_ineligible', route
        expect(request, (200, ['cloud']), route)
        assert 'content_unsupported' not in str(explain(request, route))
        expect(request, (503, []), route, {'input': IMAGE})
    # A budget cannot be checked until something reads the spending.
    assert explain(request, 'budget')[0]['reason'] == 'budget_unverified'
    expect(request, (200, ['cloud']), 'budget')
    assert not [c for c in Fixture.calls if c[0] == 'POST' and c[2] == KEYS['BUDGET_KEY']]


def catalog(request):
    reason = lambda route, protocol='responses': explain(request, route, protocol)[0]['reason']
    assert (reason('messages'), reason('messages', 'messages')) == ('protocol_unsupported', 'unknown_quota')
    assert (reason('silent'), reason('silent', 'messages')) == ('unknown_quota', 'unknown_quota')
    assert (reason('twice'), reason('absent')) == ('model_not_found', 'model_not_found')
    assert reason('effort-unlisted') == 'effort_unverified'
    expect(request, (503, []), 'messages')
    expect(request, (200, ['vendor/messages']), 'messages', protocol='messages')
    expect(request, (200, ['vendor/silent']), 'silent', {'input': IMAGE + OPAQUE})


def content(request):
    # Neither the cloud, a text model nor ChatGPT without a stream can carry this.
    expect(request, (200, ['vendor/full']), 'image', {'input': IMAGE})
    expect(request, (200, ['vendor/full']), 'image', {'input': OPAQUE})
    expect(request, (200, ['cloud']), 'image')
    data = json.loads(expect(request, (400, []), 'image-nowhere', {'input': IMAGE}))
    assert data['error']['type'] == 'invalid_request_error' and 'images' in data['error']['message'], data
    # Another reason beside the content is not the client's to fix.
    expect(request, (503, []), 'image-pending', {'input': IMAGE})
    data = expect(request, (400, []), 'gpt', {'stream': False})
    assert b'requires stream: true' in data, data
    for stored in ({'store': True}, {'previous_response_id': 'fixture'}):
        assert b'stores no responses' in expect(request, (400, []), 'router', stored)


def bound(request):
    """A session stays on the target it is bound to, which answers for itself."""
    explicit = lambda state: {'x-rproxy-session': 'fixture-bound', 'x-rproxy-session-state': state}
    claude = {'x-claude-code-session-id': 'fixture-claude'}
    for first, later in ((explicit('new'), explicit('continue')), (claude, claude)):
        expect(request, (200, ['cloud']), 'bound', headers=first)
        data = expect(request, (400, []), 'bound', {'input': IMAGE}, headers=later)
        assert b'takes only text' in data, data
        expect(request, (200, ['cloud']), 'bound', headers=later)
    # On a default route the session is only remembered, so it may move.
    remembered = {'x-claude-code-session-id': 'fixture-remembered'}
    expect(request, (200, ['cloud']), 'image', headers=remembered)
    expect(request, (200, ['vendor/full']), 'image', {'input': IMAGE}, headers=remembered)
    # A new session that starts with an image binds where it can be carried.
    fresh = {'x-claude-code-session-id': 'fixture-image'}
    expect(request, (200, ['vendor/full']), 'bound', {'input': IMAGE}, headers=fresh)
    expect(request, (200, ['vendor/full']), 'bound', headers=fresh)


def effort(request):
    for route in ('router-effort', 'claude-effort', 'gpt-effort'):
        Fixture.release.set()
        body = {'stream': route == 'gpt-effort', 'reasoning': {'effort': 'low', 'summary': 'auto'}}
        *_, calls = send(request, route, body)
        assert calls[0][4]['reasoning'] == {'effort': 'high', 'summary': 'auto'}, calls
        if route != 'gpt-effort':
            *_, calls = send(request, route, {'output_config': {'format': {'type': 'fixture'}}}, 'messages')
            assert calls[0][4]['output_config'] == {'effort': 'high', 'format': {'type': 'fixture'}}, calls
            assert 'reasoning' not in calls[0][4], calls


def errors(request):
    # A rate limit and a requests-in-flight limit without a time move on, but block nothing.
    for route, model in (('busy', 'vendor/full'), ('flight-now', 'vendor/silent')):
        for _ in range(2):
            expect(request, (200, [model, 'cloud']), route)
    # With a time, the connection is out until then.
    expect(request, (200, ['vendor/full', 'cloud']), 'flight')
    assert explain(request, 'flight')[0]['reason'] == 'exhausted'
    expect(request, (200, ['cloud']), 'flight')
    time.sleep(2.1)
    assert explain(request, 'flight')[0]['reason'] == 'unknown_quota'
    # A credential error stays where it is.
    assert KEYS['DENIED_KEY'].encode() not in expect(request, (502, ['vendor/full']), 'denied')
    # Spent credits, or a limit rproxy does not know, block the connection.
    expect(request, (429, ['vendor/text']), 'new-source')
    assert explain(request, 'credits')[0]['reason'] == 'exhausted'
    expect(request, (200, ['cloud']), 'credits')
    # Only the exhausted target can carry this, so the limit is the answer.
    status, data, response, calls = send(request, 'credits-image', {'input': IMAGE})
    assert (status, calls) == (429, []) and 0 < int(response.getheader('retry-after')) <= 60, (status, data)


def run(binary):
    output = []
    with proxy(binary, output) as request:
        ready(request)
        for check in (streams, anthropic_headers, retry_after, consent, catalog, content, bound, effort, errors):
            check(request)
    text = b''.join(output)
    for key in KEYS.values():
        assert key.encode() not in text, 'a credential appeared in the output'
    for private in (b'fixture-opaque', b'fixture-session'):
        assert private not in text, private


if __name__ == '__main__':
    run(os.path.abspath(sys.argv[1]))
    print('hosted Rig fixtures passed')
