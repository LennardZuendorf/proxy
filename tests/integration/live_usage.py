"""Live usage reads and budgets: python3 tests/integration/live_usage.py target/debug/rproxy.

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
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

HOUR = 3600
UPGRADE = 'Update Meridian to 1.83.0 or newer to read usage.'
CLAUDE, GPT = 'claude-opus-5-6', 'gpt-6'
OK = {'id': 'fixture', 'type': 'message', 'role': 'assistant', 'model': 'fixture', 'status': 'completed',
      'output': [], 'content': [{'type': 'text', 'text': 'ok'}], 'stop_reason': 'end_turn',
      'usage': {'input_tokens': 1, 'output_tokens': 1}}


# A turn that answers a tool call, which another provider may not know.
TOOL_TURN = [{'role': 'user', 'content': 'hello'},
             {'role': 'assistant', 'content': [{'type': 'tool_use', 'id': 't', 'name': 'look', 'input': {}}]},
             {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': 't', 'content': 'ok'}]}]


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

    def reply(self, body, status=200, headers=None):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'text/event-stream' if isinstance(body, bytes) else 'application/json')
        self.send_header('Content-Length', str(len(data)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        state = self.server.state
        with state['lock']:
            state['gets'].append(self.path)
            state['lock'].notify_all()
        if self.path == '/v1/models':
            time.sleep(state.get('probe_delay', 0))
        if self.path == '/v1/models' and 'rows' in state:
            rows = state['rows']
            self.reply({'data': rows}) if isinstance(rows, list) else self.reply({}, rows)
        elif self.path == '/v1/models':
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
            if self.path in ('/v1/usage/quota/all', '/profiles/list'):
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
            state['last_request'] = body
            state['posts'].append((body['model'], self.headers.get('x-meridian-profile')))
        # A slow target answers at the time in `hold`, or when that is taken out.
        while time.time() < state['hold'].get(body['model'], 0):
            time.sleep(.02)
        status = state['status'].get(body['model'], 200)
        if self.path in state.get('streams', {}):
            state['sessions'].append(self.headers.get('x-opencode-session'))
            self.reply(state['streams'][self.path])
        elif status != 200:
            self.reply({'error': {'code': state.get('code'), 'message': 'fixture'}}, status, state.get('headers'))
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
# The same accounts, with the user's consent to spend.
PAID = {f'{name}-paid': {**CONNECTIONS[name], 'allow_paid': True} for name in ('gpt', 'cloud', 'go')}
# History that only the provider it came from can read.
REASONING = [{'type': 'reasoning', 'id': 'r', 'summary': [], 'encrypted_content': 'x'},
             {'role': 'user', 'content': 'hello'}]
TARGETS = {'claude': CLAUDE, 'gpt': GPT, 'cloud': 'cloud', 'go': 'go', 'router': 'vendor/model'}


def targets(*names):
    return [{'connection': name, 'model': TARGETS[name.removesuffix('-paid')]} for name in names]


def consent(name, **fields):
    """Settings with a route that may not spend, `free`, and one that may, `paid`."""
    return {'connections': {**CONNECTIONS, **PAID},
            'routes': {'free': {'mode': 'intelligent', 'targets': targets(name)},
                       'paid': {'mode': 'intelligent', 'allow_paid': True, 'targets': targets(name + '-paid')}, **fields}}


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
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=30)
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

    def send(self, route, session=None, state='new', tools=False, stream=False, content='hello', messages=None, **headers):
        """Returns the status, the answer and what reached an upstream: (model, profile header)."""
        before = len(self.state['posts'])
        headers = {'Content-Type': 'application/json', 'x-opencode-session': 'fixture',
                   **{name.replace('_', '-'): value for name, value in headers.items()}}
        if session:
            headers |= {'x-rproxy-client': 'fixture', 'x-rproxy-session': session, 'x-rproxy-session-state': state}
        body = {'model': route, 'input': content, 'store': False, 'stream': stream}
        if tools:
            body['tools'] = [{'type': 'function', 'name': 'look', 'parameters': {'type': 'object'}}]
        path = '/v1/responses'
        if messages:
            path, body = '/v1/messages', {'model': route, 'messages': messages, 'max_tokens': 16}
        status, data = self.request('POST', path, body, headers)
        return status, data, self.state['posts'][before:]

    def sent(self, *args, **kwargs):
        status, data, posts = self.send(*args, **kwargs)
        assert status == 200 and len(posts) == 1, (args, status, data, posts)
        return posts[0]

    def refused(self, expected, *args, **kwargs):
        """rproxy answers with this status by itself."""
        status, data, posts = self.send(*args, **kwargs)
        assert (status, posts) == (expected, []), (args, status, data, posts)

    def entries(self):
        store = json.loads((self.home / 'rproxy/session-routes.json').read_text())
        return [entry for _, entry in store['entries']]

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
    state = {'lock': threading.Condition(), 'done': threading.Event(), 'gets': [], 'posts': [], 'status': {}, 'hold': {}, 'usage': answers}
    server = LoopbackServer(('127.0.0.1', 0), Upstream)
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
              'several': {'mode': 'default', 'allow_paid': True, 'targets': targets('gpt-paid')},
              'login': {'mode': 'intelligent', 'targets': [{'connection': 'login', 'model': GPT}]},
              'plain': {'mode': 'intelligent', 'allow_paid': True,
                        'targets': [{'connection': 'router', 'model': 'vendor/plain'}, *targets('cloud')]},
              'limited': {'mode': 'intelligent', 'targets': targets('claude')}}
    answers = usage()
    answers[MERIDIAN]['profiles'].append(profile('hopper', kind='chatgpt'))
    with router(binary, {'connections': {**CONNECTIONS, **PAID}, 'routes': routes}, answers) as daemon:
        daemon.ready('tier', ['preferred'])
        assert daemon.sent('tier', 'one') == (CLAUDE, 'ada@example.test')
        assert daemon.sent('several', 'two') == (GPT, None)
        for route in ('tier', 'several'):
            routes[route]['mode'] = 'intelligent'
        routes['tier']['targets'].insert(0, *targets('cloud'))
        daemon.configure({'connections': {**CONNECTIONS, **PAID}, 'routes': routes})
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
            daemon.ready('five', ['unknown_quota'] + ['allowance_unverified'] * 3 + ['unknown_quota'])


def slow_reads(binary):
    """Startup and inference never wait for a usage read."""
    routes = {'five': {'mode': 'intelligent', 'allow_paid': True, 'targets': targets(*TARGETS)}}
    with router(binary, {'routes': routes}, dict.fromkeys((MERIDIAN, OLLAMA, GO, KEY), 'hang')) as daemon:
        daemon.ready('five', ['unknown_quota'] + ['allowance_unverified'] * 3 + ['unknown_quota'])
        assert daemon.sent('five', 'warm')[0] == CLAUDE
        # Readiness can precede the background requests reaching the fixture.
        with daemon.state['lock']:
            gets = daemon.state['gets']
            assert daemon.state['lock'].wait_for(lambda: MERIDIAN in gets and KEY in gets, timeout=5), gets
        for attempt in range(5):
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
        assert daemon.sent('large', content=REASONING)[0] == 'vendor/model'
        status, data, posts = daemon.send('both', content=REASONING)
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


def immovable_history(binary):
    """History that cannot move skips the targets it cannot move to, and no other."""
    connections = {**CONNECTIONS, 'budget': {**CONNECTIONS['router'], 'monthly_budget_usd': 20}}
    sonnet = {'connection': 'claude', 'model': 'claude-sonnet-5-6'}
    mixed = {'allow_paid': True, 'targets': [*targets('claude', 'router'), sonnet]}
    capped = [{'connection': 'budget', 'model': 'vendor/model'}, *targets('gpt')]
    routes = {'mixed': mixed, 'bound': {**mixed, 'mode': 'intelligent'},
              'budget': {'allow_paid': True, 'targets': capped}, 'unpaid': {'targets': capped},
              'allowance': {'targets': targets('cloud', 'gpt')}}
    answers = usage()
    with router(binary, {'connections': connections, 'routes': routes}, answers) as daemon:
        for route in ('mixed', 'bound'):
            daemon.ready(route, ['preferred'] * 3)
        daemon.state['status'][CLAUDE] = 529
        for args in (('mixed',), ('bound', 'new')):
            status, _, posts = daemon.send(*args, messages=TOOL_TURN)
            assert (status, [model for model, _ in posts]) == (200, [CLAUDE, sonnet['model']]), (args, status, posts)
            status, _, posts = daemon.send(*args[:1], *[name + '-text' for name in args[1:]], messages=TOOL_TURN[:1])
            assert (status, [model for model, _ in posts]) == (200, [CLAUDE, 'vendor/model']), (args, status, posts)
        daemon.state['status'].clear()

        # The same when the first target is used up, or cannot be used just now.
        opus = {'type': 'seven_day_opus', 'utilization': 1, 'resetsAt': int((time.time() + HOUR) * 1000)}
        answers[MERIDIAN]['profiles'][0]['windows'].append(opus)
        answers[KEY], answers[OLLAMA] = {}, {}
        daemon.start()
        daemon.ready('mixed', ['exhausted', 'unknown_quota', 'preferred'])
        assert daemon.sent('mixed', messages=TOOL_TURN)[0] == sonnet['model']
        assert daemon.sent('mixed', messages=TOOL_TURN[:1])[0] == 'vendor/model'
        for route, reason in (('budget', 'budget_unverified'), ('allowance', 'allowance_unverified')):
            daemon.ready(route, [reason, 'preferred'])
            assert daemon.sent(route)[0] == GPT
            status, data, posts = daemon.send(route, content=REASONING)
            assert (status, posts) == (503, []) and 'Retry' in data['error']['message'], (route, status, data, posts)
        # A target that the user did not allow never had the history.
        daemon.ready('unpaid', ['billing_ineligible', 'preferred'])
        assert daemon.sent('unpaid', content=REASONING)[0] == GPT


def remembered_target(binary):
    """History made by a fallback target may go on there while the first target does not work."""
    sonnet = {'connection': 'claude', 'model': 'claude-sonnet-5-6'}
    ordered = {'allow_paid': True, 'targets': targets('claude', 'router')}
    routes = {'tier': ordered, 'more': {'allow_paid': True, 'targets': [*ordered['targets'], sonnet]},
              'unread': {'targets': targets('cloud', 'gpt')}}
    settings = {'routes': routes}
    first, other = CLAUDE, 'vendor/model'
    clients = {'claude': {'x_claude_code_session_id': 'fixture-cc'},
               'omp': {'x_rproxy_client': 'omp', 'x_rproxy_session': 'fixture-omp', 'x_rproxy_session_state': 'new'}}
    answers = usage()

    with router(binary, settings, answers) as daemon:
        def turn(route, expected, messages=TOOL_TURN, status=200, **headers):
            seen, data, posts = daemon.send(route, messages=messages, **headers)
            assert (seen, [model for model, _ in posts]) == (status, expected), (route, headers, seen, data, posts)

        for route in ('tier', 'more'):
            daemon.ready(route, ['preferred'] * len(routes[route]['targets']))
        for client in clients.values():
            daemon.state['status'][first] = 429
            turn('tier', [first, other], TOOL_TURN[:1], **client)
            if 'x_rproxy_session_state' in client:
                client['x_rproxy_session_state'] = 'continue'
            turn('tier', [first, other], **client)
            assert not any(entry['held'] for entry in daemon.entries()), daemon.entries()
            # The first target gets the request as soon as it works, and is remembered then.
            daemon.state['status'].clear()
            turn('tier', [first], **client)
            daemon.state['status'][first] = 429
            turn('tier', [first], status=429, **client)
            # Without a session nothing says where the history came from.
            turn('tier', [first], status=429)
            # The other models of the first provider cannot read it either.
            more = {name: value.replace('fixture', 'more') for name, value in client.items()}
            more.pop('x_rproxy_session_state', None)
            turn('more', [first, other], TOOL_TURN[:1], **more)
            daemon.state['status'][other] = 503
            turn('more', [first, other], status=503, **more)
            daemon.state['status'].clear()
            # Leave each session on the fallback for the next part.
            daemon.state['status'][first] = 429
            turn('tier', [first, other], TOOL_TURN[:1], **client)
            daemon.state['status'].clear()

        opus = {'type': 'seven_day_opus', 'utilization': 1, 'resetsAt': int((time.time() + HOUR) * 1000)}
        answers[MERIDIAN]['profiles'][0]['windows'].append(opus)
        answers[OLLAMA] = {}
        daemon.start()
        daemon.ready('tier', ['exhausted', 'preferred'])
        for client in clients.values():
            turn('tier', [other], **client)
        turn('tier', [first])
        # An unread first target is no reason to stop the session, and stops a new one.
        daemon.ready('unread', ['allowance_unverified', 'preferred'])
        assert daemon.sent('unread', x_claude_code_session_id='fixture-cc')[0] == GPT
        assert daemon.sent('unread', content=REASONING, x_claude_code_session_id='fixture-cc')[0] == GPT
        daemon.refused(503, 'unread', content=REASONING)

        # A target that refuses the history has the last word.
        daemon.state['status'][other] = 400
        for client in clients.values():
            turn('tier', [other], status=400, **client)
        daemon.state['status'].clear()

        # Without consent, or off the route, the remembered target gets nothing.
        for status, changed in ((503, {'targets': ordered['targets']}),
                                (429, {'allow_paid': True, 'targets': ordered['targets'][:1]}),
                                (429, {'targets': ordered['targets'][:1], 'saving': ordered['targets'][1:], 'allow_paid': True}),
                                (200, {'allow_paid': True, 'targets': [*ordered['targets'][:1], sonnet]})):
            daemon.configure({'routes': {**routes, 'tier': changed}})
            for client in clients.values():
                # Another model of the first provider cannot read the history, so the last
                # route sends it to the first target for its limit error.
                turn('tier', [first] if status == 200 else [], status=status, **client)


def spending_protection(binary):
    """Cold, partial and stale reads never authorize an unpinned or unverified seat."""
    settings = consent('gpt', plain={'targets': targets('gpt')},
                       route_only={'targets': targets('gpt'), 'allow_paid': True},
                       connection_only={'targets': targets('gpt-paid')},
                       fallback={'targets': targets('claude', 'gpt')},
                       safe={'targets': targets('gpt', 'claude')})
    answers = {MERIDIAN: 'hang'}
    with router(binary, settings, answers) as daemon:
        for route in ('plain', 'route_only', 'connection_only'):
            daemon.refused(503, route)
        assert daemon.sent('paid', 'paid-start') == (GPT, None)
        assert daemon.sent('safe')[0] == CLAUDE
        daemon.state['status'][CLAUDE] = 503
        assert daemon.send('fallback')[::2] == (503, [(CLAUDE, None)])
        daemon.state['status'].clear()
        good = [profile(n, kind='chatgpt') for n in ('a', 'b')]
        exhausted = profile('grace', 1, 'chatgpt', creditsPolicy='immediately')
        answers[MERIDIAN] = {'profiles': [profile('grace', kind='chatgpt')]}
        daemon.start()
        daemon.ready('free', ['preferred'])
        assert daemon.sent('free', 'bound') == (GPT, 'grace')
        answers[MERIDIAN] = {'profiles': [exhausted, *good]}
        daemon.start()
        daemon.ready('plain', ['exhausted'])
        daemon.refused(429, 'plain')
        reread(daemon, settings, answers, {'profiles': good})
        daemon.refused(429, 'plain')
        daemon.refused(503, 'free', 'bound', 'continue')
        daemon.start()
        daemon.ready('free', ['profile_required'])
        daemon.refused(503, 'plain')
        for change in (dict(stale=True), dict(fetchedAt=int(time.time()*1000)-121000),
                       dict(error='unread'), dict(failure='unread'), dict(windows=windows(.1)[:1]),
                       dict(windows=windows(.1)[1:]), dict(windows=[])):
            answers[MERIDIAN] = {'profiles': [profile('grace', kind='chatgpt', **change)]}
            daemon.start()
            daemon.ready('paid', ['unknown_quota' if 'fetchedAt' not in change else 'stale_quota'])
            daemon.refused(503, 'plain')
            daemon.refused(503, 'free', 'bound', 'continue')
        answers[MERIDIAN] = {'profiles': [profile('grace', kind='chatgpt', creditsPolicy='never', windows=[])]}
        daemon.start()
        daemon.ready('plain', ['unknown_quota'])
        assert daemon.sent('free', 'bound', 'continue') == (GPT, 'grace')


def expired_during_probe(binary):
    """Meridian readiness can take longer than the remaining allowance window."""
    for route in ('free', 'saving'):
        settings = consent('gpt', saving={'mode': 'saving', 'targets': targets('gpt-paid'), 'allow_paid': True})
        answers = usage()
        answers[MERIDIAN] = {'profiles': [profile('grace', kind='chatgpt', windows=windows(.1, 1.5))]}
        with router(binary, settings, answers) as daemon:
            daemon.ready(route, ['preferred'])
            daemon.state['status'][GPT] = 502  # force verification on the next request
            assert daemon.send(route, 'first')[0] == 502
            daemon.state['status'].clear()
            daemon.state['probe_delay'] = 1.7
            daemon.refused(503, route, 'second')

    # Even on a warmed server, resolving auto requires another catalog read.
    settings = {'routes': {'warm': {'targets': targets('claude')},
                           'save': {'mode': 'saving', 'targets': [{'connection': 'claude', 'model': 'auto'}]}}}
    answers = {MERIDIAN: {'profiles': [profile('ada', windows=windows(.1, 1.5))]}}
    with router(binary, settings, answers) as daemon:
        daemon.ready('save', ['preferred'])
        daemon.sent('warm')
        daemon.state['probe_delay'] = 1.7
        daemon.refused(503, 'save', 'new')


def retired_budget(binary):
    """Removing and recreating the same route retires the old key reading."""
    settings = {'connections': {**CONNECTIONS, 'router': {**CONNECTIONS['router'], 'monthly_budget_usd': 20}},
                'routes': {'paid': {'allow_paid': True, 'targets': targets('claude', 'router')}}}
    answers = usage()
    with router(binary, settings, answers) as daemon, ThreadPoolExecutor(1) as pool:
        daemon.ready('paid', ['preferred', 'preferred'])
        daemon.state['status'][CLAUDE] = 503
        daemon.state['hold'][CLAUDE] = time.time() + 15
        pending = pool.submit(daemon.send, 'paid')
        try:
            while not daemon.state['posts']:
                assert not pending.done()
                time.sleep(.01)
            daemon.configure({'routes': {'local': {'targets': targets('claude')}}})
            time.sleep(2.5)
            answers[KEY] = key(None, None, usage_monthly=21)
            daemon.configure(settings)
            daemon.ready('paid', ['preferred', 'exhausted'])
        finally:
            daemon.state['hold'].clear()
        assert pending.result()[::2] == (503, [(CLAUDE, 'ada@example.test')])


def model_exhaustion(binary):
    """A missing family window cannot clear depletion or block other models."""
    settings = {'routes': {'code': {'targets': [{'connection': 'gpt', 'model': 'codex'}]},
                           'other': {'targets': targets('gpt')}}}
    seat = profile('grace', kind='chatgpt')
    seat['windows'].append(dict(windows(1)[0], type='seven_day_codex'))
    answers = {MERIDIAN: {'profiles': [seat]}}
    with router(binary, settings, answers) as daemon:
        daemon.ready('other', ['preferred'])
        daemon.refused(429, 'code')
        reread(daemon, settings, answers, {'profiles': [profile('grace', kind='chatgpt')]})
        daemon.refused(429, 'code')
        assert daemon.sent('other') == (GPT, 'grace')
        restored = profile('grace', kind='chatgpt')
        restored['windows'].append(dict(windows(.1)[0], type='seven_day_codex'))
        reread(daemon, settings, answers, {'profiles': [restored]})
        assert daemon.sent('code') == ('codex', 'grace')
        restored['windows'].append(dict(windows(1)[0], type='seven_day_gpt'))
        daemon.start()
        daemon.ready('other', ['exhausted'])
        daemon.refused(429, 'other')
        assert daemon.sent('code') == ('codex', 'grace')


def resolved_fallback(binary):
    """Meridian auto and its explicit model must never send the same turn twice."""
    pair = [{'connection': 'claude', 'model': model} for model in ('auto', CLAUDE)]
    routes = {mode + str(i): {'mode': mode, 'targets': order + targets('gpt')}
              for mode in ('default', 'intelligent')
              for i, order in enumerate((pair, pair[::-1]))}
    with router(binary, {'routes': routes}, usage()) as daemon:
        daemon.state['status'][CLAUDE] = 503
        for route in routes:
            daemon.ready(route, ['preferred'] * 3)
            status, _, calls = daemon.send(route, route)
            assert (status, [m for m, _ in calls]) == (200, [CLAUDE, GPT]), (route, calls)
            if routes[route]['mode'] == 'intelligent':
                assert daemon.sent(route, route, 'continue', content=REASONING)[0] == GPT


def unidentified_order(binary):
    """No session means configured order, even with tight allowance or a saving list."""
    modes = ('default', 'intelligent', 'spread', 'saving', 'pinned')
    routes = {mode: {'mode': mode, 'targets': targets('claude', 'gpt')} for mode in modes}
    routes['saving']['saving'] = targets('gpt')
    routes['pinned']['targets'] = targets('claude')
    with router(binary, {'routes': routes}, usage(claude=.99)) as daemon:
        daemon.ready('intelligent', ['weekly_reserve', 'preferred'])
        for mode in modes:
            for _ in range(2):
                assert daemon.sent(mode)[0] == CLAUDE
        assert daemon.sent('saving', 'identified')[0] == GPT
        daemon.state['status'][CLAUDE] = 503
        for mode in modes:
            status, _, calls = daemon.send(mode)
            expected = (503, [CLAUDE]) if mode == 'pinned' else (200, [CLAUDE, GPT])
            assert (status, [m for m, _ in calls]) == expected, mode


def saving_paid(binary):
    settings = consent('gpt', save={'mode': 'saving', 'targets': targets('gpt-paid'), 'allow_paid': True},
                       key={'mode': 'saving', 'targets': targets('router'), 'allow_paid': True})
    answers = usage()
    with router(binary, settings, answers) as daemon:
        daemon.ready('save', ['preferred'])
        daemon.ready('key', ['preferred'])
        assert daemon.sent('save', 'held')[0] == GPT
        assert daemon.sent('key', 'key')[0] == 'vendor/model'
        answers[MERIDIAN] = {'profiles': [profile('grace', 1, 'chatgpt', servingOnCredits=True)]}
        daemon.start()
        daemon.ready('save', ['included_allowance_used'])
        daemon.refused(503, 'save', 'new')
        assert daemon.sent('save', 'held', 'continue')[0] == GPT
        assert daemon.sent('save')[0] == GPT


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


def spent_allowance(binary):
    """An included-only target gets nothing without a reading that shows allowance left."""
    for name, path in (('cloud', OLLAMA), ('go', GO)):
        settings = consent(name)
        answers = usage()
        with router(binary, settings, answers) as daemon:
            for route in ('free', 'paid'):
                daemon.ready(route, ['preferred'])
                daemon.sent(route, f'held-{route}')

            answers[path] = usage(ollama=1, go=1)[path]
            daemon.start()
            daemon.ready('free', ['exhausted'])
            daemon.ready('paid', ['included_allowance_used'])
            daemon.refused(429, 'free', 'held-free', 'continue')
            daemon.refused(429, 'free', 'new')
            assert daemon.sent('paid', 'held-paid', 'continue')[0] == name

            answers[path] = {}
            daemon.start()
            daemon.ready('free', ['allowance_unverified'])
            daemon.ready('paid', ['unknown_quota'])
            daemon.refused(503, 'free', 'held-free', 'continue')
            assert daemon.sent('paid', 'held-paid', 'continue')[0] == name


def slow_first_target(binary):
    """A fallback needs a current reading when its turn comes, not when the request came."""
    settings = consent('cloud')
    for route in settings['routes'].values():
        route['targets'].insert(0, *targets('gpt'))
    settings['routes']['ordered'] = {**settings['routes']['free'], 'mode': 'default'}
    for args, allowed in ((('ordered',), False), (('free', 'new'), False), (('paid', 'new'), True)):
        answers = usage()
        reset = int(time.time()) + 6
        left = {'remaining_percent': 50, 'resets_at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(reset))}
        answers[OLLAMA] = {'included': {'session': left, 'weekly': left}}
        with router(binary, settings, answers) as daemon:
            daemon.state['status'][GPT] = 503
            daemon.state['hold'][GPT] = reset + .3
            daemon.ready(args[0], ['preferred', 'preferred'])
            status, data, posts = daemon.send(*args)
            assert status == (200 if allowed else 503), (args, status, data)
            assert [model for model, _ in posts] == [GPT] + ['cloud'] * allowed, (args, posts)


def revoke_before_fallback(binary):
    """A slow first attempt cannot carry withdrawn consent into a paid fallback."""
    settings = consent('gpt', included={'targets': targets('claude', 'cloud')})
    settings['routes']['paid']['targets'].insert(0, *targets('claude'))
    with router(binary, settings, usage(gpt=1)) as daemon, ThreadPoolExecutor(1) as pool:
        daemon.state['status'][CLAUDE] = 503
        for route, scope, name, field in [
                ('paid', 'routes', 'paid', 'allow_paid'),
                ('paid', 'connections', 'gpt-paid', 'allow_paid'),
                ('included', 'connections', 'cloud', 'included_only_confirmed')]:
            daemon.configure(settings)
            daemon.ready(route, ['preferred', 'preferred' if route == 'included' else 'included_allowance_used'])
            daemon.state['posts'].clear()
            daemon.state['hold'][CLAUDE] = time.time() + 5
            sending = pool.submit(daemon.send, route, name)
            try:
                while not daemon.state['posts']:
                    assert not sending.done()
                    time.sleep(.01)
                changed = json.loads(json.dumps(settings))
                changed[scope][name][field] = False
                daemon.configure(changed)
            finally:
                daemon.state['hold'].clear()
            status, _, calls = sending.result()
            assert (status, calls) == (503, [(CLAUDE, 'ada@example.test')]), (scope, status, calls)


def slow_first_seat(binary):
    """A fallback is judged by the seat that its request is pinned to."""
    settings = consent('gpt')
    routes = settings['routes']
    for name in ('free', 'paid'):
        routes[name]['targets'].insert(0, *targets('cloud'))
        routes[f'{name}-default'] = {**routes[name], 'mode': 'default'}
    answers = usage()
    with router(binary, settings, answers) as daemon, ThreadPoolExecutor(4) as pool:
        for route in routes:
            daemon.ready(route, ['preferred', 'preferred'])
        daemon.state['status']['cloud'] = 503
        daemon.state['hold']['cloud'] = time.time() + 25
        sending = {args: pool.submit(daemon.send, *args)
                   for args in (('free-default',), ('free', 'new'), ('paid-default',), ('paid', 'new-paid'))}
        try:
            while len(daemon.state['posts']) < len(sending):
                time.sleep(.02)
            # The sole seat is used up now and a second one is there. Without a route that
            # needs it the reading ends, so the next one comes at once.
            answers[MERIDIAN] = {'profiles': [profile('grace', 1, 'chatgpt', planSpent=True, creditsPolicy='reserve'),
                                              profile('hopper', kind='chatgpt', creditsPolicy='reserve')]}
            reads = daemon.state['gets'].count(MERIDIAN)
            while daemon.state['gets'].count(MERIDIAN) == reads:
                daemon.configure({**settings, 'routes': {'cloud': {'targets': targets('cloud')}}})
                time.sleep(2.5)
                daemon.configure(settings)
                time.sleep(2.5)
            daemon.ready('free', ['preferred', 'profile_required'])
        finally:
            daemon.state['hold'].clear()
        statuses = {args[0]: sent.result()[0] for args, sent in sending.items()}
        assert statuses == {'free-default': 503, 'free': 503, 'paid-default': 200, 'paid': 200}, statuses
        posts = [post for post in daemon.state['posts'] if post[0] == GPT]
        assert posts == [(GPT, 'grace')] * 2, posts


def slow_first_budget(binary):
    """A failed refresh invalidates the budget before a pending fallback can use it."""
    connections = {**CONNECTIONS, 'router': {**CONNECTIONS['router'], 'monthly_budget_usd': 20},
                   'small': {**CONNECTIONS['router'], 'monthly_budget_usd': 5}}
    routes = {'ordered': {'allow_paid': True, 'targets': targets('gpt', 'router')},
              'spent': {'allow_paid': True, 'targets': [{'connection': 'small', 'model': 'vendor/model'}]}}
    answers = usage()
    with router(binary, {'connections': connections, 'routes': routes}, answers) as daemon:
        daemon.ready('ordered', ['preferred', 'preferred'])
        daemon.ready('spent', ['exhausted'])
        answers[KEY] = {}
        daemon.state['status'][GPT] = 503
        assert [model for model, _ in daemon.send('ordered')[2]] == [GPT, 'vendor/model']
        time.sleep(24)
        daemon.ready('ordered', ['preferred', 'preferred'])
        daemon.state['hold'][GPT] = time.time() + 9
        status, data, posts = daemon.send('ordered')
        assert (status, [model for model, _ in posts]) == (503, [GPT]), (status, data, posts)
        # Neither budget can be verified now.
        daemon.ready('spent', ['budget_unverified'])
        daemon.refused(503, 'spent')


def bind_then_revoke(daemon, settings):
    # Reproduce an existing unpinned binding, then withdraw consent.
    daemon.configure({**settings, 'connections': {**settings['connections'], 'gpt': PAID['gpt-paid']},
                      'routes': {**settings['routes'], 'free': {**settings['routes']['free'], 'allow_paid': True}}})
    for route in ('free', 'paid'):
        daemon.ready(route, ['unknown_quota'])
        assert daemon.sent(route, f'held-{route}') == (GPT, None)
    daemon.configure(settings)
    daemon.refused(503, 'free', 'held-free', 'continue')


def untied_sessions(binary):
    """A session bound before its profile was known still may not spend."""
    settings = consent('gpt', ordered={'targets': targets('gpt')})
    answers = usage()
    del answers[MERIDIAN]
    spent = lambda name, policy: profile(name, 1, 'chatgpt', creditsPolicy=policy, planSpent=True, servingOnCredits=False)
    fresh = lambda name: profile(name, kind='chatgpt')
    unread = profile('hopper', kind='chatgpt', stale=True)
    with router(binary, settings, answers) as daemon:
        bind_then_revoke(daemon, settings)

        # Meridian picks the seat, so only what holds for all of them counts.
        for seats, spends in (([spent('grace', 'reserve'), fresh('hopper')], False),
                              ([spent('grace', 'reserve'), unread], False),
                              ([spent('grace', 'never'), spent('hopper', 'never')], False),
                              ([spent('grace', 'never'), spent('hopper', 'reserve')], True)):
            answers[MERIDIAN] = {'profiles': seats}
            daemon.start()
            daemon.ready('free', ['profile_required'])
            daemon.ready('ordered', ['exhausted' if spends else 'allowance_unverified'])
            for args in (('free', 'held-free', 'continue'), ('ordered',)):
                daemon.refused(429 if spends else 503, *args)
            assert daemon.sent('paid', 'held-paid', 'continue') == (GPT, None)

        answers[MERIDIAN] = {'profiles': [profile('grace', .5, 'chatgpt', servingOnCredits=True)]}
        daemon.start()
        daemon.ready('free', ['exhausted'])
        daemon.refused(429, 'free', 'held-free', 'continue')
        assert daemon.sent('paid', 'held-paid', 'continue') == (GPT, 'grace')

        # From now on the session belongs to the profile, also beside another one.
        answers[MERIDIAN] = {'profiles': [fresh('grace')]}
        daemon.start()
        daemon.ready('free', ['preferred'])
        assert daemon.sent('free', 'held-free', 'continue') == (GPT, 'grace')
        answers[MERIDIAN] = {'profiles': [fresh('hopper'), fresh('grace')]}
        daemon.start()
        daemon.ready('free', ['profile_required'])
        for route in ('free', 'paid'):
            assert daemon.sent(route, f'held-{route}', 'continue') == (GPT, 'grace')


def spent_seat_stays_first(binary):
    """Meridian keeps a used-up seat first if it may spend at once, whatever other seats have left."""
    settings = consent('gpt', new={'targets': targets('gpt')},
                       **{'new-paid': {'allow_paid': True, 'targets': targets('gpt-paid')}})
    healthy = profile('hopper', kind='chatgpt', creditsPolicy='immediately')
    answers = usage()
    del answers[MERIDIAN]
    with router(binary, settings, answers) as daemon:
        bind_then_revoke(daemon, settings)
        free = (('new', 'fresh'), ('new',), ('free', 'held-free', 'continue'))
        for fields, spends in (({'creditsPolicy': 'reserve'}, False), ({'creditsPolicy': 'never'}, False),
                               ({}, True), ({'creditsPolicy': None}, True), ({'creditsPolicy': 'fixture'}, True),
                               ({'creditsPolicy': 'immediately'}, True)):
            answers[MERIDIAN] = {'profiles': [profile('grace', 1, 'chatgpt', planSpent=True, **fields), healthy]}
            daemon.start()
            daemon.ready('new', ['exhausted' if spends else 'allowance_unverified'])
            for args in free:
                if not spends:
                    daemon.refused(503, *args)
                    continue
                status, data, posts = daemon.send(*args)
                assert (status, posts) == (429, []), (fields, args, status, data, posts)
                message = data['error']['message']
                assert '`profile`' in message and 'paid use' in message, message
                assert 'grace' not in message and 'hopper' not in message, message
            # Consent on both levels covers it.
            for args in (('new-paid', 'fresh-paid'), ('paid', 'held-paid', 'continue')):
                assert daemon.sent(*args) == (GPT, None), fields

        # So does the profile of the other seat, for the running session too.
        settings['connections']['gpt'] = {**CONNECTIONS['gpt'], 'profile': 'hopper'}
        daemon.configure(settings)
        daemon.ready('new', ['preferred'])
        for args in free:
            assert daemon.sent(*args) == (GPT, 'hopper')


def spent_plan(binary):
    """A spent ChatGPT plan goes on with credits, unless the seat's policy forbids it."""
    settings = consent('gpt', first={'targets': targets('gpt', 'claude')},
                       claude={'targets': targets('claude', 'gpt')})
    answers = usage()
    ada, grace = answers[MERIDIAN]['profiles']
    with router(binary, settings, answers) as daemon:
        for route in ('free', 'paid'):
            daemon.ready(route, ['preferred'])
            daemon.sent(route, f'held-{route}')
        for used, fields in ((1, {}), (1, {'creditsPolicy': 'reserve'}), (1, {'creditsPolicy': 'immediately'}),
                             (1, {'creditsPolicy': 'fixture'}), (.1, {'planSpent': True, 'creditsPolicy': 'reserve'})):
            answers[MERIDIAN] = {'profiles': [ada, profile('grace', used, 'chatgpt', servingOnCredits=False, **fields)]}
            daemon.start()
            daemon.ready('free', ['exhausted'])
            daemon.ready('paid', ['included_allowance_used'])
            daemon.refused(429, 'free', 'held-free', 'continue')
            daemon.refused(429, 'free', 'new')
            # History that cannot move goes to the first target, or nowhere.
            daemon.ready('first', ['exhausted', 'preferred'])
            daemon.refused(429, 'first', content=REASONING)
            assert daemon.sent('first')[0] == CLAUDE
            assert daemon.sent('paid', 'held-paid', 'continue') == (GPT, 'grace')
        # These cannot spend, so the provider answers with its own limit error.
        answers[MERIDIAN] = {'profiles': [ada, profile('grace', 1, 'chatgpt', planSpent=True, creditsPolicy='never')]}
        daemon.start()
        daemon.ready('first', ['exhausted', 'preferred'])
        assert daemon.sent('free', 'held-free', 'continue') == (GPT, 'grace')
        assert daemon.sent('first', content=REASONING) == (GPT, 'grace')
        daemon.refused(429, 'free', 'new')
        answers[MERIDIAN] = {'profiles': [profile('ada@example.test', 1), grace]}
        daemon.start()
        daemon.ready('claude', ['exhausted', 'preferred'])
        assert daemon.sent('claude', content=REASONING) == (CLAUDE, 'ada@example.test')


