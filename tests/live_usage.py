"""Live usage reads and budgets: python3 tests/live_usage.py target/debug/rproxy.

Loopback servers and synthetic credentials only. Nothing here sets the native fixture
variables, so the native reads are the ones a user's daemon makes."""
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOUR = 3600
UPGRADE = 'Update Meridian to 1.83.0 or newer to read usage.'
CLAUDE, GPT = 'claude-opus-5-6', 'gpt-6'
OK = {'id': 'fixture', 'type': 'message', 'role': 'assistant', 'model': 'fixture', 'status': 'completed',
      'output': [], 'content': [{'type': 'text', 'text': 'ok'}], 'stop_reason': 'end_turn',
      'usage': {'input_tokens': 1, 'output_tokens': 1}}


def windows(used, reset=HOUR):
    reset = None if reset is None else int((time.time() + reset) * 1000)
    return [{'type': kind, 'utilization': used, 'resetsAt': reset} for kind in ('five_hour', 'seven_day')]


def profile(name, used=.1, kind='claude-max', **fields):
    return {'id': name, 'isActive': True, 'type': kind, 'windows': windows(used), 'fetchedAt': int(time.time() * 1000) - 1,
            'stale': False, 'error': None, 'failure': None, **fields}


class Upstream(BaseHTTPRequestHandler):
    """Meridian, the hosted providers and the ChatGPT backend. `state` holds what each answers."""

    def log_message(self, *args):
        pass

    def reply(self, body, status=200):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'text/event-stream' if isinstance(body, bytes) else 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        state = self.server.state
        with state['lock']:
            state['gets'].append(self.path)
        if self.path == '/v1/models':
            # Meridian and OpenRouter share this path.
            self.reply({'object': 'list', 'data': [{'id': name} for name in (CLAUDE, GPT, 'vendor/model')]
                        + [{'id': 'vendor/plain', 'supported_parameters': ['temperature']}]})
        elif self.path == '/api/tags':
            self.reply({'models': [{'name': 'cloud'}]})
        elif self.path == '/inference/go/v1/models':
            text = {'input': ['text'], 'output': ['text']}
            self.reply({'data': [{'id': 'go', 'type': 'chat', 'capabilities': {'tools': {'supported': True}}, 'modalities': text}]})
        elif self.path in state['usage']:
            answer = state['usage'][self.path]
            if answer == 'hang':
                state['done'].wait(30)
                return
            if self.path == '/v1/usage/quota/all':
                assert self.headers.get('x-api-key') == 'fixture-meridian-key'
            else:
                assert self.headers.get('Authorization', '').startswith('Bearer fixture-')
            self.reply(answer)
        else:
            self.reply({'error': 'not found'}, 404)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        state = self.server.state
        with state['lock']:
            state['posts'].append((body['model'], self.headers.get('x-meridian-profile')))
        status = state['status'].get(body['model'], 200)
        if status != 200:
            self.reply({'error': {'message': 'fixture'}}, status)
        elif self.path == '/responses':
            done = {'type': 'response.completed', 'response': {'id': 'fixture', 'status': 'completed', 'output': []}}
            self.reply(('event: response.completed\ndata: ' + json.dumps(done) + '\n\n').encode())
        else:
            self.reply(OK)


MERIDIAN, OLLAMA, GO, KEY = '/v1/usage/quota/all', '/api/balance', '/inference/go/v1/usage', '/v1/key'


def usage(claude=.1, gpt=.1, ollama=.1, go=.1, router=.1):
    """What every provider answers, each with this used share."""
    reset = '2099-01-01T00:00:00Z'
    left = {'remaining_percent': 100 - ollama * 100, 'resets_at': reset}
    meter = {'percent': go * 100, 'status': 'ok', 'resetsAt': reset}
    return {MERIDIAN: {'profiles': [profile('ada@example.test', claude), profile('grace', gpt, 'chatgpt')], 'asOf': 1},
            OLLAMA: {'included': {'session': left, 'weekly': left}},
            GO: {'usage': {'rolling': meter, 'weekly': meter, 'monthly': meter}},
            KEY: key(10, 10 - router * 10)}


def key(limit, left, **fields):
    return {'data': {'limit': limit, 'limit_remaining': left, 'limit_reset': None, 'usage_monthly': 6, **fields}}


