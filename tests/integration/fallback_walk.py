"""Synthetic loopback test for the shared fallback rules on named routes."""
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

GPT = ('/responses', 'gpt-fixture')
GO = ('/inference/go/openai/v1/responses', 'go-fixture')
A = ('/v1/responses', 'cloud-a')
B = ('/v1/responses', 'cloud-b')
CUSTOM_TOOL = [{'type': 'custom_tool_call', 'call_id': 'c', 'name': 'f', 'input': 'x'},
               {'type': 'custom_tool_call_output', 'call_id': 'c', 'output': 'ok'}]
REASONING = [{'type': 'reasoning', 'summary': [], 'encrypted_content': 'fixture-opaque'},
             {'role': 'user', 'content': [{'type': 'input_text', 'text': 'go on'}]}]


class Fixture(BaseHTTPRequestHandler):
    calls = []
    codes = {}
    held = threading.Event()
    release = None

    def log_message(self, *args):
        pass

    def reply(self, body, status=200, content_type='application/json'):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        reset = '2030-01-01T00:00:00Z'
        if self.path == '/api/balance':
            window = {'remaining_percent': 90, 'resets_at': reset}
            self.reply({'included': {'session': window, 'weekly': window}})
        elif self.path == '/inference/go/v1/usage':
            window = {'percent': 10, 'status': 'ok', 'resetsAt': reset}
            self.reply({'usage': {name: window for name in ('rolling', 'weekly', 'monthly')}})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud-a'}, {'name': 'cloud-b'}]})
        elif self.path == '/inference/go/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'go-fixture', 'type': 'chat', 'capabilities': {'tools': {'supported': True}}, 'modalities': {'input': ['text'], 'output': ['text']}}]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        model = body['model']
        self.calls.append((self.path, model))
        code = self.codes.get(model, 200)
        if code == 'drop':
            self.close_connection = True
            return
        if code == 'hold':
            self.held.set()
            self.release.wait(5)
            code = 503
        try:
            if code != 200:
                self.reply({'error': 'fixture'}, code)
            elif self.path == '/responses':
                self.reply(b'data: {"type":"response.completed"}\n\n', content_type='text/event-stream')
            else:
                self.reply({'id': 'fixture-response', 'status': 'completed', 'output': []})
        except OSError:
            pass  # The router gave up on a held request.


def broker(home):
    """Stands in for Codex so session routing can verify the ChatGPT account."""
    path = home / 'broker'
    path.write_text(f'''#!{sys.executable}
import json, sys, time
for line in sys.stdin:
    request = json.loads(line)
    method = request.get('method')
    if method == 'initialized':
        continue
    result = {{}}
    if method == 'account/rateLimits/read':
        window = lambda minutes: {{'usedPercent': 10, 'windowDurationMins': minutes, 'resetsAt': int(time.time()) + minutes * 60}}
        result = {{'fixtureAccountId': 'fixture', 'rateLimits': {{'primary': window(300), 'secondary': window(10080)}}}}
    print(json.dumps({{'id': request['id'], 'result': result}}), flush=True)
''')
    path.chmod(0o755)
    return path


def run(binary):
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            gpt = {'connection': 'gpt', 'model': 'gpt-fixture'}
            go = {'connection': 'go', 'model': 'go-fixture'}
            a = {'connection': 'cloud', 'model': 'cloud-a'}
            b = {'connection': 'cloud', 'model': 'cloud-b'}
            config.write_text(json.dumps({
                'aliases': {},
                'connections': {
                    'gpt': {'provider': 'chatgpt'},
                    'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
                    'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
                    'unconfirmed': {'provider': 'ollama-cloud'},
                },
                'routes': {
                    'walk': {'preferred': [gpt, go, a]},
                    'hosted': {'preferred': [go, a, b]},
                    'session': {'mode': 'intelligent', 'preferred': [go, a, b]},
                    'pinned': {'mode': 'pinned', 'preferred': [go, a]},
                    'to-gpt': {'preferred': [go, gpt]},
                    'skip': {'preferred': [go, gpt, a]},
                    'session-gpt': {'mode': 'intelligent', 'preferred': [go, gpt]},
                    'consent': {'preferred': [go, {'connection': 'unconfirmed', 'model': 'cloud-b'}, a]},
                },
            }))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            base = f'http://127.0.0.1:{server.server_port}'
            env = {'PATH': os.environ['PATH'], 'HOME': home, 'XDG_CONFIG_HOME': home,
                   'PROXY_ADDR': f'127.0.0.1:{port}', 'RPROXY_QUOTA_TEST_BASE_URL': base,
                   'CHATGPT_API_BASE': base, 'CHATGPT_ACCOUNT_ID': 'fixture',
                   'CHATGPT_ACCESS_TOKEN': 'fixture-chatgpt-secret',
                   'OLLAMA_API_KEY': 'fixture-ollama-secret', 'OPENCODE_API_KEY': 'fixture-go-secret',
                   'RPROXY_CODEX_FIXTURE': str(broker(Path(home)))}
            with subprocess.Popen([binary], env=env) as proc:
                try:
                    check(port, proc, config.with_name('session-routes.json'))
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        server.shutdown()
        server.server_close()