def reread(daemon, settings, answers, seats):
    """Have the running server read Meridian again, which it does at once for a new route."""
    answers[MERIDIAN] = seats
    reads = daemon.state['gets'].count(MERIDIAN)
    daemon.configure({**settings, 'routes': {'cloud': {'targets': targets('cloud')}}})
    time.sleep(2.5)
    daemon.configure(settings)
    for _ in range(300):
        if daemon.state['gets'].count(MERIDIAN) > reads:
            break
        time.sleep(.025)
    else:
        raise AssertionError('Meridian was not read again')
    time.sleep(.2)


def spent_plan_stays_spent(binary):
    """A read that shows nothing does not make a used-up plan usable again."""
    settings = consent('gpt', plain={'targets': targets('gpt')})
    seat = lambda used=.1, **fields: {'profiles': [profile('grace', used, 'chatgpt', **fields)]}
    several = lambda used, **fields: {'profiles': [
        profile(name, used, 'chatgpt', creditsPolicy='reserve', **fields) for name in ('grace', 'hopper')]}
    refused = (('plain',), ('free', 'held-free', 'continue'))
    paid = ('paid', 'held-paid', 'continue')
    answers = usage()
    with router(binary, settings, answers) as daemon:
        for route in ('free', 'paid'):
            daemon.ready(route, ['preferred'])
            daemon.sent(route, f'held-{route}')
        for used_up, unread in ((seat(1), seat(stale=True)), (seat(servingOnCredits=True), seat(error='fixture')),
                                (seat(planSpent=True), {}), (several(1), several(.1, stale=True))):
            one = len(used_up['profiles']) == 1
            reread(daemon, settings, answers, used_up)
            daemon.ready('plain', ['exhausted'])
            for args in refused:
                daemon.refused(429, *args)
            reread(daemon, settings, answers, unread)
            daemon.ready('plain', ['exhausted'])
            daemon.refused(429, 'plain')
            # Without any read since the restart of the reads, a session waits for its profile.
            daemon.refused(429 if unread else 503, 'free', 'held-free', 'continue')
            if unread:
                assert daemon.sent(*paid)[0] == GPT
            # What the user sees is that nothing is known.
            [row] = [row for row in daemon.request('GET', '/internal/quota')[1]['connections'] if row['connection'] == 'gpt']
            assert row['state'] == 'unknown', row
            reread(daemon, settings, answers, seat() if one else several(.1))
            daemon.ready('plain', ['preferred' if one else 'allowance_unverified'])
            if one:
                assert daemon.sent('plain')[0] == GPT
            else:
                daemon.refused(503, 'plain')
            for args in (refused[1], paid):
                assert daemon.sent(*args)[0] == GPT
        # A seat that never uses credits is only limited by Meridian.
        reread(daemon, settings, answers, seat(1, creditsPolicy='never'))
        daemon.ready('plain', ['exhausted'])
        reread(daemon, settings, answers, seat(windows=[], creditsPolicy='never'))
        daemon.ready('plain', ['unknown_quota'])
        assert daemon.sent('plain')[0] == GPT