CONNECTIONS = {'claude': {'provider': 'meridian'}, 'gpt': {'provider': 'meridian'},
               'login': {'provider': 'chatgpt'},
               'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
               'go': {'provider': 'opencode-go', 'included_only_confirmed': True},
               'router': {'provider': 'openrouter', 'allow_paid': True}}
TARGETS = {'claude': CLAUDE, 'gpt': GPT, 'cloud': 'cloud', 'go': 'go', 'router': 'vendor/model'}


def targets(*names):
    return [{'connection': name, 'model': TARGETS[name]} for name in names]


class Router:
    """A daemon on its own loopback upstreams, whose settings and usage can change."""

    def __init__(self, binary, home, server, settings):
        self.binary, self.home, self.server, self.state = binary, home, server, server.state
        self.log = home / 'log'
        self.process = None
        self.configure(settings)

    def configure(self, settings):
        path = self.home / 'rproxy/settings.json'
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps({'version': 1, 'connections': CONNECTIONS, **settings}))

    def env(self):
        base = f'127.0.0.1:{self.server.server_port}'
        return {'PATH': os.environ['PATH'], 'HOME': str(self.home), 'XDG_CONFIG_HOME': str(self.home),
                'MERIDIAN_ADDR': base, 'MERIDIAN_API_KEY': 'fixture-meridian-key',
                'RPROXY_QUOTA_TEST_BASE_URL': 'http://' + base, 'OLLAMA_API_KEY': 'fixture-ollama',
                'OPENCODE_API_KEY': 'fixture-go', 'OPENROUTER_API_KEY': 'fixture-router',
                'CHATGPT_ACCESS_TOKEN': 'fixture-token', 'CHATGPT_ACCOUNT_ID': 'fixture-account',
                'CHATGPT_API_BASE': 'http://' + base}

    def start(self):
        self.stop()
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            self.port = sock.getsockname()[1]
        with self.log.open('ab') as log:
            self.process = subprocess.Popen([self.binary], env={**self.env(), 'PROXY_ADDR': f'127.0.0.1:{self.port}'},
                                            stdout=log, stderr=log)
        for _ in range(200):
            try:
                socket.create_connection(('127.0.0.1', self.port), timeout=.2).close()
                return
            except OSError:
                assert self.process.poll() is None, self.log.read_text()
                time.sleep(.025)
        raise AssertionError('proxy did not start')

    def stop(self):
        if self.process:
            self.process.terminate()
            self.process.wait(timeout=8)

    def request(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        try:
            conn.request(method, path, body and json.dumps(body), headers or {})
            response = conn.getresponse()
            data = response.read()
            stream = response.getheader('content-type') == 'text/event-stream'
            return response.status, data if stream else json.loads(data or b'null')
        finally:
            conn.close()

    def ready(self, route, reasons, query=''):
        """Wait until the cached readings give these reasons, then return the explanation."""
        for _ in range(300):
            result = self.request('GET', f'/internal/routes/explain?protocol=responses&alias={route}{query}')[1]
            if [row['reason'] for row in result['candidates']] == reasons:
                return result
            time.sleep(.025)
        raise AssertionError(('route did not become ready', route, reasons, result))

    def send(self, route, session=None, state='new', tools=False, stream=False, content='hello', **headers):
        """Returns the status, the answer and what reached an upstream: (model, profile header)."""
        before = len(self.state['posts'])
        headers = {'Content-Type': 'application/json', 'x-opencode-session': 'fixture',
                   **{name.replace('_', '-'): value for name, value in headers.items()}}
        if session:
            headers |= {'x-rproxy-client': 'fixture', 'x-rproxy-session': session, 'x-rproxy-session-state': state}
        body = {'model': route, 'input': content, 'store': False, 'stream': stream}
        if tools:
            body['tools'] = [{'type': 'function', 'name': 'look', 'parameters': {'type': 'object'}}]
        status, data = self.request('POST', '/v1/responses', body, headers)
        return status, data, self.state['posts'][before:]

    def sent(self, *args, **kwargs):
        status, data, posts = self.send(*args, **kwargs)
        assert status == 200 and len(posts) == 1, (args, status, data, posts)
        return posts[0]

    def binding(self, session):
        store = json.loads((self.home / 'rproxy/session-routes.json').read_text())
        return next(entry for key, entry in store['entries'] if key['session'] == session)

    def verify(self, connection):
        result = subprocess.run([self.binary, 'quota', 'verify', connection, '--json'], env=self.env(),
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == 0, result
        return json.loads(result.stdout), result.stdout + result.stderr


@contextlib.contextmanager
def router(binary, settings, answers, start=True):
    state = {'lock': threading.Lock(), 'done': threading.Event(), 'gets': [], 'posts': [], 'status': {}, 'usage': answers}
    server = ThreadingHTTPServer(('127.0.0.1', 0), Upstream)
    server.state, server.daemon_threads = state, True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as home:
        daemon = Router(binary, Path(home), server, settings)
        try:
            if start:
                daemon.start()
            yield daemon
        finally:
            daemon.stop()
            state['done'].set()
            server.shutdown()
            server.server_close()
        if daemon.log.exists():
            log = daemon.log.read_text()
            assert 'fixture-' not in log and '@' not in log and 'grace' not in log, log


def nearly_empty(binary):
    """`intelligent` leaves the first target alone when its usage is almost gone."""
    empty = {'claude': 'weekly_reserve', 'gpt': 'weekly_reserve', 'cloud': 'weekly_reserve',
             'go': 'monthly_reserve', 'router': 'budget_reserve'}
    names = dict(claude='claude', gpt='gpt', cloud='ollama', go='go', router='router')
    for first, reason in empty.items():
        rest = [name for name in names if name != first]
        settings = {'mode': 'intelligent', 'routes': {'five': {'allow_paid': True, 'targets': targets(first, *rest)}}}
        with router(binary, settings, usage(**{names[first]: .99})) as daemon:
            result = daemon.ready('five', [reason] + ['preferred'] * 4)
            assert [row['classification'] for row in result['candidates']] == ['tight'] + ['healthy'] * 4, result
            assert 'example.test' not in json.dumps(result), result
            assert daemon.sent('five', 's')[0] == TARGETS[rest[0]]
            # One read serves both Meridian connections.
            assert daemon.state['gets'].count(MERIDIAN) == 1, daemon.state['gets']


def profiles(binary):
    """Usage and inference belong to one profile, or usage is unknown."""
    connections = {**CONNECTIONS, 'work': {'provider': 'meridian', 'profile': 'work'}}
    claude, work, gpt = targets('claude')[0], {'connection': 'work', 'model': CLAUDE}, targets('gpt')[0]
    auto = {'connection': 'claude', 'model': 'auto'}
    routes = {'open': {'targets': [claude]}, 'smart': {'mode': 'intelligent', 'targets': [claude]},
              'auto': {'mode': 'intelligent', 'targets': [auto]},
              'pinned': {'targets': [work]}, 'pinned-smart': {'mode': 'intelligent', 'targets': [work]},
              'gpt': {'mode': 'intelligent', 'targets': [gpt]}}
    settings = {'connections': connections, 'routes': routes}
    opus = {'type': 'seven_day_opus', 'utilization': 1, 'resetsAt': int((time.time() + HOUR) * 1000)}
    sole = profile('ada@example.test')
    sole['windows'].append(opus)
    answers = usage()
    answers[MERIDIAN] = {'profiles': [sole, profile('grace', kind='chatgpt')]}
    with router(binary, settings, answers) as daemon:
        # Opus is used up on the only Claude profile. `auto` has only the account's windows.
        result = daemon.ready('smart', ['exhausted'])
        assert result['candidates'][0]['limiting_buckets'] == ['seven_day_opus'], result
        daemon.ready('auto', ['preferred'])
        assert daemon.sent('auto', 'auto-session') == (CLAUDE, 'ada@example.test')
        daemon.ready('gpt', ['preferred'])
        assert daemon.sent('gpt', 'gpt-session') == (GPT, 'grace')
        # A client cannot move a pinned request to another profile.
        assert daemon.sent('gpt', 'other', x_meridian_profile='mallory') == (GPT, 'grace')
        assert daemon.sent('pinned') == (CLAUDE, 'work')
        # The configured profile is not among those read, so its usage is unknown.
        daemon.ready('pinned-smart', ['unknown_quota'])
        assert daemon.sent('pinned-smart', 'work-session') == (CLAUDE, 'work')

        answers[MERIDIAN] = {'profiles': [profile('ada@example.test'), profile('work', .99)]}
        daemon.start()
        daemon.ready('smart', ['profile_required'])
        assert daemon.send('smart', 'fresh')[0] == 503
        daemon.ready('auto', ['profile_required'])
        daemon.ready('open', ['unknown_quota'])
        assert daemon.sent('open') == (CLAUDE, None)
        daemon.ready('pinned', ['weekly_reserve'])
        assert daemon.sent('pinned') == (CLAUDE, 'work')
        # A session keeps the profile it was bound with.
        assert daemon.sent('auto', 'auto-session', 'continue') == (CLAUDE, 'ada@example.test')
        store = (daemon.home / 'rproxy/session-routes.json').read_text()
        assert 'example.test' not in store and 'grace' not in store, store


def sessions(binary):
    """What a session on a native target may expect when modes and limits change."""
    routes = {'tier': {'mode': 'default', 'targets': targets('claude')},
              'several': {'mode': 'default', 'targets': targets('gpt')},
              'login': {'mode': 'intelligent', 'targets': [{'connection': 'login', 'model': GPT}]},
              'plain': {'mode': 'intelligent', 'allow_paid': True,
                        'targets': [{'connection': 'router', 'model': 'vendor/plain'}, *targets('cloud')]},
              'limited': {'mode': 'intelligent', 'targets': targets('claude')}}
    answers = usage()
    answers[MERIDIAN]['profiles'].append(profile('hopper', kind='chatgpt'))
    with router(binary, {'routes': routes}, answers) as daemon:
        daemon.ready('tier', ['preferred'])
        assert daemon.sent('tier', 'one') == (CLAUDE, 'ada@example.test')
        assert daemon.sent('several', 'two') == (GPT, None)
        for route in ('tier', 'several'):
            routes[route]['mode'] = 'intelligent'
        routes['tier']['targets'].insert(0, *targets('cloud'))
        daemon.configure({'routes': routes})
        daemon.ready('several', ['profile_required'])
        assert daemon.sent('tier', 'one', 'continue') == (CLAUDE, 'ada@example.test')
        assert daemon.sent('several', 'two', 'continue') == (GPT, None)
        assert daemon.sent('several', 'two', 'continue') == (GPT, None)
        assert daemon.binding('one')['held'] and daemon.binding('two')['held']

        # The built-in login has no usage to read, and works in every mode.
        daemon.ready('login', ['unknown_quota'])
        assert daemon.sent('login', 'three', stream=True) == (GPT, None)

        # A rejected first request frees what it reserved. An outage keeps it.
        daemon.ready('limited', ['preferred'])
        for status, kept in ((429, False), (503, True)):
            daemon.state['status'][CLAUDE] = status
            assert daemon.send('limited', f'start-{status}')[0] == status
            assert bool(daemon.binding(f'start-{status}')['reservations']) == kept, status
        daemon.state['status'].clear()

        # A held session never moves to a target that has what its own lacks.
        daemon.ready('plain', ['preferred', 'preferred'])
        assert daemon.sent('plain', 'four')[0] == 'vendor/plain'
        status, data, posts = daemon.send('plain', 'four', 'continue', tools=True)
        assert (status, posts) == (400, []) and 'function tools' in data['error']['message'], (status, data)
        assert daemon.sent('plain', 'four', 'continue')[0] == 'vendor/plain'


def old_meridian(binary):
    """A Meridian without the usage endpoint serves requests with unknown usage."""
    answers = usage()
    del answers[MERIDIAN]
    routes = {'smart': {'mode': 'intelligent', 'targets': targets('claude')}}
    with router(binary, {'routes': routes}, answers) as daemon:
        for _ in range(200):
            if UPGRADE in daemon.log.read_text():
                break
            time.sleep(.025)
        result = daemon.ready('smart', ['unknown_quota'])
        assert result['candidates'][0]['usage'] == UPGRADE, result
        assert daemon.sent('smart', 'one') == (CLAUDE, None)
        assert daemon.log.read_text().count(UPGRADE) == 1, daemon.log.read_text()
        assert daemon.verify('claude')[0]['reason'] == UPGRADE


def malformed(binary):
    """A reply that cannot be read is unknown usage, whichever provider sent it."""
    for answer in ([], {}, {'profiles': 'x', 'included': [], 'usage': 'NaN', 'data': {'limit': '10'}}):
        answers = {path: answer for path in (MERIDIAN, OLLAMA, GO, KEY)}
        routes = {'five': {'mode': 'intelligent', 'allow_paid': True, 'targets': targets(*TARGETS)}}
        with router(binary, {'routes': routes}, answers) as daemon:
            daemon.ready('five', ['unknown_quota'] * 2 + ['allowance_unverified'] * 2 + ['unknown_quota'])


def slow_reads(binary):
    """Startup and inference never wait for a usage read."""
    routes = {'five': {'mode': 'intelligent', 'allow_paid': True, 'targets': targets(*TARGETS)}}
    with router(binary, {'routes': routes}, dict.fromkeys((MERIDIAN, OLLAMA, GO, KEY), 'hang')) as daemon:
        daemon.ready('five', ['unknown_quota'] * 2 + ['allowance_unverified'] * 2 + ['unknown_quota'])
        assert daemon.sent('five', 'warm')[0] == CLAUDE
        for attempt in range(5):
            assert MERIDIAN in daemon.state['gets'] and KEY in daemon.state['gets'], daemon.state['gets']
            started = time.monotonic()
            daemon.sent('five', f'quick-{attempt}')
            took = time.monotonic() - started
            assert took < .2, took


def budgets(binary):
    """The user's monthly budget stops spending, and a missing reading counts as spent."""
    connections = {**CONNECTIONS, 'small': {'provider': 'openrouter', 'allow_paid': True, 'monthly_budget_usd': 5},
                   'large': {'provider': 'openrouter', 'allow_paid': True, 'monthly_budget_usd': 20}}
    row = lambda name: {'connection': name, 'model': 'vendor/model'}
    routes = {name: {'mode': 'intelligent', 'allow_paid': True, 'targets': [row(name)]} for name in ('small', 'large', 'router')}
    routes['both'] = {'allow_paid': True, 'targets': [row('small'), row('large')]}
    routes['moves'] = dict(routes['both'])
    routes['unpaid'] = {'targets': [row('large')]}
    settings = {'connections': connections, 'routes': routes}
    answers = usage()
    answers[KEY] = key(None, None, usage_monthly=3)
    with router(binary, settings, answers) as daemon:
        # The key has no limit, so only a budget says what is left.
        daemon.ready('router', ['no_budget'])
        daemon.ready('small', ['preferred'])
        assert daemon.sent('small', 'spender')[0] == 'vendor/model'
        assert daemon.sent('moves', 'observed')[0] == 'vendor/model'
        assert daemon.binding('observed')['target']['connection'] == 'small'
        # A reading does not stand in for the user's consent.
        daemon.ready('unpaid', ['billing_ineligible'])

        answers[KEY] = key(None, None, usage_monthly=6)
        daemon.start()
        result = daemon.ready('both', ['exhausted', 'preferred'])
        assert result['candidates'][0]['limiting_buckets'] == ['monthly_budget'], result
        assert result['decision']['connection'] == 'large', result
        # A bound session stops too, before anything is spent.
        for args in (('small', 'spender', 'continue'), ('small', 'new'), ('small',)):
            status, data, posts = daemon.send(*args)
            assert (status, posts) == (429, []), (args, status, data)
        assert daemon.sent('both')[0] == 'vendor/model'
        # History that cannot move stays on the first target, which would spend.
        reasoning = [{'type': 'reasoning', 'id': 'r', 'summary': [], 'encrypted_content': 'x'},
                     {'role': 'user', 'content': 'hello'}]
        assert daemon.sent('large', content=reasoning)[0] == 'vendor/model'
        status, data, posts = daemon.send('both', content=reasoning)
        assert (status, posts) == (429, []), (status, data)
        # A session that was only seen on this target moves on.
        routes['moves']['mode'] = 'intelligent'
        daemon.configure(settings)
        assert daemon.sent('moves', 'observed', 'continue')[0] == 'vendor/model'
        assert daemon.binding('observed')['target']['connection'] == 'large'
        # A new budget applies without a restart.
        connections['small']['monthly_budget_usd'] = 50
        daemon.configure(settings)
        assert daemon.sent('small', 'spender', 'continue')[0] == 'vendor/model'

        answers[KEY] = key(None, None, usage_monthly='NaN')
        daemon.start()
        daemon.ready('both', ['budget_unverified'] * 2)
        assert daemon.send('large')[0] == 503
        # A held session waits for the reading instead of losing its route.
        status, _, posts = daemon.send('small', 'spender', 'continue')
        assert (status, posts) == (503, []), status


def credits(binary):
    """A seat on purchased credits spends money, which needs consent on both levels."""
    connections = {**CONNECTIONS, 'paid': {'provider': 'meridian', 'allow_paid': True}}
    paid = [{'connection': 'paid', 'model': GPT}]
    routes = {'free': {'mode': 'intelligent', 'targets': targets('gpt')},
              'half': {'mode': 'intelligent', 'targets': paid},
              'paid': {'mode': 'intelligent', 'allow_paid': True, 'targets': paid}}
    settings = {'connections': connections, 'routes': routes}
    answers = usage()
    with router(binary, settings, answers) as daemon:
        daemon.ready('free', ['preferred'])
        daemon.sent('free', 'held')
        answers[MERIDIAN] = {'profiles': [profile('grace', 1, 'chatgpt', servingOnCredits=True)]}
        daemon.start()
        daemon.ready('free', ['exhausted'])
        daemon.ready('half', ['exhausted'])
        result = daemon.ready('paid', ['included_allowance_used'])
        assert result['candidates'][0]['classification'] == 'paid', result
        for args in (('free', 'held', 'continue'), ('free', 'new'), ('half',)):
            status, data, posts = daemon.send(*args)
            assert (status, posts) == (429, []), (args, status, data)
        assert daemon.sent('paid', 'new-paid') == (GPT, 'grace')


def passed_reset(binary):
    """A reading ends with its window."""
    answers = usage()
    answers[MERIDIAN] = {'profiles': [profile('ada@example.test', windows=windows(.1, 3))]}
    routes = {'smart': {'mode': 'intelligent', 'targets': targets('claude')}}
    with router(binary, {'routes': routes}, answers) as daemon:
        daemon.ready('smart', ['preferred'])
        daemon.ready('smart', ['stale_quota'])


def reads_only_what_routes_use(binary):
    routes = {'cloud': {'targets': targets('cloud')}}
    with router(binary, {'routes': routes}, usage()) as daemon:
        daemon.ready('cloud', ['preferred'])
        assert {MERIDIAN, GO, KEY}.isdisjoint(daemon.state['gets']), daemon.state['gets']
        routes['smart'] = {'mode': 'intelligent', 'targets': targets('claude')}
        daemon.configure({'routes': routes})
        daemon.ready('smart', ['preferred'])
        assert GO not in daemon.state['gets'] and KEY not in daemon.state['gets'], daemon.state['gets']
        # Reads stop with the last route that needs them, and start again with the next.
        assert daemon.state['gets'].count(MERIDIAN) == 1, daemon.state['gets']
        for routes_now in ({'cloud': routes['cloud']}, routes):
            daemon.configure({'routes': routes_now})
            time.sleep(3)
        daemon.ready('smart', ['preferred'])
        assert daemon.state['gets'].count(MERIDIAN) == 2, daemon.state['gets']


def verify(binary):
    """`quota verify` reads all five providers without a server, and names nobody."""
    connections = {**CONNECTIONS, 'named': {'provider': 'meridian', 'profile': 'work'}}
    answers = usage()
    with router(binary, {'connections': connections, 'routes': {}}, answers, start=False) as daemon:
        shared = ['five_hour', 'seven_day']
        expected = {'claude': shared, 'cloud': ['session', 'weekly'], 'go': ['rolling', 'weekly', 'monthly'],
                    'router': ['key_limit'], 'gpt': shared}
        for name, windows_read in expected.items():
            result, output = daemon.verify(name)
            assert result['windows'] == windows_read, result
            assert (result['status'], result['evidence']) == ('unavailable', 'quota_only'), result
            assert 'example.test' not in output and 'grace' not in output and 'fixture-' not in output, output
        assert daemon.state['posts'] == []
        result, output = daemon.verify('named')
        assert result['windows'] == [] and 'example.test' not in output, result
        # ChatGPT usage comes from a Meridian seat.
        result, _ = daemon.verify('login')
        assert result['windows'] == [] and 'Meridian' in result['reason'], result
        answers[MERIDIAN]['profiles'].append(profile('hopper'))
        result, output = daemon.verify('claude')
        assert 'profile' in result['reason'] and 'hopper' not in output, result
        assert not (daemon.home / 'rproxy/session-routes.json').exists()


if __name__ == '__main__':
    program = os.path.abspath(sys.argv[1])
    scenarios = (nearly_empty, profiles, sessions, old_meridian, malformed, slow_reads, budgets, credits,
                 passed_reset, reads_only_what_routes_use, verify)
    chosen = sys.argv[2:]
    for scenario in scenarios:
        if not chosen or scenario.__name__ in chosen:
            scenario(program)
    print('live usage fixtures passed')