def check(port, proc, bindings):
    def request(method, path, body=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            conn.request(method, path, json.dumps(body) if body is not None else None, headers or {})
            response = conn.getresponse()
            data = response.read()
            return response.status, data, response.getheader('x-rproxy-session-bound')
        finally:
            conn.close()

    def post(route, codes, input='hello', session='fixture-session', state=None, stream=True, client='client'):
        Fixture.codes = codes
        Fixture.calls.clear()
        headers = {'Content-Type': 'application/json', 'x-rproxy-session': session, 'x-rproxy-client': client}
        if state:
            headers['x-rproxy-session-state'] = state
        status, _, bound = request('POST', '/v1/responses', {'model': route, 'input': input, 'store': False, 'stream': stream}, headers)
        return status, list(Fixture.calls), bound

    for alias, count in (('session', 3), ('session-gpt', 2)):
        for _ in range(200):
            try:
                rows = json.loads(request('GET', f'/internal/routes/explain?alias={alias}')[1])['candidates']
                if len(rows) == count and all(row['classification'] == 'healthy' for row in rows):
                    break
            except OSError:
                assert proc.poll() is None, 'router exited at startup'
            time.sleep(.025)
        else:
            raise AssertionError(('fixture catalog and quota did not become ready', alias))

    def expect(want_status, want_calls, *args, **kwargs):
        status, calls, _ = post(*args, **kwargs)
        assert (status, calls) == (want_status, want_calls), (status, calls)

    # Every target once, in order, until one answers.
    expect(200, [GPT, GO, A], 'walk', {'gpt-fixture': 503, 'go-fixture': 429})
    for code in (500, 502, 504, 529, 'drop'):
        expect(200, [GO, A], 'hosted', {'go-fixture': code})
    expect(503, [GPT, GO, A], 'walk', {'gpt-fixture': 429, 'go-fixture': 500, 'cloud-a': 503})
    # Credential and other client errors stay where they are.
    expect(401, [GPT], 'walk', {'gpt-fixture': 401})
    expect(502, [GO], 'hosted', {'go-fixture': 401})
    expect(400, [GO], 'hosted', {'go-fixture': 404})
    # History that cannot move is only checked when a move is considered.
    expect(503, [GPT], 'walk', {'gpt-fixture': 503}, input=REASONING)
    expect(200, [GPT], 'walk', {}, input=REASONING)
    expect(503, [GO], 'pinned', {'go-fixture': 503})
    # A target that rproxy would reject itself is not a fallback target.
    expect(429, [GPT], 'walk', {'gpt-fixture': 429}, input=CUSTOM_TOOL)
    expect(503, [GO], 'to-gpt', {'go-fixture': 503}, stream=False)
    expect(200, [GO, A], 'skip', {'go-fixture': 503}, stream=False)
    # A target without billing consent is never reached by falling back.
    expect(200, [GO, A], 'consent', {'go-fixture': 503})

    def binding(session):
        return next(value for key, value in json.loads(bindings.read_text())['entries']
                    if key['session'] == session)

    # The first request of a session walks and binds the target that served it.
    status, calls, bound = post('session', {'go-fixture': 503, 'cloud-a': 429}, session='walked', state='new')
    assert (status, calls, bound) == (200, [GO, A, B], '1'), (status, calls, bound)
    assert binding('walked')['committed'] and binding('walked')['target']['model'] == 'cloud-b', binding('walked')
    # A bound session does not move.
    expect(503, [B], 'session', {'cloud-b': 503}, session='walked', state='continue')

    # A definitive last rejection releases the reservation; an ambiguous one keeps it.
    for session, last, released in (('rejected', 429, True), ('unknown', 503, False), ('lost', 'drop', False)):
        status, calls, bound = post('session', {'go-fixture': 503, 'cloud-a': 429, 'cloud-b': last}, session=session, state='new')
        assert (status, calls, bound) == (502 if last == 'drop' else last, [GO, A, B], None), (status, calls, bound)
        failed = binding(session)
        assert not failed['committed'] and failed['target']['model'] == 'cloud-b', failed
        assert (failed['reservations'] == []) == released and (failed['lease_until'] == 0) == released, failed
        # No target answered, so the next request chooses and walks again from the start.
        again = {'state': 'continue'}
        if session == 'rejected':
            expect(503, [GO, A, B], 'session', {'go-fixture': 503, 'cloud-a': 503, 'cloud-b': 503}, session=session, **again)
        codes = {'cloud-b': 503} if session == 'lost' else {}
        assert post('session', codes, session=session, **again) == (200, [GO], '1'), Fixture.calls
        assert binding(session)['committed'] and binding(session)['target']['model'] == 'go-fixture', binding(session)
    # The same for a client that sends only a session ID.
    down = {'go-fixture': 503, 'cloud-a': 503, 'cloud-b': 503}
    expect(503, [GO, A, B], 'session', down, session='implicit', client='pi')
    assert post('session', {'cloud-b': 503}, session='implicit', client='pi') == (200, [GO], '1'), Fixture.calls

    # With no compatible target left, the binding stays on the one that answered.
    status, calls, bound = post('session-gpt', {'go-fixture': 503}, session='stays', state='new', stream=False)
    assert (status, calls, bound) == (503, [GO], None), (status, calls, bound)
    stays = binding('stays')
    assert stays['target']['model'] == 'go-fixture' and stays['lease_until'] > 0, stays

    # A client that goes away ends the walk.
    Fixture.codes = {'gpt-fixture': 'hold'}
    Fixture.calls.clear()
    Fixture.held.clear()
    Fixture.release = threading.Event()
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    conn.request('POST', '/v1/responses', json.dumps({'model': 'walk', 'input': 'hello', 'store': False, 'stream': True}),
                 {'Content-Type': 'application/json', 'x-rproxy-session': 'fixture-session'})
    assert Fixture.held.wait(5), Fixture.calls
    conn.close()
    time.sleep(.5)
    Fixture.release.set()
    time.sleep(1)
    assert Fixture.calls == [GPT], Fixture.calls


if __name__ == '__main__':
    run(os.path.abspath(sys.argv[1]))
    print('fallback walk fixtures passed')