def settings_test(binary):
    """`rproxy settings test` works where a session identity is needed, and leaves none behind."""
    modes = ('default', 'intelligent', 'spread', 'saving')
    routes = {mode: {'mode': mode, 'targets': targets('go')} for mode in modes}
    routes['cloud'] = {'targets': targets('cloud')}
    with router(binary, {'routes': routes}, usage()) as daemon:
        daemon.ready('saving', ['preferred'])
        daemon.ready('cloud', ['preferred'])
        events = ({'type': 'response.output_text.delta', 'delta': 'OK'}, {'type': 'response.completed'},
                  {'type': 'content_block_delta', 'delta': {'text': 'OK'}}, {'type': 'message_stop'})
        for prefix, split in (('/inference/go/openai/v1/responses', events[:2]), ('/inference/go/anthropic/v1/messages', events[2:]),
                              ('/v1/responses', events[:2]), ('/v1/messages', events[2:])):
            stream = ''.join(f'data: {json.dumps(event)}\n\n' for event in split).encode()
            daemon.state.setdefault('streams', {})[prefix] = stream
        sessions = daemon.state['sessions'] = []
        output = ''
        for route in (*modes, 'default', 'cloud'):
            result = subprocess.run([binary, 'settings', 'test', route], text=True, capture_output=True, timeout=30,
                                    env={**daemon.env(), 'PROXY_ADDR': f'127.0.0.1:{daemon.port}'})
            assert result.returncode == 0, (route, result.stdout, result.stderr)
            output += result.stdout + result.stderr
        # Ollama has no use for one.
        assert sessions.pop() is None and len(set(sessions)) == len(modes) + 1 and None not in sessions, sessions
        store = daemon.home / 'rproxy/session-routes.json'
        output += daemon.log.read_text() + (store.read_text() if store.exists() else '')
        assert not any(session in output for session in sessions), output
        assert not store.exists() or daemon.entries() == [], store.read_text()


