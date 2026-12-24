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
from http.server import ThreadingHTTPServer
from pathlib import Path

from quota_routing import Fixture


BOUND = 'x-rproxy-session-bound'
GO = '/inference/go/openai/v1/responses'
CLOUD = '/v1/responses'


class BindingFixture(Fixture):
    def do_GET(self):
        if self.path == '/v1/models':
            self.reply({'object': 'list', 'data': [{'id': 'legacy-fixture'}]})
        else:
            super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.record(body)
        self.server.posts.append((self.path, body['model']))
        prompt = body.get('input')
        if self.path == GO and prompt == 'ambiguous failure':
            self.close_connection = True
            return
        if prompt == 'throttled' or (
                self.path == GO and prompt in ('fallback', 'rejected fallback', 'ambiguous fallback')):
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
    with tempfile.TemporaryDirectory() as home, ThreadingHTTPServer(('127.0.0.1', 0), BindingFixture) as server:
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
                'smart': {'mode': 'intelligent', 'preferred': preferred},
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
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'continue') == (200, '1')
                        assert server.posts[before:] == fallback_attempts[-1:]

                    # Connection failures and 503 walk too; when every target
                    # fails, the last status returns and nothing stays reserved.
                    before = len(server.posts)
                    assert dispatch('smart', 'dropped', 'new', 'ambiguous failure') == (200, '1')
                    assert server.posts[before:] == fallback_attempts
                    assert lookup('smart', 'dropped') == 'bound'
                    for prompt, status in (('unavailable start', 503), ('ambiguous fallback', 502)):
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'new', prompt) == (status, None)
                        assert server.posts[before:] == fallback_attempts
                        assert lookup('smart', prompt) == 'pending'
                        assert binding_for(prompt)['reservations'] == []
                        assert binding_for(prompt)['lease_until'] == 0
                        before = len(server.posts)
                        assert dispatch('smart', prompt, 'continue') == (200, '1')
                        assert server.posts[before:] == fallback_attempts[-1:]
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


if __name__ == '__main__':
    run(str(Path(sys.argv[1]).resolve()))
    print('session binding marker and fallback fixtures passed')
