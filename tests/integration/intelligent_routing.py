"""Synthetic loopback test for intelligent routing and session binding."""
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


class Fixture(BaseHTTPRequestHandler):
    calls = []
    go_exhausted = True
    cloud_exhausted = False
    go_failure = None

    def log_message(self, *args):
        pass

    def reply(self, body, status=200):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.calls.append(('GET', self.path))
        reset = '2030-01-01T00:00:00Z'
        if self.path == '/api/balance':
            def window(spent_until):
                return {'remaining_percent': 0, 'resets_at': spent_until} if self.cloud_exhausted else {'remaining_percent': 90, 'resets_at': reset}
            self.reply({'included': {'session': window('2028-01-01T00:00:00Z'), 'weekly': window('2029-01-01T00:00:00Z')}})
        elif self.path == '/inference/go/v1/usage':
            self.reply({'usage': {name: {'percent': 100 if name == 'monthly' and self.go_exhausted else 10, 'status': 'rate-limited' if name == 'monthly' and self.go_exhausted else 'ok', 'resetsAt': reset} for name in ('rolling', 'weekly', 'monthly')}})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud-fixture'}, {'name': 'cloud-second'}]})
        elif self.path == '/inference/go/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'go-fixture', 'type': 'chat', 'capabilities': {'tools': {'supported': True}}, 'limit': {'context': 128000, 'output': 8192}, 'modalities': {'input': ['text'], 'output': ['text']}}]})
        else:
            self.send_error(404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.calls.append(('POST', self.path, body, dict(self.headers)))
        if self.path.startswith('/inference/go') and self.go_failure:
            code, status = self.go_failure
            self.reply({'error': {'code': code}}, status)
            return
        if (self.path.startswith('/inference/go') and self.go_exhausted) or (body['model'] == 'cloud-fixture' and self.cloud_exhausted):
            self.reply({'error': 'fixture'}, 429)
            return
        self.reply({'id': 'fixture-response', 'status': 'completed', 'output': [{'type': 'message', 'content': [{'type': 'output_text', 'text': 'ok'}]}]})


@contextlib.contextmanager
def proxy(binary, settings):
    """A router on `settings` against a fresh fixture; yields a request function."""
    Fixture.calls = []
    server = LoopbackServer(('127.0.0.1', 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            config.write_text(json.dumps(settings))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            env = dict(os.environ, XDG_CONFIG_HOME=home, PROXY_ADDR=f'127.0.0.1:{port}', RPROXY_QUOTA_TEST_BASE_URL=f'http://127.0.0.1:{server.server_port}', OLLAMA_API_KEY='fixture-ollama-secret', OPENCODE_API_KEY='fixture-go-secret', OPENROUTER_API_KEY='')

            def request(method, path, body=None, headers=None):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
                conn.request(method, path, json.dumps(body) if body is not None else None, headers or {})
                response = conn.getresponse()
                result = response.status, response.read(), response.getheader('retry-after')
                conn.close()
                return result

            with subprocess.Popen([binary], env=env) as proc:
                try:
                    for _ in range(100):
                        try:
                            request('GET', '/v1/models')
                            break
                        except (ConnectionError, OSError):
                            time.sleep(.025)
                    else:
                        raise AssertionError('proxy did not start')
                    yield request
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        server.shutdown()
        server.server_close()


def explain(request, alias):
    return json.loads(request('GET', '/internal/routes/explain?alias=' + alias)[1])


def ready(request, alias, classes):
    """Wait until the cached catalog and usage give these classifications."""
    for _ in range(200):
        result = explain(request, alias)
        if [row['classification'] for row in result['candidates']] == classes:
            return result
        time.sleep(.025)
    raise AssertionError(('route did not become ready', alias, result))


def send(request, route, session=None, state='new', protocol='responses', extra=None):
    """Returns (status, body, retry-after, the models that were sent a request)."""
    before = len(Fixture.calls)
    # A route in `default` mode remembers who answered a session, so each of these is new.
    headers = {'Content-Type': 'application/json', 'x-rproxy-session': session or f'fixture-unbound-{before}'}
    if session:
        headers['x-rproxy-session-state'] = state
    if protocol == 'messages':
        body = {'model': route, 'messages': [{'role': 'user', 'content': 'hello'}], 'max_tokens': 16}
    else:
        body = {'model': route, 'input': 'hello', 'store': False}
    body.update(extra or {})
    status, data, retry_after = request('POST', '/v1/' + protocol, body, headers)
    return status, json.loads(data), retry_after, [c[2]['model'] for c in Fixture.calls[before:] if c[0] == 'POST']


CONNECTIONS = {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
               'cloud-paid': {'provider': 'ollama-cloud', 'allow_paid': True},
               'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
               'go-paid': {'provider': 'opencode-go', 'allow_paid': True}}
GO = {'connection': 'go', 'model': 'go-fixture'}
GO_PAID = {'connection': 'go-paid', 'model': 'go-fixture'}
CLOUD = {'connection': 'cloud', 'model': 'cloud-fixture'}
SECOND = {'connection': 'cloud', 'model': 'cloud-second'}
SECOND_PAID = {'connection': 'cloud-paid', 'model': 'cloud-second'}


def exhausted_first_target(binary):
    """An unbound request leaves an exhausted first target only with portable history."""
    Fixture.go_exhausted = Fixture.cloud_exhausted = True
    settings = {'aliases': {}, 'connections': CONNECTIONS, 'routes': {
        'ordered': {'allow_paid': True, 'preferred': [CLOUD, SECOND_PAID]},
        'paid': {'allow_paid': True, 'preferred': [GO_PAID, CLOUD]},
        'unpaid': {'preferred': [GO_PAID, CLOUD]},
    }}
    try:
        with proxy(binary, settings) as request:
            # Spending needs consent on the connection and on the route.
            ready(request, 'unpaid', ['excluded', 'exhausted'])
            ready(request, 'paid', ['paid', 'exhausted'])
            result = ready(request, 'ordered', ['exhausted', 'paid'])
            assert result['decision']['model'] == 'cloud-second', result
            status, data, _, sent = send(request, 'ordered', protocol='messages')
            assert (status, sent) == (200, ['cloud-second']), (status, data, sent)
            # `store` marks history that the first provider holds, which may not spend.
            # `live_usage.py` covers first targets that cannot spend, which do get the request.
            status, data, _, sent = send(request, 'ordered', protocol='messages', extra={'store': True})
            assert (status, sent) == (429, []), (status, data, sent)
    finally:
        Fixture.cloud_exhausted = False


def all_exhausted(binary):
    Fixture.go_exhausted = Fixture.cloud_exhausted = True
    settings = {'aliases': {}, 'connections': CONNECTIONS, 'routes': {
        'spent': {'preferred': [GO, CLOUD]},
        'bound': {'mode': 'intelligent', 'preferred': [GO, CLOUD]},
        'mixed': {'preferred': [GO, {'connection': 'cloud', 'model': 'absent'}]},
        'messages': {'preferred': [CLOUD, SECOND]},
        'messages-bound': {'mode': 'intelligent', 'preferred': [CLOUD, SECOND]},
    }}
    try:
        with proxy(binary, settings) as request:
            ready(request, 'spent', ['exhausted', 'exhausted'])
            ready(request, 'mixed', ['exhausted', 'excluded'])
            for route, session, protocol in (('spent', None, 'responses'), ('bound', 'fixture-spent', 'responses'),
                                             ('messages', None, 'messages'), ('messages-bound', 'fixture-messages', 'messages')):
                status, data, retry_after, sent = send(request, route, session, protocol=protocol)
                assert (status, sent) == (429, []), (status, data, sent)
                assert data['type'] == 'error' and data['error']['type'] == 'rate_limit_error', data
                assert '2029-01-01T00:00:00Z' in data['error']['message'], data
                # 1861920000 is 2029-01-01T00:00:00Z: the cloud target's later window, and
                # earlier than the Go target's reset.
                assert abs(int(retry_after) - (1861920000 - time.time())) < 5, retry_after
            status, data, retry_after, sent = send(request, 'mixed')
            assert (status, retry_after, sent) == (503, None, []), (status, data, sent)
    finally:
        Fixture.cloud_exhausted = False


def version_1_targets(binary):
    """Weights, reserves and OpenRouter targets come from the settings file."""
    router = {'connection': 'router', 'model': 'vendor/model'}
    settings = {'version': 1, 'connections': {**CONNECTIONS, 'router': {'provider': 'openrouter', 'allow_paid': True}}, 'routes': {
        'weighted': {'mode': 'spread', 'targets': [{**CLOUD, 'weight': 3}, SECOND]},
        'reserved': {'mode': 'intelligent', 'targets': [{**CLOUD, 'reserve': 99}, SECOND]},
        'router': {'allow_paid': True, 'targets': [router, SECOND]},
    }}
    with proxy(binary, settings) as request:
        result = ready(request, 'reserved', ['tight', 'healthy'])
        assert result['decision']['model'] == 'cloud-second', result
        result = ready(request, 'router', ['excluded', 'healthy'])
        assert result['candidates'][0]['reason'] == 'credential_unavailable', result
        check_sent(send(request, 'router'), 'cloud-second')
        # Last, because its sessions reserve usage.
        ready(request, 'weighted', ['healthy', 'healthy'])
        sent = [send(request, 'weighted', f'weighted-{i}')[3][0] for i in range(8)]
        assert (sent.count('cloud-fixture'), sent.count('cloud-second')) == (6, 2), sent


def spread_turns(binary):
    """Only a new choice takes a turn: not explain, a resumed session or an unbound request."""
    settings = {'version': 1, 'mode': 'spread', 'connections': CONNECTIONS,
                'routes': {'turns': {'targets': [CLOUD, SECOND]}}}
    with proxy(binary, settings) as request:
        result = ready(request, 'turns', ['healthy', 'healthy'])
        assert result['mode'] == 'spread' and result['decision']['model'] == 'cloud-fixture', result
        assert explain(request, 'turns')['decision'] == result['decision']
        expect = lambda model, *args, **kwargs: check_sent(send(request, 'turns', *args, **kwargs), model)
        expect('cloud-fixture', 'one')
        expect('cloud-fixture', 'one', 'continue')
        expect('cloud-fixture')
        assert explain(request, 'turns')['decision']['model'] == 'cloud-second'
        expect('cloud-second', 'two')
        expect('cloud-second', 'two', 'continue')
        expect('cloud-fixture', 'three')


def version_2_presets(binary):
    settings = {'version': 2, 'mode': 'intelligent', 'connections': CONNECTIONS,
                'provider_policies': {'ollama-cloud': {'reserves': {
                    'weekly': {'kind': 'per_day_remaining', 'percent_per_day': 100}}}},
                'routing_profiles': {'mixed': {'preset': 'pace_allowance'}},
                'routes': {
                    'paced': {'routing_profile': 'mixed', 'targets': [CLOUD, GO]},
                    'ordered': {'routing_profile': 'mixed', 'preset': 'exhaust_in_order',
                                'targets': [GO, CLOUD]},
                }}
    old_exhausted = Fixture.go_exhausted
    Fixture.go_exhausted = False
    try:
        with proxy(binary, settings) as request:
            forecast = ready(request, 'paced', ['excluded', 'healthy'])
            assert forecast['decision']['model'] == 'go-fixture', forecast
            context = forecast['policy_context']
            assert context['preset'] == 'pace_allowance', context
            assert context['selection']['reserve_behavior']['source']['path'] == '/routing_profiles/mixed/preset', context
            target = forecast['candidates'][0]
            assert target['reason'] == 'reserve_protected', target
            assert any(row['crossed'] and row['rule']['source']['path']
                       == '/provider_policies/ollama-cloud/reserves/weekly'
                       for row in target['reserve_windows']), target
            check_sent(send(request, 'paced', 'paced-first'), 'go-fixture')
            check_sent(send(request, 'paced'), 'cloud-fixture')
            ordered = ready(request, 'ordered', ['healthy', 'healthy'])
            assert ordered['decision']['model'] == 'go-fixture', ordered
            assert ordered['policy_context']['preset'] == 'exhaust_in_order', ordered

            Fixture.go_failure = ('temporary_throttle', 429)
            status, _, _, sent = send(request, 'ordered', 'temporary')
            assert (status, sent) == (429, ['go-fixture']), (status, sent)
            Fixture.go_failure = ('upstream_error', 503)
            status, _, _, sent = send(request, 'ordered', 'retryable-outage')
            assert (status, sent) == (503, ['go-fixture']), (status, sent)
            Fixture.go_failure = ('go_usage_limit', 429)
            status, _, _, sent = send(request, 'ordered', 'confirmed')
            assert (status, sent) == (200, ['go-fixture', 'cloud-fixture']), (status, sent)
            check_sent(send(request, 'ordered', 'confirmed', state='continue'), 'cloud-fixture')
    finally:
        Fixture.go_failure = None
        Fixture.go_exhausted = old_exhausted


def check_sent(result, model):
    status, data, _, sent = result
    assert (status, sent) == (200, [model]), (status, data, sent)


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
    binary = os.path.abspath(sys.argv[1])
    run(binary)
    exhausted_first_target(binary)
    all_exhausted(binary)
    spread_turns(binary)
    version_1_targets(binary)
    version_2_presets(binary)
    print('smart quota routing fixtures passed')
