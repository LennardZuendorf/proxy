"""Loopback acceptance for the rproxy session binding marker and fallback."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path

from hosted_routes import Fixture
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


BOUND = 'x-rproxy-session-bound'
GO = '/inference/go/openai/v1/responses'
GO_MESSAGES = '/inference/go/anthropic/v1/messages'
CLOUD = '/v1/responses'


class BindingFixture(Fixture):
    def do_GET(self):
        if self.path == '/v1/models':
            self.reply({'object': 'list', 'data': [{'id': name} for name in (
                'legacy-fixture', 'claude-fixture', 'claude-opus-4-8')]})
        elif self.path in ('/api/tags', '/inference/go/v1/models') and getattr(self.server, 'catalog_down', False):
            self.send_error(500)
        else:
            super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.record(body)
        self.server.posts.append((self.path, body['model']))
        prompt = body['messages'][0]['content'] if 'messages' in body else body.get('input')
        if prompt == 'meet':
            # Answers only when two requests are here at the same time.
            try:
                self.server.meeting.wait(4)
            except threading.BrokenBarrierError:
                self.send_error(500)
                return
        if self.path == GO and prompt == 'ambiguous failure':
            self.close_connection = True
            return
        if prompt == 'throttled' or (
                self.path in (GO, GO_MESSAGES) and prompt in ('fallback', 'rejected fallback', 'ambiguous fallback')):
            self.send_error(429)
            return
        if prompt == 'rejected start' or (self.path == CLOUD and prompt == 'rejected fallback'):
            self.send_error(400)
            return
        if prompt == 'unavailable start':
            self.send_error(503)
            return
        if self.path == CLOUD and prompt == 'ambiguous fallback':
            self.send_error(502)
            return
        if self.path == GO and body.get('input') == 'broken stream':
            frame = b'event: response.created\ndata: {"type":"response.created"}\n\n'
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(frame) + 10))
            self.end_headers()
            self.wfile.write(frame)
            self.close_connection = True
            return
        data = b'{"id":"fixture-response","status":"completed","output":[]}'
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.send_header(BOUND, '1')
        self.end_headers()
        self.wfile.write(data)


def run(binary):
    with tempfile.TemporaryDirectory() as home, LoopbackServer(('127.0.0.1', 0), BindingFixture) as server:
        server.posts = []
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        config = Path(home) / 'rproxy/settings.json'
        config.parent.mkdir()
        preferred = [{'connection': 'go', 'model': 'go-fixture'}, {'connection': 'cloud', 'model': 'cloud-fixture'}]
        config.write_text(json.dumps({
            'aliases': {'legacy': {'primary': {'provider': 'meridian', 'model': 'legacy-fixture'}}},
            'connections': {
                'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
                'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
            },
            'routes': {
                # Many sessions must not use up the fixture's allowance.
                'smart': {'mode': 'intelligent', 'preferred': preferred,
                          'policy': {'five_hour': .01, 'weekly': .01, 'monthly': .01}},
                'default': {'preferred': preferred},
                'messages': {'mode': 'intelligent', 'preferred': preferred[:1]},
            },
        }))
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env = {
            'PATH': os.environ['PATH'],
            'HOME': home,
            'XDG_CONFIG_HOME': home,
            'PROXY_ADDR': f'127.0.0.1:{port}',
            'MERIDIAN_ADDR': f'127.0.0.1:{server.server_port}',
            'RPROXY_QUOTA_TEST_BASE_URL': f'http://127.0.0.1:{server.server_port}',
            'OLLAMA_API_KEY': 'fixture-ollama-secret',
            'OPENCODE_API_KEY': 'fixture-go-secret',
        }

        def request(path, body=None, headers=None, broken=False):
            conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
            try:
                conn.request('GET' if body is None else 'POST', path, body, headers or {})
                response = conn.getresponse()
                marker = response.getheader(BOUND)
                if broken:
                    data = response.readline()
                    assert data == b'event: response.created\n', data
                    try:
                        response.read()
                    except http.client.IncompleteRead:
                        pass
                    else:
                        raise AssertionError('Expected an incomplete stream')
                else:
                    data = response.read()
                return response.status, marker, data
            finally:
                conn.close()

        def dispatch(alias, session='session', state=None, prompt='hello', messages=False):
            headers = {'Content-Type': 'application/json', 'x-rproxy-client': 'fixture-client'}
            if session is not None:
                headers['x-rproxy-session'] = session
            if state is not None:
                headers['x-rproxy-session-state'] = state
            if messages:
                body = {'model': alias, 'messages': [{'role': 'user', 'content': prompt}], 'max_tokens': 16}
            else:
                body = {'model': alias, 'input': prompt, 'store': False, 'stream': prompt == 'broken stream'}
            return request('/v1/messages' if messages else '/v1/responses', json.dumps(body), headers,
                           broken=prompt == 'broken stream')[:2]

        def lookup(alias, session, protocol='responses', client='fixture-client'):
            before = len(BindingFixture.calls)
            status, _, data = request(f'/internal/routes/binding?alias={alias}&protocol={protocol}', headers={
                'x-rproxy-client': client, 'x-rproxy-session': session,
            })
            assert status == 200 and len(BindingFixture.calls) == before, data
            return json.loads(data)['state']

        bindings = config.with_name('session-routes.json')

        def binding_for(session):
            return next(binding for key, binding in json.loads(bindings.read_text())['entries']
                        if key == {'namespace': 'fixture-client', 'session': session})

        def ready(proc):
            for _ in range(160):
                try:
                    result = json.loads(request('/internal/routes/explain?alias=smart&mode=intelligent')[2])
                    rows = result['candidates']
                    if len(rows) == 2 and all(row['classification'] == 'healthy' for row in rows):
                        return
                except OSError:
                    assert proc.poll() is None, 'router exited at startup'
                time.sleep(.025)
            raise AssertionError('fixture catalog and quota did not become ready')

        try:
            with subprocess.Popen([binary], env=env) as proc:
                try:
                    ready(proc)

                    assert lookup('default', 'session') == 'unmanaged'
                    assert lookup('smart', 'session') == 'unbound'
                    assert request('/internal/routes/binding?alias=smart&protocol=responses')[0] == 400
                    assert dispatch('default') == (200, None)
                    assert dispatch('default', state='new') == (200, None)
                    assert dispatch('legacy') == (200, None)
                    assert lookup('legacy', 'session') == lookup('default', 'session') == 'unmanaged'
                    assert lookup('smart', 'session') == 'unbound'
                    before = list(server.posts)
                    result = dispatch('default', state='continue')
                    assert result == (409, None), result
                    assert dispatch('default', state='unknown') == (400, None)
                    assert dispatch('default', session=None, state='new') == (400, None)
                    for invalid in (
                        {'previous_response_id': 'provider-private'},
                        {'input': [{'type': 'function_call_output', 'call_id': 'missing', 'output': 'ok'}]},
                    ):
                        body = {'model': 'smart', 'input': 'hello', 'store': False, **invalid}
                        status, marker, _ = request('/v1/responses', json.dumps(body), {
                            'Content-Type': 'application/json',
                            'x-rproxy-session': 'never-sent',
                            'x-rproxy-session-state': 'new',
                        })
                        assert (status, marker) == (400, None)
                    assert server.posts == before

                    before = len(server.posts)
                    assert dispatch('smart', 'rejected', 'new', 'rejected start') == (400, None)
                    assert server.posts[before:] == [(GO, 'go-fixture')]
                    assert lookup('smart', 'rejected') == 'pending'
                    assert binding_for('rejected')['reservations'] == []
                    assert binding_for('rejected')['lease_until'] == 0
                    before = len(server.posts)
                    assert dispatch('smart', 'rejected', 'continue', 'rejected start') == (400, None)
                    assert server.posts[before:] == [(GO, 'go-fixture')]
                    assert binding_for('rejected')['lease_until'] == 0
                    assert dispatch('smart', 'rejected', 'continue') == (200, '1')
                    assert server.posts[-1] == (GO, 'go-fixture')
                    assert dispatch('smart', 'rejected', 'continue', 'rejected start') == (400, None)
                    assert lookup('smart', 'rejected') == 'bound'
                    assert dispatch('smart', 'rejected', 'continue') == (200, '1')

                    primary_attempt = [(GO, 'go-fixture')]
                    fallback_attempts = primary_attempt + [(CLOUD, 'cloud-fixture')]
                    for prompt, status in (('rejected fallback', 400), ('throttled', 429)):
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'new', prompt) == (status, None)
                        assert server.posts[before:] == fallback_attempts
                        assert lookup('smart', prompt) == 'pending'
                        assert binding_for(prompt)['reservations'] == []
                        assert binding_for(prompt)['lease_until'] == 0
                        # No target answered, so the session chooses again from the start.
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'continue') == (200, '1')
                        assert server.posts[before:] == primary_attempt

                    # Connection failures and 503 walk too; when every target
                    # fails, the last status returns. These failures are
                    # ambiguous, so the reservation stays pending.
                    before = len(server.posts)
                    assert dispatch('smart', 'dropped', 'new', 'ambiguous failure') == (200, '1')
                    assert server.posts[before:] == fallback_attempts
                    assert lookup('smart', 'dropped') == 'bound'
                    for prompt, status in (('unavailable start', 503), ('ambiguous fallback', 502)):
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'new', prompt) == (status, None)
                        assert server.posts[before:] == fallback_attempts
                        assert lookup('smart', prompt) == 'pending'
                        assert binding_for(prompt)['lease_until'] > 0
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'continue') == (200, '1')
                        assert server.posts[before:] == primary_attempt
                        assert lookup('smart', prompt) == 'bound'

                    before_stream = len(server.posts)
                    assert dispatch('smart', 'stream', 'new', 'broken stream') == (200, '1')
                    assert server.posts[before_stream:] == [(GO, 'go-fixture')]
                    assert lookup('smart', 'stream') == 'bound'
                    assert lookup('smart', 'stream', client='other') == 'unbound'
                    assert lookup('smart', 'stream', protocol='messages') == 'conflict'
                    assert lookup('legacy', 'stream') == 'conflict'
                    assert dispatch('legacy', 'stream', 'continue') == (409, None)
                    assert dispatch('smart', 'stream', 'continue') == (200, '1')
                    assert server.posts[-1] == (GO, 'go-fixture')
                    before_throttle = len(server.posts)
                    assert dispatch('smart', 'stream', 'continue', 'fallback') == (429, None)
                    assert server.posts[before_throttle:] == [(GO, 'go-fixture')]

                    assert dispatch('messages', 'messages', 'new', messages=True) == (200, '1')
                    assert dispatch('messages', 'messages', 'continue', messages=False) == (409, None)
                    assert server.posts[-1] == ('/inference/go/anthropic/v1/messages', 'go-fixture')

                    # A second start for the same key can reuse the resulting
                    # binding but must not repeat the rejected first target.
                    before = len(server.posts)
                    with ThreadPoolExecutor(max_workers=2) as pool:
                        futures = [pool.submit(dispatch, 'smart', 'switch', 'new', 'fallback') for _ in range(2)]
                        assert [future.result() for future in futures] == [(200, '1'), (200, '1')]
                    assert server.posts[before:] == [(GO, 'go-fixture'), (CLOUD, 'cloud-fixture'), (CLOUD, 'cloud-fixture')]
                    latest = json.loads(config.read_text())
                    latest['routes']['smart']['mode'] = 'default'
                    config.write_text(json.dumps(latest))
                    assert dispatch('smart', 'switch', 'continue') == (200, '1')
                    assert server.posts[-1] == (CLOUD, 'cloud-fixture')
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
            # Bindings created by pre-fix daemons used an unverifiable
            # process-local account ID. They must never attach to a new key.
            persisted = json.loads(bindings.read_text())
            for key, binding in persisted['entries']:
                if key['session'] == 'rejected':
                    binding['target']['account'] = '0123456789abcdef:1'
                    break
            else:
                raise AssertionError('missing installed compatibility fixture')
            assert env['OPENCODE_API_KEY'] not in json.dumps(persisted)
            assert env['OLLAMA_API_KEY'] not in json.dumps(persisted)
            bindings.write_text(json.dumps(persisted))

            # A trailing slash selects the same transported endpoint.
            restart_env = dict(env, RPROXY_QUOTA_TEST_BASE_URL=env['RPROXY_QUOTA_TEST_BASE_URL'] + '/')
            with subprocess.Popen([binary], env=restart_env) as proc:
                try:
                    ready(proc)
                    before = len(server.posts)
                    assert dispatch('smart', 'rejected', 'continue') == (409, None)
                    assert len(server.posts) == before
                    assert dispatch('smart', 'switch', 'continue') == (200, '1')
                    assert server.posts[-1] == (CLOUD, 'cloud-fixture')
                    assert dispatch('smart', 'stream', 'continue') == (200, '1')
                    assert server.posts[-1] == (GO, 'go-fixture')
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)

            with subprocess.Popen([binary], env=dict(env, OPENCODE_API_KEY='fixture-rotated-go')) as proc:
                try:
                    ready(proc)
                    before = len(server.posts)
                    assert dispatch('smart', 'stream', 'continue') == (409, None)
                    assert len(server.posts) == before
                    assert dispatch('smart', 'switch', 'continue') == (200, '1')
                    assert server.posts[-1] == (CLOUD, 'cloud-fixture')
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
        finally:
            server.shutdown()
            thread.join()


GO_TARGET = {'connection': 'go', 'model': 'go-fixture'}
CLOUD_TARGET = {'connection': 'cloud', 'model': 'cloud-fixture'}


class Gateway:
    """A router on version 1 settings that the test edits while it runs."""

    def __init__(self, binary, server, home):
        self.binary, self.server = binary, server
        self.config = Path(home) / 'rproxy/settings.json'
        self.config.parent.mkdir()
        self.store = self.config.with_name('session-routes.json')
        self.connections = {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
                            'go': {'provider': 'opencode-go', 'included_only_confirmed': True}}
        self.routes = {}
        self.log = b''

    def route(self, name, targets, mode=None, **fields):
        # Many sessions must not use up the fixture's allowance.
        policy = {'five_hour': .01, 'weekly': .01, 'monthly': .01}
        self.routes[name] = {'targets': targets, 'policy': policy, **({'mode': mode} if mode else {}), **fields}
        self.config.write_text(json.dumps({'version': 1, 'connections': self.connections, 'routes': self.routes}))

    @contextmanager
    def running(self, wait=None, **extra):
        """Waits until these routes, or else all, have only healthy targets."""
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            self.port = sock.getsockname()[1]
        home = str(self.config.parent.parent)
        env = {'PATH': os.environ['PATH'], 'HOME': home, 'XDG_CONFIG_HOME': home,
               'PROXY_ADDR': f'127.0.0.1:{self.port}', 'MERIDIAN_ADDR': f'127.0.0.1:{self.server.server_port}',
               'RPROXY_QUOTA_TEST_BASE_URL': f'http://127.0.0.1:{self.server.server_port}',
               'OLLAMA_API_KEY': 'fixture-ollama-secret', 'OPENCODE_API_KEY': 'fixture-go-secret', **extra}
        with subprocess.Popen([self.binary], env=env, stderr=subprocess.PIPE) as proc:
            try:
                for _ in range(200):
                    try:
                        if all(row['classification'] == 'healthy'
                               for name in (self.routes if wait is None else wait) for row in self.explain(name)):
                            self.explain(next(iter(self.routes)))
                            break
                    except OSError:
                        assert proc.poll() is None, 'router exited at startup'
                    time.sleep(.025)
                else:
                    raise AssertionError('fixture catalog and quota did not become ready')
                yield
            finally:
                proc.terminate()
                self.log += proc.communicate(timeout=5)[1]

    def request(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        try:
            conn.request(method, path, json.dumps(body) if body else None, headers or {})
            response = conn.getresponse()
            return response.status, response.getheader(BOUND), response.read()
        finally:
            conn.close()

    def explain(self, name):
        return json.loads(self.request('GET', '/internal/routes/explain?alias=' + name)[2])['candidates']

    def post(self, route, headers, prompt='hello'):
        """Returns (status, bound marker, the model that was asked last)."""
        before = len(self.server.posts)
        # Claude Code speaks Messages.
        if CLAUDE in headers:
            path, body = '/v1/messages', {'messages': [{'role': 'user', 'content': prompt}], 'max_tokens': 16}
        else:
            path, body = '/v1/responses', {'input': prompt, 'store': False}
        status, marker, _ = self.request('POST', path, {'model': route, **body},
                                         {'Content-Type': 'application/json', **headers})
        sent = self.server.posts[before:]
        return status, marker, sent[-1][1] if sent else None

    def together(self, route, headers, prompt):
        self.server.meeting = threading.Barrier(2)
        with ThreadPoolExecutor(max_workers=2) as pool:
            return [future.result() for future in [pool.submit(self.post, route, headers, prompt) for _ in range(2)]]

    def lookup(self, route, headers, protocol='responses'):
        return json.loads(self.request('GET', f'/internal/routes/binding?alias={route}&protocol={protocol}',
                                       headers=headers)[2])['state']

    def entries(self, session):
        return [(key, binding) for key, binding in json.loads(self.store.read_text())['entries']
                if key['session'] == session]


@contextmanager
def gateway(binary):
    with tempfile.TemporaryDirectory() as home, LoopbackServer(('127.0.0.1', 0), BindingFixture) as server:
        server.posts = []
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield Gateway(binary, server, home)
        finally:
            server.shutdown()
            thread.join()


CLAUDE = 'x-claude-code-session-id'
ONLY_GO, ONLY_CLOUD, BOTH = [GO_TARGET], [CLOUD_TARGET], [GO_TARGET, CLOUD_TARGET]


def claude(session):
    return {CLAUDE: session}


def pi(session):
    return {'x-rproxy-client': 'pi', 'x-rproxy-session': session}


def omp(session, state=None):
    headers = {'x-rproxy-client': 'omp', 'x-rproxy-session': session}
    return {**headers, 'x-rproxy-session-state': state} if state else headers


def implicit_sessions(binary, client, namespace):
    """A client that sends only a session ID binds on first use and never gets a 409."""
    with gateway(binary) as g:
        g.route('smart', BOTH, 'intelligent')
        g.route('other', ONLY_CLOUD, 'intelligent')
        g.route('turns', BOTH, 'spread')
        g.route('pin', ONLY_CLOUD, 'pinned')
        g.route('save', ONLY_GO, 'saving', saving=ONLY_CLOUD)
        with g.running():
            assert g.post('smart', client('one')) == (200, '1', 'go-fixture')
            assert g.post('other', client('one')) == (200, '1', 'cloud-fixture')
            assert [(key['namespace'], key['route'], b['target']['model'], b['committed'], b['held'])
                    for key, b in g.entries('one')] == [
                (namespace, 'smart', 'go-fixture', True, True), (namespace, 'other', 'cloud-fixture', True, True)]
            assert g.lookup('smart', client('one')) == g.lookup('other', client('one')) == 'bound'
            assert g.lookup('smart', client('unknown')) == 'unbound'
            assert g.post('pin', client('one')) == g.post('save', client('one')) == (200, '1', 'cloud-fixture')

            # A changed order is for new sessions, and a bound session does not move.
            g.route('smart', BOTH[::-1], 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'go-fixture')
            assert g.post('smart', client('one'), 'fallback') == (429, None, 'go-fixture')
            assert g.post('smart', client('two')) == (200, '1', 'cloud-fixture')

            # Requests on a saved binding do not wait for each other.
            assert g.together('smart', client('one'), 'meet') == [(200, '1', 'go-fixture')] * 2
            # First requests do, so that they cannot take two turns.
            before = len(g.server.posts)
            assert [r[:2] for r in g.together('turns', client('first'), 'hello')] == [(200, '1')] * 2
            assert len({model for _, model in g.server.posts[before:]}) == 1, g.server.posts[before:]

            # A mode change keeps the target, in both directions.
            for mode in ('spread', 'default', 'intelligent'):
                g.route('smart', BOTH[::-1], mode)
                assert g.post('smart', client('one')) == (200, '1', 'go-fixture'), mode
                assert g.lookup('smart', client('one')) == 'bound', mode

            # A target that left the route is replaced, also in default mode.
            g.route('smart', ONLY_CLOUD, 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'cloud-fixture')
            g.route('smart', ONLY_GO)
            assert g.post('smart', client('one')) == (200, None, 'go-fixture')
            assert [b['held'] for key, b in g.entries('one') if key['route'] == 'smart'] == [False]
            g.route('smart', BOTH[::-1], 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'go-fixture')

            # So is one that may no longer be used without paying.
            g.connections['go']['included_only_confirmed'] = False
            g.route('smart', BOTH, 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'cloud-fixture')
            g.connections['go']['included_only_confirmed'] = True
            g.route('smart', BOTH, 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'cloud-fixture')

            # The first request walks, and a rejection by every target frees the usage it reserved.
            g.route('smart', BOTH, 'intelligent')
            assert g.post('smart', client('walked'), 'fallback') == (200, '1', 'cloud-fixture')
            assert g.post('smart', client('spent'), 'throttled') == (429, None, 'cloud-fixture')
            spent = g.entries('spent')[0][1]
            assert (spent['committed'], spent['reservations'], spent['lease_until']) == (False, [], 0), spent
            # Nothing answered that session, so it starts over. Parallel requests still agree.
            before = len(g.server.posts)
            assert [r[:2] for r in g.together('smart', client('spent'), 'fallback')] == [(200, '1')] * 2
            assert [model for _, model in g.server.posts[before:]] == ['go-fixture', 'cloud-fixture', 'cloud-fixture']
            # A changed mode counts for it too, also `default`, which only remembers it.
            for session, mode, marker in (('undecided', 'spread', '1'), ('undecided-default', None, None)):
                g.route('smart', BOTH, 'intelligent')
                assert g.post('smart', client(session), 'throttled')[0] == 429
                g.route('smart', BOTH[::-1], mode)
                assert g.post('smart', client(session)) == (200, marker, 'cloud-fixture'), mode
                [(_, seen)] = g.entries(session)
                assert (seen['held'], seen['committed']) == (mode is not None, True), seen
            g.route('smart', BOTH, 'intelligent')

            # Without a usable session ID the request stays unbound. Go needs one too.
            for session in ('', 'x' * 257):
                assert g.post('smart', client(session)) == (200, None, 'cloud-fixture')

            # A request that is still running on a replaced binding leaves the new one alone.
            assert g.post('smart', client('replaced')) == (200, '1', 'go-fixture')
            g.server.meeting = threading.Barrier(2)
            with ThreadPoolExecutor(max_workers=1) as pool:
                before = len(g.server.posts)
                running = pool.submit(g.post, 'smart', client('replaced'), 'meet')
                while len(g.server.posts) == before:
                    time.sleep(.01)
                g.route('smart', ONLY_CLOUD, 'intelligent')
                assert g.post('smart', client('replaced')) == (200, '1', 'cloud-fixture')
                replaced = g.entries('replaced')
                g.server.meeting.wait(4)
                assert running.result()[:2] == (200, '1')
            assert g.entries('replaced') == replaced and replaced[0][1]['target']['model'] == 'cloud-fixture'
            g.route('smart', BOTH, 'intelligent')

        # Another credential starts over.
        with g.running():
            assert g.post('smart', client('rotated')) == (200, '1', 'go-fixture')
        with g.running(OPENCODE_API_KEY='fixture-rotated-go'):
            g.route('smart', BOTH[::-1], 'intelligent')
            assert g.post('smart', client('rotated')) == (200, '1', 'cloud-fixture')
            assert g.post('smart', client('one')) == (200, '1', 'cloud-fixture')
        # A target that is only not ready yet keeps its session.
        g.server.catalog_down = True
        with g.running(wait=()):
            assert g.post('smart', client('one')) == (503, None, None)
        g.server.catalog_down = False
        with g.running():
            g.route('smart', BOTH, 'intelligent')
            assert g.post('smart', client('one')) == (200, '1', 'cloud-fixture')
        g.store.unlink()
        with g.running():
            assert g.post('smart', client('one')) == (200, '1', 'go-fixture')
            # The binding must be on disk before success is returned.
            g.store.unlink()
            (g.store / 'blocked').mkdir(parents=True)
            for headers in (client('unsaved'), omp('unsaved', 'new')):
                assert g.post('smart', headers) == (500, None, None)
        # Without a store these clients keep working, unbound.
        with g.running():
            assert g.post('smart', client('one')) == (200, None, 'go-fixture')
        assert b'fixture-go-secret' not in g.log and b'unsaved' not in g.log, g.log


def header_precedence(binary):
    with gateway(binary) as g:
        g.route('smart', BOTH, 'intelligent')
        with g.running():
            # OMP's Anthropic transport also sends the Claude header during compaction.
            transport = {**claude('claude'), 'x-meridian-agent': 'pi'}
            assert g.post('smart', transport) == (200, None, 'go-fixture')
            assert g.post('smart', {**transport, **omp('mine', 'new')}) == (200, '1', 'go-fixture')
            assert g.post('smart', {**transport, **pi('pi')}) == (200, '1', 'go-fixture')
            # Without a state this session stays unbound, as before.
            assert g.post('smart', {**transport, **omp('fork')}) == (200, None, 'go-fixture')
            assert g.entries('claude') == g.entries('fork') == []
            assert [key for key, _ in g.entries('mine')] == [{'namespace': 'omp', 'session': 'mine'}]
            assert [key for key, _ in g.entries('pi')] == [{'namespace': 'pi', 'session': 'pi', 'route': 'smart'}]


def mode_changes(binary):
    """A running session on a default route keeps its target when the route starts to bind."""
    with gateway(binary) as g:
        g.route('tier', BOTH)
        g.route('plain', ONLY_GO)
        with g.running():
            for headers in (omp('explicit'), claude('implicit'), pi('implicit-pi')):
                # The fallback answered, so that is the target to remember.
                assert g.post('tier', headers, 'fallback') == (200, None, 'cloud-fixture')
                assert g.lookup('tier', headers) == 'unmanaged'
            for session in ('explicit', 'implicit', 'implicit-pi'):
                [(_, seen)] = g.entries(session)
                assert (seen['held'], seen['reservations'], seen['target']['model']) == (False, [], 'cloud-fixture'), seen
            assert json.loads(g.request('GET', '/internal/routes/sessions')[2]) == {'sessions': []}
            assert g.post('tier', omp('explicit-new', 'new'), 'fallback') == (200, None, 'cloud-fixture')
            # The plugins send `continue` when their lookup fails. A known session goes on.
            assert g.post('tier', omp('explicit', 'continue'), 'fallback') == (200, None, 'cloud-fixture')
            assert g.post('tier', omp('never-seen', 'continue')) == (409, None, None)
            # Nothing waits on a default route.
            assert g.together('tier', omp('waits', 'new'), 'meet') == [(200, None, 'go-fixture')] * 2
            # A failed request is not remembered.
            assert g.post('tier', omp('failed'), 'throttled')[0] == 429 and g.entries('failed') == []

            # Another default route is no conflict, and an unseen route has nothing to continue.
            assert g.post('plain', omp('moved')) == (200, None, 'go-fixture')
            assert g.lookup('tier', omp('moved')) == 'unmanaged'

            g.route('tier', BOTH, 'intelligent')
            assert g.lookup('tier', omp('never-seen')) == g.lookup('tier', omp('moved')) == 'unbound'
            assert g.post('tier', omp('never-seen', 'continue')) == (409, None, None)
            assert g.post('tier', omp('moved', 'continue')) == (409, None, None)
            assert g.post('tier', omp('moved', 'new')) == (200, '1', 'go-fixture')
            for headers, state in ((omp('explicit'), 'continue'), (omp('explicit-new'), 'new'),
                                   (claude('implicit'), None), (pi('implicit-pi'), None)):
                assert g.lookup('tier', headers) == 'bound', headers
                if state:
                    headers = {**headers, 'x-rproxy-session-state': state}
                assert g.post('tier', headers) == (200, '1', 'cloud-fixture'), headers
                # Held now, so a failure is returned instead of moving.
                assert g.post('tier', headers, 'throttled') == (429, None, 'cloud-fixture'), headers
            assert all(b['held'] and b['committed'] for b in (g.entries('explicit')[0][1], g.entries('implicit')[0][1]))

            # Back to default the bound sessions stay, and nothing reports a conflict.
            g.route('tier', BOTH)
            assert g.lookup('tier', omp('explicit')) == 'bound'
            assert g.post('tier', omp('explicit', 'continue')) == (200, '1', 'cloud-fixture')

            # An observed target that left the route is replaced.
            assert g.post('tier', omp('left'), 'fallback') == (200, None, 'cloud-fixture')
            g.route('tier', ONLY_GO, 'intelligent')
            assert g.lookup('tier', omp('left')) == 'unbound'
            assert g.post('tier', omp('left', 'continue')) == (200, '1', 'go-fixture')

            # `saving` chooses from its own list, but a running session keeps its target.
            g.route('tier', ONLY_GO)
            for headers in (omp('saver', 'new'), claude('saver')):
                assert g.post('tier', headers) == (200, None, 'go-fixture')
            g.route('tier', ONLY_GO, 'saving', saving=ONLY_CLOUD)
            for headers in (omp('saver', 'continue'), claude('saver')):
                assert g.post('tier', headers) == g.post('tier', headers) == (200, '1', 'go-fixture'), headers
            assert g.post('tier', omp('saver-new', 'new')) == (200, '1', 'cloud-fixture')

            # A target that cannot be remembered does not fail the request.
            g.store.unlink()
            (g.store / 'blocked').mkdir(parents=True)
            assert g.post('plain', omp('unwritable')) == (200, None, 'go-fixture')
        assert b'Could not remember' in g.log and b'unwritable' not in g.log, g.log


def observed_targets_never_conflict(binary):
    """An unheld entry answers 503 while its target is not ready, and else binds."""
    with gateway(binary) as g:
        g.connections['claude'] = {'provider': 'meridian'}
        native, auto = ({'connection': 'claude', 'model': model} for model in ('claude-fixture', 'auto'))
        g.route('tier', BOTH)
        g.route('native', [native, CLOUD_TARGET])
        g.route('auto', [auto, CLOUD_TARGET])
        clients = [(omp, 'continue'), (omp, 'new'), (claude, None), (pi, None)]

        def sessions(name):
            for client, state in clients:
                session = f'{name}-{client.__name__}-{state}'
                yield session, client(session), client(session, state) if state else client(session)

        with g.running(wait=['tier']):
            for name in ('outage', 'rotated'):
                for session, plain, _ in sessions(name):
                    assert g.post('tier', plain) == (200, None, 'go-fixture'), session
            for route, model in (('native', 'claude-fixture'), ('auto', 'claude-opus-4-8')):
                for session, plain, _ in sessions(route):
                    assert g.post(route, plain) == (200, None, model), session
            for route in ('native', 'auto'):
                g.route(route, g.routes[route]['targets'], 'intelligent')
            # Unknown usage excludes no native target, and every mode can use `auto`.
            for route, model in (('native', 'claude-fixture'), ('auto', 'claude-opus-4-8')):
                for session, plain, headers in sessions(route):
                    assert g.lookup(route, plain) == 'bound'
                    assert g.post(route, headers) == (200, '1', model), session
                    assert g.entries(session)[0][1]['held'], session

        # The new order would choose the other target.
        g.route('tier', BOTH[::-1], 'intelligent')
        g.server.catalog_down = True
        with g.running(wait=()):
            for session, plain, headers in sessions('outage'):
                assert g.lookup('tier', plain) == 'bound'
                assert g.post('tier', headers) == (503, None, None), session
                assert not g.entries(session)[0][1]['held'], session
        g.server.catalog_down = False
        with g.running(wait=['tier']):
            for session, _, headers in sessions('outage'):
                assert g.post('tier', headers) == (200, '1', 'go-fixture'), session
        # A held session waits for its target too, and keeps it.
        g.server.catalog_down = True
        with g.running(wait=()):
            for session, _, headers in sessions('outage'):
                before = g.entries(session)
                assert g.post('tier', headers) == (503, None, None), session
                assert g.entries(session) == before, session
        g.server.catalog_down = False
        with g.running(wait=['tier']):
            for session, _, headers in sessions('outage'):
                assert g.post('tier', headers) == (200, '1', 'go-fixture'), session
        with g.running(wait=['tier'], OPENCODE_API_KEY='fixture-rotated-go'):
            for session, _, headers in sessions('rotated'):
                assert g.post('tier', headers) == (200, '1', 'cloud-fixture'), session
            # A held explicit session keeps the conflict.
            assert g.post('tier', omp('outage-omp-new', 'continue')) == (409, None, None)


if __name__ == '__main__':
    binary = str(Path(sys.argv[1]).resolve())
    run(binary)
    implicit_sessions(binary, claude, 'claude-code')
    implicit_sessions(binary, pi, 'pi')
    header_precedence(binary)
    mode_changes(binary)
    observed_targets_never_conflict(binary)
    print('session binding marker and fallback fixtures passed')