def odd_profiles(binary):
    """A profile with an unusable ID counts, and leaves the readings of the others alone."""
    routes = {'gpt': {'mode': 'intelligent', 'targets': targets('gpt')},
              'claude': {'mode': 'intelligent', 'targets': targets('claude')}}
    work = {**CONNECTIONS, 'gpt': {**CONNECTIONS['gpt'], 'profile': 'grace'}}
    odd = profile('gra\nce', kind='chatgpt', creditsPolicy='never')
    grace = profile('grace', kind='chatgpt', creditsPolicy='never')
    padded = profile(' grace ', kind='chatgpt')
    for seats, reason, pinned in (([padded], 'allowance_unverified', 'allowance_unverified'),
                                  ([odd], 'allowance_unverified', 'allowance_unverified'),
                                  ([odd, grace], 'profile_required', 'preferred'),
                                  ([grace, grace], 'allowance_unverified', 'allowance_unverified')):
        answers = usage()
        answers[MERIDIAN]['profiles'] = [*seats, profile('ada@example.test')]
        with router(binary, {'routes': routes}, answers) as daemon:
            daemon.ready('claude', ['preferred'])
            daemon.ready('gpt', [reason])
            daemon.refused(503, 'gpt', 'one')
            daemon.configure({'connections': work, 'routes': routes})
            daemon.ready('gpt', [pinned])
            if pinned == 'preferred':
                assert daemon.sent('gpt', 'two') == (GPT, 'grace')
            else:
                daemon.refused(503, 'gpt', 'two')
            result, output = daemon.verify('gpt')
            assert 'gra' not in output and bool(result['windows']) == (pinned == 'preferred'), output


