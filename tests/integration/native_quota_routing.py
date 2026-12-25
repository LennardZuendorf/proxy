"""Synthetic native quota routing: python3 tests/integration/native_quota_routing.py target/debug/rproxy."""
import http.client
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
from urllib.parse import urlsplit
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

PROFILE = 'fixture-profile'
GENERATION = 'fixture-generation'
ACCOUNT = 'fixture-account'


def frame(kind, **fields):
    return ('event: ' + kind + '\ndata: ' + json.dumps({'type': kind, **fields}) + '\n\n').encode()


class Meridian(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, body, headers=None, duplicate_receipt=False):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        if duplicate_receipt:
            self.send_header('x-meridian-served-profile', 'fixture-wrong')
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.server.calls.append(('GET', self.path))
        if self.path == '/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'fixture-claude'}]})
        elif self.path == '/v1/usage/quota?profile=' + PROFILE:
            assert self.headers.get('x-api-key') == 'fixture-meridian-key'
            now = int(time.time() * 1000)
            self.reply({'profile': PROFILE, 'credentialGeneration': GENERATION,
                        'buckets': [{'type': kind, 'utilization': self.server.utilization,
                                     'observedAt': now, 'resetsAt': now + duration}
                                    for kind, duration in [('five_hour', 18000000), ('seven_day', 604800000)]]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.calls.append(('POST', self.path, dict(self.headers), body))
        assert self.path in ('/v1/responses', '/v1/messages')
        assert self.headers.get('x-api-key') == 'fixture-meridian-key'
        assert self.headers.get('x-meridian-profile') == PROFILE
        if self.server.status != 200:
            self.send_response(self.server.status)
            self.send_header('x-meridian-served-profile', PROFILE)
            self.send_header('x-meridian-credential-generation', GENERATION)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        self.reply({'id': 'fixture-response', 'status': 'completed', 'output': [],
                    'type': 'message', 'role': 'assistant', 'model': 'fixture-claude',
                    'content': [{'type': 'text', 'text': 'ok'}], 'stop_reason': 'end_turn',
                    'usage': {'input_tokens': 1, 'output_tokens': 1}},
                   {'x-meridian-served-profile': 'fixture-wrong' if self.server.bad_receipt else PROFILE,
                    'x-meridian-credential-generation': GENERATION}, self.server.duplicate_receipt)


class ChatGPT(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.calls.append((self.path, dict(self.headers), body))
        assert urlsplit(self.path).path == '/responses'
        assert self.headers.get('Authorization') == 'Bearer fixture-chatgpt-token'
        assert self.headers.get('chatgpt-account-id') == ACCOUNT
        if self.server.status != 200:
            self.send_error(self.server.status)
            return
        data = frame('response.created', response={'id': 'fixture-chat', 'status': 'in_progress'}) + frame(
            'response.completed', response={'id': 'fixture-chat', 'status': 'completed', 'output': []})
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


@contextmanager
def serve(handler):
    with LoopbackServer(('127.0.0.1', 0), handler) as server:
        server.calls = []
        server.utilization = .1
        server.status = 200
        server.bad_receipt = False
        server.duplicate_receipt = False
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def run(binary):
    with tempfile.TemporaryDirectory() as home, serve(Meridian) as meridian, serve(ChatGPT) as chatgpt:
        home = Path(home)
        settings = home / 'rproxy/settings.json'
        settings.parent.mkdir()
        settings.write_text(json.dumps({'connections': {'claude': {'provider': 'meridian', 'profile': PROFILE},
                                                       'chat': {'provider': 'chatgpt'}},
                                        'routes': {'claude-only': {'mode': 'intelligent', 'preferred': [
                                            {'connection': 'claude', 'model': 'fixture-claude'}]},
                                                   'smart': {'mode': 'intelligent', 'preferred': [
                                            {'connection': 'claude', 'model': 'fixture-claude'},
                                            {'connection': 'chat', 'model': 'fixture-gpt'}]}}}))
        broker = home / 'broker'
        account_file = home / 'broker-account'
        account_file.write_text(ACCOUNT)
        broker.write_text(f'''#!{sys.executable}
import json, sys, time
account_file = {str(account_file)!r}
for line in sys.stdin:
    request = json.loads(line)
    method = request.get('method')
    if method == 'initialized':
        continue
    if method == 'initialize':
        result = {{}}
    elif method == 'account/login/start':
        assert request['params']['accessToken'] == 'fixture-chatgpt-token'
        assert request['params']['chatgptAccountId'] == 'fixture-account'
        result = {{}}
    elif method == 'account/rateLimits/read':
        result = {{'fixtureAccountId': open(account_file).read(), 'rateLimits': {{
            'primary': {{'usedPercent': 10, 'windowDurationMins': 300, 'resetsAt': int(time.time()) + 18000}},
            'secondary': {{'usedPercent': 10, 'windowDurationMins': 10080, 'resetsAt': int(time.time()) + 604800}}}}}}
    else:
        raise ValueError(method)
    print(json.dumps({{'id': request['id'], 'result': result}}), flush=True)
''')
        broker.chmod(0o755)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'XDG_CONFIG_HOME': str(home),
               'PROXY_ADDR': f'127.0.0.1:{port}', 'MERIDIAN_ADDR': f'127.0.0.1:{meridian.server_port}',
               'MERIDIAN_API_KEY': 'fixture-meridian-key', 'RPROXY_MERIDIAN_QUOTA_FIXTURE': '1',
               'CHATGPT_ACCESS_TOKEN': 'fixture-chatgpt-token', 'CHATGPT_ACCOUNT_ID': ACCOUNT,
               'CHATGPT_API_BASE': f'http://127.0.0.1:{chatgpt.server_port}', 'RPROXY_CODEX_FIXTURE': str(broker)}
        process = subprocess.Popen([str(Path(binary).resolve())], env=env)
        try:
            for _ in range(200):
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.2):
                        break
                except OSError:
                    assert process.poll() is None, 'proxy exited during startup'
                    time.sleep(.025)
            else:
                raise AssertionError('proxy did not start')

            def wait_route(expected):
                result = None
                for _ in range(300):
                    try:
                        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=1)
                        conn.request('GET', '/internal/routes/explain?alias=smart')
                        response = conn.getresponse()
                        result = json.loads(response.read())
                        conn.close()
                        known = {row['connection'] for row in result['candidates']
                                 if row['reason'] != 'account_unverified'}
                        if known == {'claude', 'chat'} and (result.get('decision') or {}).get('connection') == expected:
                            return
                    except (OSError, ValueError, AttributeError):
                        pass
                    time.sleep(.025)
                raise AssertionError(('cached route did not become ready', expected, result))

            def restart(expected, legacy_binding=False):
                nonlocal process
                process.terminate()
                process.wait(timeout=8)
                if legacy_binding:
                    store = settings.with_name('session-routes.json')
                    state = json.loads(store.read_text())
                    hooks = [binding for key, binding in state['entries'] if key['session'] == 'incumbent']
                    assert len(hooks) == 1
                    assert hooks[0]['target'].pop('protocol') == '/v1/responses'
                    store.write_text(json.dumps(state))
                process = subprocess.Popen([str(Path(binary).resolve())], env=env)
                wait_route(expected)

            wait_route('claude')

            def post(session, state='new', messages=False):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
                body = {'model': 'smart', 'input': 'hello', 'stream': True, 'store': False}
                if messages:
                    body = {'model': 'claude-only', 'messages': [{'role': 'user', 'content': 'hello'}],
                            'max_tokens': 64, 'stream': False}
                headers = {'Content-Type': 'application/json', 'x-rproxy-client': 'fixture-client',
                           'x-rproxy-session': session, 'x-rproxy-session-state': state,
                           'x-meridian-profile': 'fixture-attacker', 'Connection': 'x-meridian-profile',
                           'anthropic-version': '2023-06-01'}
                try:
                    conn.request('POST', '/v1/messages' if messages else '/v1/responses', json.dumps(body), headers)
                    response = conn.getresponse()
                    assert response.getheader('x-meridian-served-profile') is None
                    assert response.getheader('x-meridian-credential-generation') is None
                    return response.status, response.read()
                finally:
                    conn.close()

            status, data = post('incumbent')
            assert status == 200, (status, data)
            assert len([c for c in meridian.calls if c[0] == 'POST']) == 1 and not chatgpt.calls
            status, data = post('message-session', messages=True)
            assert status == 200, (status, data)
            assert meridian.calls[-1][1] == '/v1/messages'
            meridian.utilization = 1.0
            restart('chat', legacy_binding=True)
            status, data = post('incumbent', 'continue')
            assert status == 200, (status, data)
            assert len([c for c in meridian.calls if c[0] == 'POST']) == 3 and not chatgpt.calls
            status, data = post('fresh')
            assert status == 200, (status, data)
            assert len(chatgpt.calls) == 1 and len([c for c in meridian.calls if c[0] == 'POST']) == 3
            restart('chat')
            status, data = post('incumbent', 'continue')
            assert status == 200, (status, data)
            assert len([c for c in meridian.calls if c[0] == 'POST']) == 4 and len(chatgpt.calls) == 1
            meridian.utilization = .1
            restart('claude')
            status, data = post('fresh', 'continue')
            assert status == 200, (status, data)
            assert len(chatgpt.calls) == 2 and len([c for c in meridian.calls if c[0] == 'POST']) == 4

            # A rejected first request frees the usage it reserved. After an outage the
            # upstream may still be working, so the reservation stays.
            def reservations(session):
                store = json.loads(settings.with_name('session-routes.json').read_text())
                return next(binding['reservations'] for key, binding in store['entries'] if key['session'] == session)

            for code, answer, kept in ((429, 429, False), (404, 400, False), (503, 503, True)):
                meridian.status = code
                assert post(f'claude-{code}', messages=True)[0] == answer, code
                assert bool(reservations(f'claude-{code}')) == kept, code
            meridian.status, chatgpt.status = 429, 429
            assert post('both-429')[0] == 429 and len(chatgpt.calls) == 3
            assert reservations('both-429') == []
            meridian.status = chatgpt.status = 200
            del chatgpt.calls[2:]
            meridian.bad_receipt = True
            status, data = post('bad-receipt')
            assert status >= 400, (status, data)
            assert len(chatgpt.calls) == 2, chatgpt.calls
            meridian.bad_receipt = False
            meridian.duplicate_receipt = True
            status, data = post('duplicate-receipt')
            assert status >= 400, (status, data)
            assert len(chatgpt.calls) == 2, chatgpt.calls
            meridian.duplicate_receipt = False
            meridian.utilization = 1.0
            account_file.write_text('fixture-other-workspace')
            quota_count = len([c for c in meridian.calls if c[0] == 'GET' and 'quota' in c[1]])
            process.terminate()
            process.wait(timeout=8)
            process = subprocess.Popen([str(Path(binary).resolve())], env=env)
            for _ in range(300):
                if len([c for c in meridian.calls if c[0] == 'GET' and 'quota' in c[1]]) > quota_count:
                    break
                time.sleep(.025)
            else:
                raise AssertionError('quota refresh did not run')
            status, data = post('wrong-workspace')
            assert status >= 400, (status, data)
            assert len(chatgpt.calls) == 2, chatgpt.calls
        finally:
            process.terminate()
            process.wait(timeout=8)
    print('native quota routing fixtures passed')


if __name__ == '__main__':
    run(sys.argv[1])