def unread_claude(binary):
    """Meridian lists no Claude entry while its default profile has no reading."""
    routes = {'smart': {'mode': 'intelligent', 'targets': targets('claude')}, 'gpt': {'targets': targets('gpt')}}
    answers = usage()
    ada, grace = answers[MERIDIAN]['profiles']
    with router(binary, {'routes': routes}, answers) as daemon:
        daemon.ready('smart', ['preferred'])
        assert daemon.sent('smart', 'held') == (CLAUDE, 'ada@example.test')
        answers[MERIDIAN] = {'profiles': [grace]}
        daemon.start()
        daemon.ready('gpt', ['preferred'])
        daemon.refused(503, 'smart', 'held', 'continue')
        answers[MERIDIAN] = {'profiles': [ada, grace]}
        daemon.start()
        daemon.ready('smart', ['preferred'])
        assert daemon.sent('smart', 'held', 'continue') == (CLAUDE, 'ada@example.test')
        # With another Claude profile in its place, the account is gone.
        answers[MERIDIAN] = {'profiles': [profile('work'), grace]}
        daemon.start()
        daemon.ready('smart', ['preferred'])
        daemon.refused(409, 'smart', 'held', 'continue')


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
    scenarios = (
        spending_protection, expired_during_probe, retired_budget, model_exhaustion, resolved_fallback,
        unidentified_order, saving_paid, nearly_empty, profiles, sessions, old_meridian, malformed,
        slow_reads, budgets, immovable_history, remembered_target, credits, spent_allowance,
        slow_first_target, revoke_before_fallback, slow_first_seat, untied_sessions, spent_seat_stays_first,
        spent_plan, spent_plan_stays_spent, odd_profiles, settings_test, unread_claude, passed_reset,
        reads_only_what_routes_use, verify,
    )
    chosen = sys.argv[2:]
    with ThreadPoolExecutor(1) as pool:
        # This one mostly waits, so it runs beside the others.
        if not chosen or 'slow_first_budget' in chosen:
            waiting = pool.submit(slow_first_budget, program)
        else:
            waiting = None
        for scenario in scenarios:
            if not chosen or scenario.__name__ in chosen:
                scenario(program)
        if waiting:
            waiting.result()
    print('live usage fixtures passed')
