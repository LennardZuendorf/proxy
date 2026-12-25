"""Commands that edit connections, routes, targets and modes: python3 tests/integration/config_cli.py target/debug/rproxy.

Temporary config directories, loopback servers and synthetic credentials only."""
import contextlib
import json
import os
import pty
import re
import select
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from live_usage import CLAUDE, GPT, KEY, MERIDIAN, key, profile, router, usage

# The example in the design, written by hand.
EXAMPLE = {
    'version': 1,
    'mode': 'default',
    'connections': {
        'claude': {'provider': 'meridian', 'profile': 'work'},
        'gpt': {'provider': 'meridian', 'profile': 'chatgpt-seat'},
        'router': {'provider': 'openrouter', 'allow_paid': True, 'monthly_budget_usd': 20},
    },
    'routes': {
        'genius': {
            'mode': 'spread',
            'allow_paid': True,
            'targets': [
                {'connection': 'claude', 'model': 'opus', 'weight': 3},
                {'connection': 'router', 'model': 'vendor/model', 'weight': 1, 'reserve': 20},
            ],
        },
        'smart': {'targets': []},
    },
}
VERSIONS_GUIDE = Path(__file__).resolve().parents[2] / 'docs/versions.md'
OLD = {'aliases': {'genius': {'primary': {'provider': 'meridian', 'model': 'opus'}}}}
NEW_SESSIONS = 'Changes apply to new sessions.'
NEXT_REQUEST = 'Changes apply on the next request of unbound `default` sessions. Bound sessions keep their target if it remains available.'
BOTH = 'Changes apply on the next request of unbound `default` sessions and to new sessions on other routes.'


class Cli:
    def __init__(self, binary, home, settings=None):
        self.binary = binary
        self.path = Path(home) / 'rproxy/settings.json'
        # No provider key: nothing here may reach a provider. Port 9 answers nothing.
        self.env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'XDG_CONFIG_HOME': str(home),
                    'PROXY_ADDR': '127.0.0.1:9', 'MERIDIAN_ADDR': '127.0.0.1:9',
                    'RPROXY_QUOTA_TEST_BASE_URL': 'http://127.0.0.1:9'}
        if settings is not None:
            self.write(settings)

    def write(self, settings):
        self.path.parent.mkdir(exist_ok=True)
        self.path.write_text(json.dumps(settings))

    def saved(self):
        return json.loads(self.path.read_text())

    def bytes(self):
        return self.path.read_bytes() if self.path.exists() else None

    def ok(self, *args, **env):
        result = self.result(*args, **env)
        assert result.returncode == 0 and result.stderr == '', (args, result)
        return result.stdout

    def json(self, *args):
        return json.loads(self.ok(*args, '--json'))

    def fails(self, *args, **env):
        """The command fails and leaves the file alone. Returns what it says on stderr."""
        before = self.bytes()
        result = self.result(*args, **env)
        assert result.returncode == 1 and result.stderr.startswith('Error: '), (args, result)
        assert self.bytes() == before, args
        self.stdout = result.stdout
        return result.stderr

    def result(self, *args, **env):
        result = subprocess.run([self.binary, *args], env={**self.env, **env}, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=30)
        assert 'panicked' not in result.stderr and 'fixture-' not in result.stdout + result.stderr, (args, result)
        return result

    def terminal(self, args, steps):
        """Run in a terminal. Each step waits for a text, then types the answer, which may
        be a function to call first. Returns the exit code and the output."""
        master, slave = pty.openpty()
        process = subprocess.Popen([self.binary, *args], env=self.env, stdin=slave, stdout=slave, stderr=slave)
        os.close(slave)
        output, steps, deadline = b'', list(steps), time.monotonic() + 20
        try:
            while time.monotonic() < deadline:
                if steps and steps[0][0].encode() in output:
                    answer = steps.pop(0)[1]
                    answer = answer() if callable(answer) else answer
                    os.write(master, answer.encode() + b'\n')
                if select.select([master], [], [], .05)[0]:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError:
                        break
                    if not chunk:
                        break
                    output += chunk
                elif process.poll() is not None:
                    break
            assert not steps, (steps, output)
            return process.wait(timeout=5), output.decode()
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            os.close(master)


@contextlib.contextmanager
def cli(binary, settings=None):
    with tempfile.TemporaryDirectory() as home:
        yield Cli(binary, home, settings)


def full(settings):
    """The settings with the default weight written out."""
    for route in settings['routes'].values():
        for target in route['targets']:
            target.setdefault('weight', 1)
    return settings


def example(binary):
    """Commands write what a user would write by hand."""
    with cli(binary) as c:
        c.ok('connection', 'add', 'claude', 'meridian', '--profile', 'work')
        c.ok('connection', 'add', 'gpt', 'meridian', '--profile', 'chatgpt-seat')
        c.ok('connection', 'add', 'router', 'openrouter', '--allow-paid', '--confirm-paid', '--monthly-budget-usd', '20')
        c.ok('route', 'set', 'genius', '--mode', 'spread', '--allow-paid', '--confirm-paid')
        c.ok('route', 'target', 'add', 'genius', 'router/vendor/model', '--reserve', '20')
        output = c.ok('route', 'target', 'add', 'genius', 'claude/opus', '--weight', '3', '--at', '1')
        assert NEW_SESSIONS in output, output
        c.ok('route', 'remove', 'responsive')
        c.ok('route', 'remove', 'efficient')
        assert full(c.saved()) == full(json.loads(json.dumps(EXAMPLE)))
        # A command that changes nothing does not rewrite the file.
        before = c.path.stat()
        assert 'No changes' in c.ok('mode', 'default')
        assert c.path.stat().st_ino == before.st_ino


def when_changes_apply(binary):
    """A `default` route is walked anew for every request, the others bind sessions."""
    connections = {name: {'provider': 'meridian'} for name in ('default', 'bound', 'both', 'unused')}
    on = lambda *names: [{'connection': name, 'model': 'opus'} for name in names]
    settings = {'version': 1, 'connections': connections, 'routes': {
        'smart': {'targets': on('default', 'both')}, 'genius': {'mode': 'spread', 'targets': on('bound', 'both')},
        'efficient': {'mode': 'saving', 'targets': on('bound')}}}
    for args, expected in (
            (('route', 'target', 'add', 'smart', 'default/haiku'), NEXT_REQUEST),
            (('route', 'target', 'add', 'genius', 'bound/haiku'), NEW_SESSIONS),
            # The mode after the change counts.
            (('route', 'set', 'genius', '--mode', 'default'), NEXT_REQUEST),
            (('route', 'set', 'smart', '--mode', 'intelligent'), NEW_SESSIONS),
            (('connection', 'set', 'default', '--profile', 'work'), NEXT_REQUEST),
            (('connection', 'set', 'bound', '--profile', 'work'), NEW_SESSIONS),
            (('connection', 'set', 'both', '--profile', 'work'), BOTH),
            (('connection', 'set', 'unused', '--profile', 'work'), None),
            (('mode', 'spread'), NEW_SESSIONS)):
        with cli(binary, settings) as c:
            for flags in (['--dry-run'], []):
                output = c.ok(*args, *flags)
                seen = [line for line in output.splitlines() if line.startswith('Changes apply')]
                assert seen == ([expected] if expected else []), (args, output)


def guide_example(binary):
    """The versions guide's settings and shell examples create the same configuration."""
    blocks = re.findall(r'^```(\w+)\n(.*?)^```$', VERSIONS_GUIDE.read_text(), re.M | re.S)
    found = [i for i, (kind, text) in enumerate(blocks) if kind == 'json' and '"version"' in text]
    assert len(found) == 1, f'expected one settings example in {VERSIONS_GUIDE}, found {len(found)}'
    text = blocks[found[0]][1]
    with cli(binary) as c:
        path = c.path.parent.parent / 'example.json'
        path.write_text(text)
        c.ok('settings', 'validate', str(path))
        checked = c.json('settings', 'validate', str(path))
        assert (checked['valid'], checked['format']) == (True, 1), checked
        kind, commands = blocks[found[0] + 1]
        assert kind == 'sh', (kind, commands)
        for line in commands.splitlines():
            program, *args = shlex.split(line, comments=True)
            assert program == 'rproxy', line
            code, output = c.terminal(args, [('[y/N]', 'y')] if '--allow-paid' in args else [])
            assert code == 0, (line, output)
        assert full(c.saved()) == full(json.loads(text))


def targets(binary):
    with cli(binary, EXAMPLE) as c:
        def models():
            return [f"{t['connection']}/{t['model']}" for t in c.saved()['routes']['genius']['targets']]
        # Only the first slash separates, because OpenRouter IDs contain slashes.
        c.ok('route', 'target', 'add', 'genius', 'router/vendor/model:free', '--effort', 'high')
        assert c.saved()['routes']['genius']['targets'][2] == {
            'connection': 'router', 'model': 'vendor/model:free', 'effort': 'high'}
        first, second, third = 'claude/opus', 'router/vendor/model', 'router/vendor/model:free'
        original = c.saved()['routes']['genius']['targets']
        c.ok('route', 'target', 'move', 'genius', '3', '1')
        assert models() == [third, first, second]
        c.ok('route', 'target', 'move', 'genius', '1', '3')
        # Moving keeps the fields of every target.
        assert c.saved()['routes']['genius']['targets'] == original
        shown = c.ok('route', 'show', 'genius')
        for number, name in enumerate((first, second, third), 1):
            assert any(line.split()[:2] == [f'{number}.', name] for line in shown.splitlines()), shown
        for args, message in [
            (('remove', 'genius', '0'), 'from 1 to 3'), (('remove', 'genius', '4'), 'from 1 to 3'),
            (('remove', 'genius', 'x'), 'from 1 to 3'), (('remove', 'genius', '-1'), 'from 1 to 3'),
            (('move', 'genius', '1', '4'), 'from 1 to 3'), (('move', 'genius', '4', '1'), 'from 1 to 3'),
            (('move', 'genius', '1', '0'), 'from 1 to 3'),
            (('add', 'genius', 'claude/haiku', '--at', '5'), 'from 1 to 4'),
            (('add', 'genius', 'claude/haiku', '--at', '0'), 'from 1 to 4'),
            (('add', 'genius', 'claude/haiku', '--weight', '0'), 'routes.genius.targets[3].weight: must be from 1 to 100'),
            (('add', 'genius', 'claude/haiku', '--weight', 'x'), '--weight'),
            (('add', 'genius', 'claude/haiku', '--reserve', 'NaN'), 'routes.genius.targets[3].reserve'),
            (('add', 'genius', 'claude/opus'), 'routes.genius.targets[3]: duplicate of targets[0]'),
            (('add', 'genius', 'claude'), 'CONNECTION/MODEL'), (('add', 'genius', 'claude/'), 'routes.genius.targets[3].model'),
            (('add', 'genius', 'meridian/opus'), 'rproxy connection add'),
            (('add', 'nothing', 'claude/opus'), 'rproxy route set nothing --target'),
            (('remove', 'nothing', '1'), 'rproxy route list'),
        ]:
            assert message in c.fails('route', 'target', *args), (args, message)
        c.ok('route', 'target', 'remove', 'genius', '2')
        c.ok('route', 'target', 'remove', 'genius', '2')
        assert models() == [first]
        assert 'rproxy route remove genius' in c.fails('route', 'target', 'remove', 'genius', '1')

        # The saving list takes the same commands.
        c.ok('route', 'target', 'add', 'genius', 'claude/haiku', '--saving', '--reserve', '30')
        c.ok('route', 'target', 'add', 'genius', 'claude/sonnet', '--saving', '--at', '1')
        c.ok('route', 'target', 'move', 'genius', '1', '2', '--saving')
        assert c.saved()['routes']['genius']['saving'] == [
            {'connection': 'claude', 'model': 'haiku', 'reserve': 30}, {'connection': 'claude', 'model': 'sonnet'}]
        assert models() == [first]
        c.ok('route', 'target', 'remove', 'genius', '1', '--saving')
        c.ok('route', 'target', 'remove', 'genius', '1', '--saving')
        assert 'saving' not in c.saved()['routes']['genius']


def edit_target(binary):
    with cli(binary) as c:
        c.ok('connection', 'add', 'm', 'meridian')
        c.ok('route', 'set', 'only', '--target', 'm/fable', '--saving-reserve', '25')
        command = ('route', 'target', 'set', 'only', '1')
        assert 'duplicate' in c.fails('route', 'target', 'add', 'only', 'm/fable', '--reserve', '20')
        assert 'last target' in c.fails('route', 'target', 'remove', 'only', '1')
        before = c.bytes()
        preview = c.ok(*command, '--reserve', '20', '--dry-run')
        assert c.bytes() == before and '"reserve": 20' in preview and NEXT_REQUEST in preview
        assert 'no targets' in c.fails(*command, '--saving', '--reserve', '10')
        c.ok('route', 'target', 'add', 'only', 'm/opus', '--saving')
        for field, flags in [('targets', []), ('saving', ['--saving'])]:
            edit = (*command, *flags)
            route = c.saved()['routes']['only']
            original = route[field][0]
            c.ok(*edit, '--weight', '7', '--effort', 'high')
            c.ok(*edit, '--reserve', '12.5')
            target = {**original, 'weight': 7, 'effort': 'high', 'reserve': 12.5}
            assert c.saved()['routes']['only'] == {**route, field: [target]}
            assert c.json('route', 'show', 'only')['route'][field] == [target]
            assert 'weight 7, reserve 12.5%, effort high' in c.ok('route', 'show', 'only')
            for args, message in [((), 'flag'), (('--dry-run',), 'flag'), (('--at', '1'), '--at'),
                                  (('--weight', '101'), f'{field}[0].weight'), (('--effort', 'two words'), f'{field}[0].effort'),
                                  (('--reserve', 'NaN', '--dry-run'), f'{field}[0].reserve'),
                                  (('--reserve', '-1'), f'{field}[0].reserve'), (('--weight', '2', '--weight', '3'), 'twice')]:
                assert message in c.fails(*edit, *args)
            before = c.bytes()
            clear = (*edit, '--reserve', 'none', '--effort', 'none', '--weight', '1')
            assert 'nothing was changed' in c.ok(*clear, '--dry-run') and c.bytes() == before
            c.ok(*clear)
            assert c.saved()['routes']['only'] == route
        assert 'from 1 to 1' in c.fails('route', 'target', 'set', 'only', '2', '--weight', '2')
        c.ok('route', 'target', 'add', 'only', 'm/fable', '--effort', 'low')
        assert 'duplicate' in c.fails('route', 'target', 'set', 'only', '2', '--effort', 'none')


def connections(binary):
    with cli(binary, EXAMPLE) as c:
        c.ok('connection', 'add', 'cloud', 'ollama-cloud', '--key-env', 'CLOUD_KEY', '--quota-group', 'team',
             '--included-only-confirmed')
        cloud = {'provider': 'ollama-cloud', 'key_env': 'CLOUD_KEY', 'quota_group': 'team', 'included_only_confirmed': True}
        assert c.saved()['connections'] == {**EXAMPLE['connections'], 'cloud': cloud}
        # Only what is named changes, and `none` removes a value.
        c.ok('connection', 'set', 'cloud', '--key-env', 'none', '--no-included-only-confirmed')
        c.ok('connection', 'set', 'router', '--monthly-budget-usd', '7.5')
        c.ok('connection', 'set', 'claude', '--profile', 'home')
        expected = {'claude': {'provider': 'meridian', 'profile': 'home'}, 'gpt': EXAMPLE['connections']['gpt'],
                    'router': {'provider': 'openrouter', 'allow_paid': True, 'monthly_budget_usd': 7.5},
                    'cloud': {'provider': 'ollama-cloud', 'quota_group': 'team'}}
        assert c.saved()['connections'] == expected
        c.ok('connection', 'set', 'router', '--monthly-budget-usd', 'none')
        del expected['router']['monthly_budget_usd']
        assert (c.saved()['connections'], full(c.saved())['routes']) == (expected, EXAMPLE['routes'])

        for args, message in [
            (('add', 'claude', 'meridian'), 'rproxy connection set claude'),
            (('add', 'bad/name', 'meridian'), 'connections: invalid name'),
            (('add', 'new', 'nothing'), 'opencode-go'), (('add', 'new'), 'Usage'),
            (('add', 'new', 'meridian', '--monthly-budget-usd', '5'), 'connections.new.monthly_budget_usd: only openrouter'),
            (('set', 'router', '--monthly-budget-usd', '0'), 'connections.router.monthly_budget_usd: must be greater than 0'),
            (('set', 'router', '--monthly-budget-usd', 'inf'), 'connections.router.monthly_budget_usd'),
            (('set', 'router', '--profile', 'x'), 'connections.router.profile'),
            (('set', 'router'), 'flag'), (('set', 'nothing', '--profile', 'x'), 'rproxy connection list'),
            (('set', 'router', '--no-allow-paid', '--allow-paid'), '--no-allow-paid'),
            (('set', 'router', '--confirm-paid'), '--allow-paid'),
            (('set', 'claude', '--profile'), '--profile'),
            (('set', 'claude', '--profile', 'a', '--profile', 'b'), '--profile'),
            (('remove', 'nothing'), 'rproxy connection list'), (('nothing',), 'Usage'), ((), 'Usage'),
        ]:
            assert message in c.fails('connection', *args), (args, message)


        # A connection that a list of a route names cannot go.
        c.ok('route', 'set', 'fast', '--target', 'claude/haiku')
        c.ok('route', 'target', 'add', 'smart', 'cloud/m')
        c.ok('route', 'target', 'add', 'fast', 'claude/sonnet', '--saving')
        error = c.fails('connection', 'remove', 'claude')
        assert 'fast' in error and 'genius' in error and 'smart' not in error, error
        c.ok('connection', 'remove', 'gpt')
        assert set(c.saved()['connections']) == {'claude', 'router', 'cloud'}


# Synthetic, in the two forms that count as a key: a known prefix, and one long random word.
KEYS = ('sk-or-v1-SYNTHETIC', 'SYNTHETIC0a1b2c3d4e5f6a7b8c9d0e1f')


def typed_keys(binary):
    """A key is neither saved nor repeated, wherever a command takes a word."""
    with cli(binary, EXAMPLE) as c:
        for secret in KEYS:
            for args in [('connection', 'set', 'router', '--key-env', secret), ('connection', 'add', 'new', 'openrouter', '--key-env', secret),
                         ('connection', 'set', 'claude', '--profile', secret), ('connection', 'add', 'new', 'meridian', '--profile', secret),
                         ('connection', 'set', 'router', '--quota-group', secret),
                         ('connection', 'set', 'router', '--api-key', secret), ('connection', 'set', 'router', '--api-key=' + secret),
                         ('connection', 'set', 'router', '--' + secret), ('connection', 'set', 'router', '-' + secret),
                         ('connection', 'add', 'new', 'openrouter', secret), ('connection', 'add', 'new', secret),
                         ('connection', 'add', secret, 'openrouter'), ('connection', 'set', secret, '--allow-paid'),
                         ('connection', 'remove', secret), ('connection', 'set', 'router', '--monthly-budget-usd', secret),
                         ('route', 'set', secret, '--target', 'claude/opus'), ('route', 'set', secret, '--mode', 'spread'),
                         ('route', 'set', 'genius', '--mode', secret), ('route', 'set', 'smart', '--target', secret),
                         ('route', 'set', 'smart', '--target', secret + '/opus'), ('route', 'set', 'genius', '--weekly', secret),
                         ('route', 'show', secret), ('route', 'remove', secret), ('route', 'explain', secret),
                         ('route', 'target', 'add', secret, 'claude/opus'), ('route', 'target', 'add', 'genius', secret + '/opus'),
                         ('route', 'target', 'add', 'genius', 'claude/haiku', '--at', secret),
                         ('route', 'target', 'add', 'genius', 'claude/haiku', '--weight', secret),
                         ('route', 'target', 'set', 'genius', '1', '--effort', secret, '--dry-run'),
                         ('route', 'target', 'set', 'genius', '1', '--weight', secret),
                         ('route', 'target', 'remove', secret, '1'), ('route', 'target', 'remove', 'genius', secret),
                         ('route', 'target', 'move', 'genius', '1', secret), ('mode', secret), ('quota', secret),
                         ('quota', 'verify', secret, '--json'),
                         ('alias', 'set', secret, '--primary', 'claude/opus'), ('alias', 'set', secret, '--fallback', 'claude/opus'),
                         ('alias', 'set', 'smart', '--primary', secret + '/opus'),
                         ('settings', 'set', secret, 'claude/opus'), ('settings', 'test', secret)]:
                error = c.fails(*args)
                assert 'SYNTHETIC' not in error + c.stdout, (args, c.stdout, error)
            assert 'environment variable' in c.fails('connection', 'set', 'router', '--key-env', secret)
            assert 'looks like an API key' in c.fails('connection', 'set', 'claude', '--profile', secret)
        # A name that is only long, or has only digits after a prefix of its own, is a name.
        for name in ('claude-opus-4-10-20260101', 'task-force', '0190163d-8694-739b-aea5-966c26f8ad91'):
            c.ok('connection', 'set', 'claude', '--profile', name)


def legacy_output(binary):
    # A variable NAME that passes v0 validation. No environment value is needed.
    with cli(binary, {'connections': {'cloud': {'provider': 'ollama-cloud', 'key_env': KEYS[1]}}}) as c:
        before = c.bytes()
        assert c.json('settings', 'validate')['format'] == '0.3.0'
        text, data = c.ok('connection', 'list'), c.json('connection', 'list')
        assert 'SYNTHETIC' not in text and 'SYNTHETIC' not in json.dumps(data)
        assert '(name not shown)' in text and data['connections'][0]['key_env'] == '(name not shown)'
        assert c.bytes() == before
        c.write({'aliases': {'test': {'primary': {'provider': 'meridian', 'model': KEYS[0]}}},
                 'connections': {KEYS[0]: {'provider': 'meridian', 'profile': KEYS[1], 'quota_group': KEYS[1]}},
                 'routes': {KEYS[1]: {'preferred': [{'connection': KEYS[0], 'model': 'opus'}]}}})
        for args in [('connection', 'list'), ('route', 'list'), ('route', 'show', KEYS[1]), ('mode',)]:
            assert 'SYNTHETIC' not in c.ok(*args) + c.ok(*args, '--json')
        for args in [('settings', 'list'), ('aliases',), ('aliases', '--json'), ('aliases', '--catalog')]:
            assert 'SYNTHETIC' not in c.ok(*args), args
        assert [m['id'] for m in c.json('aliases')['aliases']] == []
        assert [m['id'] for m in json.loads(c.ok('aliases', '--catalog'))['models']] == ['test']
        c.write({
            'aliases': {
                'genius': {'primary': {'provider': 'meridian', 'model': KEYS[0]}},
                'shadowed': {'primary': {'provider': 'meridian', 'model': KEYS[1]},
                             'fallback': {'provider': 'meridian', 'model': KEYS[0]}},
            },
            'connections': {'m': {'provider': 'meridian'}},
            'routes': {'shadowed': {'preferred': [{'connection': 'm', 'model': 'opus', 'effort': KEYS[1]}]}},
        })
        before = c.bytes()
        preview = c.ok('settings', 'migrate', '--dry-run')
        assert 'SYNTHETIC' not in preview
        assert 'Dropped: alias shadowed (meridian/(name not shown), meridian/(name not shown))' in preview
        assert 'm/opus (effort (name not shown))' in preview
        assert c.bytes() == before
        c.write({'version': 1, 'connections': {'m': {'provider': 'meridian'}}, 'routes': {
            'only': {'targets': [{'connection': 'm', 'model': KEYS[0], 'effort': KEYS[1]}]}}})
        before = c.bytes()
        preview = c.ok('route', 'target', 'set', 'only', '1', '--reserve', '20', '--dry-run')
        assert 'SYNTHETIC' not in preview and preview.count('(name not shown)') == 2
        assert c.bytes() == before


def parser_errors(binary):
    with cli(binary, OLD) as c:
        for truncated in ['{', '{"version": 1,}', '{"mode": "' + KEYS[1] + '"']:
            c.path.write_text(truncated)
            for flags in ([], ['--json']):
                error = c.fails('settings', 'validate', *flags)
                assert 'SYNTHETIC' not in error + c.stdout
                assert 'invalid JSON at line 1 column' in error
                if flags:
                    assert json.loads(c.stdout)['error'] in error


def keys_in_files(binary):
    """No message repeats what a broken settings file holds."""
    def cases(secret):
        def connection(**fields):
            return {'version': 1, 'connections': {'router': {'provider': 'openrouter', **fields}}}

        def route(**fields):
            return {'version': 1, 'connections': {'c': {'provider': 'meridian'}}, 'routes': {'smart': {'targets': [], **fields}}}

        def target(**fields):
            return route(targets=[{'connection': 'c', 'model': 'm', **fields}])

        def old(**fields):
            return {'aliases': {'genius': {}}, **fields}
        yield secret, 'expected an object'
        yield {'version': secret}, 'version'
        yield {'version': 1, 'mode': secret}, 'mode: '
        yield {'version': 1, 'connections': secret}, 'connections: expected an object, found a string'
        yield {'version': 1, 'connections': {'router': secret}}, 'connections.router: expected an object, found a string'
        yield {'version': 1, secret: 1}, 'unknown field'
        yield connection(provider=secret), 'connections.router.provider: '
        for field in ('allow_paid', 'monthly_budget_usd', 'included_only_confirmed', 'key_env', 'profile', 'quota_group'):
            yield connection(**{field: secret}), f'connections.router.{field}: '
        likely = 'looks like an API key'
        for field in ('key_env', 'quota_group'):
            yield connection(**{field: secret}), f'connections.router.{field}: {likely}'
        yield {'version': 1, 'connections': {'c': {'provider': 'meridian', 'profile': secret}}}, f'connections.c.profile: {likely}'
        yield connection(**{secret: 1}), 'connections.router: unknown field'
        yield {'version': 1, 'connections': {secret: {'provider': 'meridian'}}}, 'connections: '
        yield {'version': 1, 'connections': {secret: {'provider': 1}}}, '.provider: '
        yield {'version': 1, 'routes': secret}, 'routes: '
        yield {'version': 1, 'routes': {secret: {'targets': []}}}, 'routes: '
        yield {'version': 1, 'routes': {secret: {'targets': 1}}}, '.targets: expected an array, found a number'
        for field in ('targets', 'saving', 'mode', 'policy', 'allow_paid'):
            yield route(**{field: secret}), f'routes.smart.{field}: '
        yield route(**{secret: 1}), 'routes.smart: unknown field'
        yield route(targets=[secret]), 'routes.smart.targets[0]: '
        yield route(policy={'weekly': secret}), 'routes.smart.policy.weekly: expected a number, found a string'
        yield route(policy={secret: 1}), 'routes.smart.policy: unknown field'
        yield target(connection=secret), 'routes.smart.targets[0].connection: unknown connection'
        yield target(model=secret + ' x'), 'routes.smart.targets[0].model: '
        yield target(effort=secret + ' x'), 'routes.smart.targets[0].effort: '
        yield target(weight=secret), 'routes.smart.targets[0].weight: '
        yield target(reserve=secret), 'routes.smart.targets[0].reserve: '
        yield target(**{secret: 1}), 'routes.smart.targets[0]: unknown field'
        # The 0.3.0 format.
        yield old(mode=secret), 'mode: '
        yield {secret: 1}, 'unknown field'
        yield {'aliases': {'genius': secret}}, 'aliases.genius: '
        yield {'aliases': {'genius': {'primary': secret}}}, 'aliases.genius.primary: '
        yield {'aliases': {'genius': {'primary': {'provider': secret, 'model': 'm'}}}}, 'aliases.genius.primary.provider: '
        yield {'aliases': {'genius': {'primary': {'provider': 'meridian', 'model': secret + ' x'}}}}, 'aliases.genius.primary.model: '
        yield {'aliases': {secret: {'fallback': {'provider': 'meridian', 'model': 'm'}}}}, '.fallback: '
        yield {'aliases': {secret + ' x': {}}}, 'aliases: invalid name'
        yield old(connections={'router': secret}), 'connections.router: '
        yield old(connections={'router': {'provider': 'ollama-cloud', 'key_env': secret + ' x'}}), 'connections.router.key_env: '
        yield old(connections={secret: {'provider': 1}}), '.provider: '
        yield old(routes={secret: {'preferred': [{'connection': secret, 'model': 'm'}]}}), '.preferred[0].connection: '
        yield old(routes={secret: {'preferred': []}}), '.preferred: '

    reads = [('settings', 'validate'), ('settings', 'validate', '--json'), ('settings', 'migrate', '--dry-run'), ('settings', 'list'),
             ('aliases',), ('connection', 'list'), ('provider', 'connect', 'chatgpt'), ('quota', 'verify', 'router', '--json'), ()]
    with router(binary, {'routes': {}}, usage()) as server:
        c = Cli(binary, server.home)
        # Another port, so that the last of the commands can try to start a server.
        c.env = {**server.env(), 'PROXY_ADDR': '127.0.0.1:0', 'MERIDIAN_ADDR': '127.0.0.1:9'}
        for secret in KEYS:
            broken = [(json.dumps(value), part) for value, part in cases(secret)]
            broken += [('{"version": 1, "mode": ' + secret + '}', 'line 1 column'),
                       ('{"version": 1, "mode": "spread", "mode": "' + secret + '"}', 'line 1 column')]
            for i, (text, part) in enumerate(broken):
                c.path.write_text(text)
                for args in reads if i % 5 == 0 or secret == KEYS[0] else reads[:2]:
                    result = c.result(*args)
                    output = result.stdout + result.stderr
                    assert result.returncode == 1 and 'SYNTHETIC' not in output, (text, args, output)
                    assert part in output, (text, args, part, output)
                for method, path, body in [('GET', '/v1/models', None), ('GET', '/internal/quota', None),
                                           ('GET', '/internal/routes/explain?alias=smart', None),
                                           ('POST', '/v1/responses', {'model': 'smart', 'input': 'hello'})]:
                    assert 'SYNTHETIC' not in str(server.request(method, path, body)), (text, path)
        # A 0.3.0 file whose names look like keys keeps working. The migration refuses it without repeating them.
        c.write({'aliases': {}, 'connections': {KEYS[0]: {'provider': 'meridian'}},
                 'routes': {KEYS[1]: {'preferred': [{'connection': KEYS[0], 'model': 'opus'}]}}})
        c.ok('settings', 'validate')
        assert 'SYNTHETIC' not in c.fails('settings', 'migrate', '--yes') + c.stdout
        target = {'connection': 'c', 'model': 'opus'}
        c.write({'aliases': {}, 'mode': 'pinned', 'connections': {'c': {'provider': 'meridian'}},
                 'routes': {KEYS[1]: {'preferred': [target, {**target, 'model': 'haiku'}]}}})
        error = c.fails('settings', 'migrate', '--dry-run')
        assert 'pinned' in error and 'SYNTHETIC' not in error + c.stdout, error
        c.write({'aliases': {KEYS[0]: {}}})
        output = c.ok('settings', 'migrate', '--dry-run')
        assert 'Dropped: alias (name not shown)' in output and 'SYNTHETIC' not in output, output
        assert 'SYNTHETIC' not in server.log.read_text(), server.log.read_text()
        # A typing error is still named.
        c.write({'version': 1, 'conections': {}})
        assert 'unknown field `conections`' in c.fails('settings', 'validate')


def routes(binary):
    with cli(binary, EXAMPLE) as c:
        c.ok('route', 'set', 'genius', '--mode', 'inherit')
        genius = {k: v for k, v in EXAMPLE['routes']['genius'].items() if k != 'mode'}
        assert full(c.saved())['routes']['genius'] == genius
        c.ok('route', 'set', 'genius', '--mode', 'saving', '--intelligent-reserve', '8', '--saving-reserve', '25',
             '--five-hour', '11', '--weekly', '6', '--monthly', '7', '--budget', '2', '--other', '9')
        policy = {'five_hour': 11, 'weekly': 6, 'monthly': 7, 'budget': 2, 'intelligent_reserve': 8, 'saving_reserve': 25, 'other': 9}
        assert full(c.saved())['routes'] == {'genius': {**genius, 'mode': 'saving', 'policy': policy}, 'smart': {'targets': []}}
        flags = [f'--{name.replace("_", "-")}' for name in policy]
        c.ok('route', 'set', 'genius', '--mode', 'inherit', *(word for flag in flags for word in (flag, 'none')))
        assert full(c.saved())['routes']['genius'] == genius

        # A route is only ever created with a target. One with targets keeps them.
        c.ok('route', 'set', 'pin', '--target', 'claude/opus', '--mode', 'pinned')
        c.ok('route', 'set', 'pair', '--target', 'claude/opus', '--target', 'claude/haiku')
        c.ok('route', 'set', 'smart', '--target', 'claude/sonnet')
        saved = c.saved()['routes']
        assert saved['pin'] == {'targets': [{'connection': 'claude', 'model': 'opus'}], 'mode': 'pinned'}
        assert saved['pair'] == {'targets': [{'connection': 'claude', 'model': m} for m in ('opus', 'haiku')]}
        assert saved['smart'] == {'targets': [{'connection': 'claude', 'model': 'sonnet'}]}
        for args, message in [
            (('set', 'new', '--mode', 'spread'), '--target CONNECTION/MODEL'), (('set', 'efficient', '--mode', 'spread'), '--target'),
            (('set', 'new'), 'flag'), (('set', 'genius'), 'flag'),
            (('set', 'genius', '--target', 'claude/haiku'), 'rproxy route target add'),
            (('set', 'bad name', '--target', 'claude/haiku'), 'routes: invalid name'),
            (('set', 'genius', '--mode', 'nothing'), 'inherit'),
            (('set', 'genius', '--mode', 'pinned'), 'routes.genius.mode: pinned needs exactly one target'),
            (('set', 'genius', '--weekly', '101'), 'routes.genius.policy.weekly: must be from 0 to 100'),
            (('target', 'add', 'pin', 'claude/haiku'), 'routes.pin.mode: pinned needs exactly one target'),
            (('show', 'nothing'), 'rproxy route list'), (('remove', 'nothing'), 'rproxy route list'),
            (('show',), 'Usage'), (('target',), 'Usage'), (('nothing',), 'Usage'), ((), 'Usage'),
            (('list', 'extra'), 'Usage'), (('list', '--dry-run'), '--dry-run'),
        ]:
            assert message in c.fails('route', *args), (args, message)
        c.ok('route', 'remove', 'pair')
        assert set(c.saved()['routes']) == {'genius', 'smart', 'pin'}


def modes(binary):
    settings = json.loads(json.dumps(EXAMPLE))
    settings['routes']['smart'] = {'mode': 'default', 'targets': [{'connection': 'claude', 'model': 'sonnet'}]}
    settings['routes']['fast'] = {'targets': [{'connection': 'claude', 'model': 'haiku'}]}
    with cli(binary, settings) as c:
        own = {name: route['mode'] for name, route in settings['routes'].items() if 'mode' in route}

        def saved():
            now = c.saved()
            return now['mode'], {name: route['mode'] for name, route in now['routes'].items() if 'mode' in route}
        output = c.ok('mode')
        assert 'default' in output.splitlines()[0], output
        rows = {line.split()[0]: line.split()[1:] for line in output.splitlines()[2:]}
        assert rows['genius'] == ['spread', 'route'] and rows['fast'] == ['default', 'global'], output
        # Routes with their own mode are listed and left alone.
        output = c.ok('mode', 'intelligent')
        assert 'genius' in output and 'smart' in output and 'fast' not in output and '--all' in output, output
        assert saved() == ('intelligent', own)
        code, output = c.terminal(['mode', 'spread'], [('[y/N]', '')])
        assert code == 0 and saved() == ('spread', own), output
        code, output = c.terminal(['mode', 'intelligent'], [('[y/N]', 'y')])
        assert code == 0 and saved() == ('intelligent', {}), output
        c.write(settings)
        assert '[y/N]' not in c.ok('mode', 'intelligent', '--all')
        assert saved() == ('intelligent', {})
        # Nothing to ask about.
        code, output = c.terminal(['mode', 'spread'], [])
        assert code == 0 and '[y/N]' not in output and saved() == ('spread', {}), output
        for args in [('pinned',), ('saving',), ('nothing',), ('inherit',), ('spread', 'spread'), ('--all',), ('--dry-run',)]:
            c.fails('mode', *args)


WRITES = [
    ('connection', 'add', 'new', 'meridian'), ('connection', 'add', 'new', 'openrouter', '--allow-paid'),
    ('connection', 'set', 'claude', '--profile', 'x'), ('connection', 'set', 'gpt', '--allow-paid'),
    ('connection', 'remove', 'gpt'),
    ('route', 'set', 'new', '--target', 'claude/opus'), ('route', 'set', 'smart', '--allow-paid'),
    ('route', 'set', 'genius', '--mode', 'inherit'), ('route', 'remove', 'genius'),
    ('route', 'target', 'add', 'genius', 'gpt/gpt-6'), ('route', 'target', 'remove', 'genius', '1'),
    ('route', 'target', 'move', 'genius', '1', '2'),
    ('route', 'target', 'set', 'genius', '1', '--weight', '2'),
    ('mode', 'spread'), ('mode', 'spread', '--all'),
]


def dry_run(binary):
    with cli(binary, EXAMPLE) as c:
        before = c.bytes()
        for args in WRITES:
            output = c.ok(*args, '--dry-run')
            assert 'nothing was changed' in output and c.bytes() == before, (args, output)
            assert ('--confirm-paid' in output) == ('--allow-paid' in args), (args, output)
            # It never asks, also in a terminal.
            code, output = c.terminal([*args, '--dry-run'], [])
            assert code == 0 and '[y/N]' not in output and c.bytes() == before, (args, output)
        # An error shows in a dry run too.
        c.fails('connection', 'remove', 'claude', '--dry-run')
        # Without --dry-run and with consent, each of them writes.
        for args in WRITES:
            c.path.write_bytes(before)
            c.ok(*args, *(['--confirm-paid'] if '--allow-paid' in args else []))
            assert c.bytes() != before, args
    with cli(binary) as c:
        c.ok('mode', 'spread', '--dry-run')
        assert not c.path.parent.exists()


def paid(binary):
    settings = json.loads(json.dumps(EXAMPLE))
    del settings['routes']['genius']['allow_paid'], settings['connections']['router']['allow_paid']
    with cli(binary, settings) as c:
        hard_cap = 'hard cap'
        for args, openrouter in [(('connection', 'set', 'router'), True), (('connection', 'add', 'new', 'openrouter'), True),
                                 (('route', 'set', 'genius'), True), (('connection', 'set', 'gpt'), False),
                                 (('route', 'set', 'new', '--target', 'claude/opus'), False)]:
            error = c.fails(*args, '--allow-paid')
            assert '--confirm-paid' in error, error
            assert (hard_cap in c.stdout + error) == openrouter, (args, c.stdout)
        before = c.bytes()
        for answer in ('', 'n', 'maybe'):
            code, output = c.terminal(['connection', 'set', 'router', '--allow-paid'], [('[y/N]', answer)])
            assert code == 0 and 'Cancelled' in output and hard_cap in output and c.bytes() == before, output

        # Neither level alone is enough, and a new target never turns one on.
        note = 'is not used until'
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/other')
        assert note in output and 'rproxy connection set router --allow-paid' in output, output
        assert 'rproxy route set smart --allow-paid' in output, output
        assert 'allow_paid' not in c.path.read_text()
        code, output = c.terminal(['connection', 'set', 'router', '--allow-paid'], [('[y/N]', 'y')])
        assert code == 0 and c.saved()['connections']['router']['allow_paid'] is True, output
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/third')
        assert note in output and 'connection set' not in output, output
        # It is on already, so there is nothing to confirm.
        c.ok('connection', 'set', 'router', '--allow-paid', '--monthly-budget-usd', '9')
        assert note not in c.ok('route', 'set', 'smart', '--allow-paid', '--confirm-paid')
        assert note not in c.ok('route', 'target', 'add', 'smart', 'claude/opus')
        # Turning it off needs no confirmation.
        assert note in c.ok('route', 'set', 'smart', '--no-allow-paid')
        c.ok('connection', 'set', 'router', '--no-allow-paid')
        assert 'allow_paid' not in c.path.read_text()
        # An included allowance is the other way to use these providers.
        c.ok('connection', 'add', 'cloud', 'ollama-cloud')
        assert '--included-only-confirmed' in c.ok('route', 'target', 'add', 'smart', 'cloud/m')
        c.ok('connection', 'set', 'cloud', '--included-only-confirmed')
        assert note not in c.ok('route', 'set', 'cheap', '--target', 'cloud/m')


def spending_preview(binary):
    with cli(binary, EXAMPLE) as c:
        before = c.bytes()
        for args in [('connection', 'set', 'router', '--monthly-budget-usd', '8'),
                     ('route', 'set', 'genius', '--mode', 'saving')]:
            output = c.ok(*args, '--dry-run')
            assert 'OpenRouter' in output and 'soft cap' in output and 'hard cap' in output
            assert 'stale' in output and 'connection and route' in output
            assert c.bytes() == before
        assert 'saving' in output and 'credits' in output and 'without a session' in output
        assert 'Paid targets: router/vendor/model' in output
        assert 'OpenRouter' in c.ok('route', 'show', 'genius')
        c.ok('route', 'set', 'genius', '--mode', 'saving')
        output = c.ok('route', 'target', 'add', 'genius', 'router/vendor/model', '--saving', '--dry-run')
        assert 'OpenRouter' in output and 'credits' in output


def concurrent(binary):
    """The second of two writes that began on the same file is refused."""
    with cli(binary, EXAMPLE) as c:
        def other():
            c.ok('connection', 'set', 'claude', '--profile', 'winner')
            winner.append(c.bytes())
            return 'y'
        winner = []
        code, output = c.terminal(['connection', 'set', 'gpt', '--allow-paid'], [('[y/N]', other)])
        assert code == 1 and 'changed since it was read' in output, output
        assert [c.bytes()] == winner and c.saved()['connections']['claude']['profile'] == 'winner'


def validate(binary):
    with cli(binary) as c:
        assert 'default' in c.ok('settings', 'validate')
        assert not c.path.parent.exists()
        home = c.path.parent.parent
        good, bad, old, broken = (home / name for name in ('good.json', 'bad.json', 'old.json', 'broken.json'))
        good.write_text(json.dumps(EXAMPLE))
        invalid = json.loads(json.dumps(EXAMPLE))
        del invalid['connections']['router']
        bad.write_text(json.dumps(invalid))
        old.write_text(json.dumps(OLD))
        broken.write_text('{')
        problem = 'routes.genius.targets[1].connection: unknown connection'
        assert problem in c.fails('settings', 'validate', str(bad))
        assert 'valid' in c.ok('settings', 'validate', str(good))
        output = c.ok('settings', 'validate', str(old))
        assert '0.3.0' in output and 'rproxy settings migrate' in output, output
        c.fails('settings', 'validate', str(broken))
        assert 'does not exist' in c.fails('settings', 'validate', str(home / 'nothing.json'))
        assert 'Usage' in c.fails('settings', 'validate', str(good), str(good))
        value = c.json('settings', 'validate', str(good))
        assert value == {'schema_version': 1, 'path': str(good), 'valid': True, 'format': 1, 'error': None}
        assert c.json('settings', 'validate', str(old))['format'] == '0.3.0'
        c.fails('settings', 'validate', str(bad), '--json')
        value = json.loads(c.stdout)
        assert (value['valid'], value['format']) == (False, None) and problem in value['error'], value
        c.write(invalid)
        assert problem in c.fails('settings', 'validate')
        # The other commands explain it in the same words.
        assert problem in c.fails('route', 'list')
        c.write(EXAMPLE)
        assert str(c.path) in c.ok('settings', 'validate')


def old_format(binary):
    """A 0.3.0 file can be read, and only the migration writes it."""
    with cli(binary, OLD) as c:
        for args in WRITES:
            assert 'Run rproxy settings migrate' in c.fails(*args), args
            assert 'Run rproxy settings migrate' in c.fails(*args, '--dry-run'), args
        assert [row['name'] for row in c.json('route', 'list')['routes'] if row['targets']] == ['genius']
        c.ok('mode'), c.ok('connection', 'list')
        assert '0.3.0' in c.ok('settings', 'validate')


def json_output(binary):
    """The shapes scripts can rely on. Every field is always there."""
    with cli(binary, EXAMPLE) as c:
        c.ok('route', 'target', 'add', 'genius', 'claude/haiku', '--saving')
        c.ok('mode', 'intelligent')
        policy = {'five_hour': 10, 'weekly': 5, 'monthly': 5, 'budget': 1, 'intelligent_reserve': 5, 'saving_reserve': 15, 'other': None}
        genius = {
            'name': 'genius', 'mode': 'spread', 'mode_source': 'route', 'allow_paid': True, 'policy': policy,
            'targets': [{'connection': 'claude', 'model': 'opus', 'effort': None, 'weight': 3, 'reserve': None},
                        {'connection': 'router', 'model': 'vendor/model', 'effort': None, 'weight': 1, 'reserve': 20}],
            'saving': [{'connection': 'claude', 'model': 'haiku', 'effort': None, 'weight': 1, 'reserve': None}]}
        smart = {'name': 'smart', 'mode': 'intelligent', 'mode_source': 'global', 'allow_paid': False, 'policy': policy,
                 'targets': [], 'saving': None}
        assert c.json('route', 'list') == {'schema_version': 1, 'routes': [genius, smart]}
        assert c.json('route', 'show', 'genius') == {'schema_version': 1, 'route': genius}
        assert c.json('mode') == {'schema_version': 1, 'mode': 'intelligent', 'routes': [
            {'name': 'genius', 'mode': 'spread', 'mode_source': 'route'},
            {'name': 'smart', 'mode': 'intelligent', 'mode_source': 'global'}]}
        fields = {'profile': None, 'key_env': None, 'quota_group': None, 'allow_paid': False,
                  'included_only_confirmed': False, 'monthly_budget_usd': None}
        assert c.json('connection', 'list') == {'schema_version': 1, 'connections': [
            {'name': 'claude', 'provider': 'meridian', **fields, 'profile': 'work', 'routes': ['genius']},
            {'name': 'gpt', 'provider': 'meridian', **fields, 'profile': 'chatgpt-seat', 'routes': []},
            {'name': 'router', 'provider': 'openrouter', **fields, 'key_env': 'OPENROUTER_API_KEY', 'allow_paid': True,
             'monthly_budget_usd': 20, 'routes': ['genius']}]}
        for args in [('route', 'list'), ('route', 'show', 'genius'), ('connection', 'list')]:
            output = c.ok(*args)
            assert 'claude' in output and not output.startswith('{'), output


def help_text(binary):
    with cli(binary) as c:
        for command in ('connection', 'route', 'mode', 'quota'):
            output = c.ok(command, '--help')
            assert output.startswith('Usage: rproxy'), output
            assert command in c.ok('--help')
        assert '--no-allow-paid' in c.ok('connection', '--help') and 'none' in c.ok('connection', '--help')
        assert 'inherit' in c.ok('route', '--help') and 'none' in c.ok('route', '--help')
        assert 'route target set ROUTE N' in c.ok('route', 'target', 'set', '--help')
        assert not c.path.parent.exists()


def installer_hint(binary):
    with cli(binary) as c:
        output = c.ok('install', 'opencode', XDG_DATA_HOME=str(c.path.parent.parent / 'data'))
        for tier, model in [('genius', 'fable'), ('smart', 'opus')]:
            command = f'rproxy alias set {tier} --primary meridian/{model} --dry-run'
            assert command in output
            c.ok(*command.split()[1:])
        assert not c.path.exists()


def closed_output(binary):
    """A reader that went away does not make a command panic, or lose its write."""
    with cli(binary, EXAMPLE) as c:
        for args in [('route', 'list'), ('route', 'show', 'genius', '--json'), ('connection', 'list'), ('mode',),
                     ('settings', 'validate'), ('route', '--help'), ('mode', 'spread')]:
            read, write = os.pipe()
            os.close(read)
            result = subprocess.run([binary, *args], env=c.env, stdin=subprocess.DEVNULL, stdout=write, stderr=subprocess.PIPE, timeout=30)
            os.close(write)
            assert result.returncode == 0 and result.stderr == b'', (args, result)
        assert c.saved()['mode'] == 'spread'


@contextlib.contextmanager
def daemon(binary, settings, answers):
    with router(binary, settings, answers) as server:
        c = Cli(binary, server.home)
        c.env = {**server.env(), 'PROXY_ADDR': f'127.0.0.1:{server.port}'}
        yield server, c


def running_server(binary):
    """A command changes what the next new session of a running server gets."""
    with daemon(binary, {'connections': {'claude': {'provider': 'meridian'}},
                         'routes': {'tier': {'mode': 'intelligent', 'targets': [{'connection': 'claude', 'model': CLAUDE}]}}}, usage()) as (server, c):
        server.ready('tier', ['preferred'])
        assert server.sent('tier', 'one')[0] == CLAUDE
        c.ok('route', 'target', 'add', 'tier', 'claude/claude-sonnet-5-6', '--at', '1')
        assert server.sent('tier', 'two')[0] == 'claude-sonnet-5-6'
        assert server.sent('tier', 'one', state='continue')[0] == CLAUDE
        # The explanation is readable without --json.
        text, value = c.ok('route', 'explain', 'tier'), c.json('route', 'explain', 'tier')
        assert value['decision'] == {'connection': 'claude', 'model': 'claude-sonnet-5-6'}, value
        assert not text.startswith('{') and 'intelligent' in text, text
        for row in value['candidates']:
            assert f"{row['connection']}/{row['model']}" in text and row['classification'] in text and row['reason'] in text, text
        assert 'nothing' in c.fails('route', 'explain', 'nothing')
        assert 'SYNTHETIC' not in c.ok('route', 'explain', KEYS[0], '--json')


def live_edits(binary):
    with daemon(binary, {'connections': {}, 'routes': {}}, usage()) as (server, c):
        c.ok('connection', 'add', 'm', 'meridian')
        other = 'claude-sonnet-5-6'
        c.ok('route', 'set', 'tier', '--target', 'm/' + CLAUDE, '--target', 'm/' + other)
        server.ready('tier', ['preferred', 'preferred'])
        assert server.sent('tier', 'one')[0] == CLAUDE
        move = ('route', 'target', 'move', 'tier', '2', '1')
        assert NEXT_REQUEST in c.ok(*move, '--dry-run')
        assert server.sent('tier', 'one', state='continue')[0] == CLAUDE
        c.ok(*move)
        assert server.sent('tier', 'one', state='continue')[0] == other
        c.ok('route', 'set', 'tier', '--mode', 'intelligent')
        c.ok('route', 'target', 'set', 'tier', '1', '--reserve', '100')
        assert server.sent('tier', 'one', state='continue')[0] == other
        assert server.sent('tier', 'two')[0] == CLAUDE
        c.ok('route', 'set', 'tier', '--mode', 'default')
        assert server.sent('tier', 'two', state='continue')[0] == CLAUDE
        c.ok('route', 'set', 'tier', '--mode', 'saving')
        c.ok('route', 'target', 'add', 'tier', 'm/' + other, '--saving')
        assert server.sent('tier', 'three')[0] == other
        c.ok('route', 'target', 'set', 'tier', '1', '--saving', '--reserve', '100')
        # The reserve makes this target tight, with no eligible alternative.
        server.refused(503, 'tier', 'four')
        assert server.sent('tier', 'three', state='continue')[0] == other
        assert server.sent('tier')[0] == other
        # Effort is part of the bound target identity. Warn before such a change.
        edit = ('route', 'target', 'set', 'tier', '2', '--effort', 'high')
        assert 'require a new session' in c.ok(*edit, '--dry-run')
        output = c.ok(*edit)
        assert output.index('require a new session') < output.index('Saved route')
        server.refused(409, 'tier', 'two', state='continue')
        assert c.json('route', 'sessions')['sessions']
        output = c.ok('route', 'remove', 'tier', '--dry-run')
        assert 'cannot continue' in output and 'keep their target' not in output


def quota(binary):
    account = {'claude': {'provider': 'meridian'}, 'both': {'provider': 'meridian'}, 'login': {'provider': 'chatgpt'},
               'gone': {'provider': 'meridian', 'profile': 'missing'},
               'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
               'locked': {'provider': 'opencode-go'}, 'unused': {'provider': 'meridian'},
               'router': {'provider': 'openrouter', 'allow_paid': True, 'monthly_budget_usd': 12},
               'unlimited': {'provider': 'openrouter', 'allow_paid': True, 'key_env': 'SECOND_KEY'}}
    used = [('claude', CLAUDE), ('both', CLAUDE), ('both', GPT), ('login', 'gpt'), ('gone', CLAUDE), ('cloud', 'cloud'),
            ('locked', 'go'), ('router', 'vendor/model')]
    settings = {'connections': account, 'routes': {'all': {'allow_paid': True, 'targets': [
        {'connection': name, 'model': model} for name, model in used]}}}
    with daemon(binary, settings, usage(claude=.25, router=.5)) as (server, c):
        server.ready('all', ['preferred', 'preferred', 'preferred', 'unknown_quota', 'unknown_quota', 'preferred',
                             'billing_ineligible', 'preferred'])
        reads = len(server.state['gets'])
        status, value = server.request('GET', '/internal/quota')
        assert status == 200 and set(value) == {'connections'}, value
        rows = {row['connection']: row for row in value['connections']}
        assert list(rows) == sorted(account) and all(rows[n]['provider'] == account[n]['provider'] for n in rows), value
        fields = {'connection', 'provider', 'state', 'reason', 'usage', 'resets_at', 'windows'}
        assert all(set(row) == fields for row in rows.values()), value

        def seen(name):
            return rows[name]['state'], rows[name]['reason'], [(w['id'], w['remaining_percent']) for w in rows[name]['windows']]
        assert seen('claude') == ('fresh', None, [('five_hour', 75), ('seven_day', 75)])
        window = rows['claude']['windows'][0]
        assert set(window) == {'id', 'state', 'remaining_percent', 'resets_at', 'age_seconds'}, window
        assert window['resets_at'].endswith('Z') and window['resets_at'][:2] == '20' and 0 <= window['age_seconds'] < 30, window
        assert seen('cloud') == ('fresh', None, [('session', 90), ('weekly', 90)])
        assert seen('router') == ('fresh', None, [('key_limit', 50), ('monthly_budget', 50)])
        # One connection may reach a Claude and a ChatGPT profile, which have windows of the same name.
        assert [(w['id'], w['serves'], w['remaining_percent']) for w in rows['both']['windows']] == [
            ('five_hour', 'claude', 75), ('seven_day', 'claude', 75), ('five_hour', 'chatgpt', 90), ('seven_day', 'chatgpt', 90)]
        assert seen('login') == seen('gone') == seen('unused') == seen('unlimited') == ('unknown', 'unknown_quota', [])
        assert 'No route' in rows['unused']['usage'] and 'ChatGPT login' in rows['login']['usage'], value
        assert seen('locked') == ('unknown', 'billing_ineligible', [])

        output = c.ok('quota')
        assert '75%' in output and 'unknown' in output and 'five_hour' in output, output
        for args in [('quota',), ('route', 'explain', 'all')]:
            text = c.ok(*args)
            assert all(s in text for s in ('75%', 'five_hour', window['resets_at'], 'AGE', 'unknown_quota'))
            connections = {row['connection']: row for row in c.json(*args)['connections']}
            assert connections['claude']['windows'][0]['remaining_percent'] == 75
            assert ('unused' in connections) == (args == ('quota',))
        # Looking at usage reads nothing, and says nothing about the accounts.
        assert len(server.state['gets']) == reads, server.state['gets'][reads:]
        for text in (output, c.ok('quota', '--json'), json.dumps(value)):
            assert not any(word in text for word in ('example.test', 'grace', 'fixture', 'native', 'hosted-v1', 'meridian-v1')), text

        # Settings of the running server are read for each answer.
        c.ok('route', 'set', 'more', '--target', 'unlimited/vendor/model', '--allow-paid', '--confirm-paid', SECOND_KEY='')
        rows = {row['connection']: row for row in c.json('quota')['connections']}
        assert seen('unlimited') == ('unknown', 'credential_unavailable', []), rows

        c.path.write_text('{')
        assert 'rproxy settings validate' in c.fails('quota')
    # An old reading is shown, and called stale.
    old = usage()
    old[MERIDIAN] = {'profiles': [profile('ada@example.test', fetchedAt=int((time.time() - 600) * 1000))], 'asOf': 1}
    old[KEY] = key(None, None)
    settings = {'connections': {'claude': account['claude'], 'router': {'provider': 'openrouter', 'allow_paid': True}},
                'routes': {'all': {'allow_paid': True, 'targets': [
                    {'connection': 'claude', 'model': CLAUDE}, {'connection': 'router', 'model': 'vendor/model'}]}}}
    with daemon(binary, settings, old) as (server, c):
        server.ready('all', ['stale_quota', 'no_budget'])
        claude, unlimited = c.json('quota')['connections']
        assert (claude['state'], claude['reason']) == ('stale', 'stale_quota'), claude
        assert claude['windows'][0]['remaining_percent'] == 90 and claude['windows'][0]['age_seconds'] >= 600, claude
        assert (unlimited['state'], unlimited['reason'], unlimited['windows']) == ('unknown', 'no_budget', []), unlimited
        output = c.ok('quota')
        assert 'stale' in output and 'unknown' in output and 'no_budget' in output, output
        output = c.ok('route', 'explain', 'all')
        assert all(s in output for s in ('stale_quota', 'unknown', 'no_budget', '90%', 'five_hour'))
        assert c.json('route', 'explain', 'all')['connections'][0]['windows'][0]['age_seconds'] >= 600
        # Several profiles, and none configured.
        old[MERIDIAN] = {'profiles': [profile('ada@example.test'), profile('hopper')], 'asOf': 1}
        server.start()
        c.env['PROXY_ADDR'] = f'127.0.0.1:{server.port}'
        server.ready('all', ['profile_required', 'no_budget'], '&mode=intelligent')
        claude = c.json('quota')['connections'][0]
        assert (claude['state'], claude['reason'], claude['windows']) == ('unknown', 'profile_required', []), claude
    with cli(binary, EXAMPLE) as c:
        assert 'rproxy quota verify' in c.fails('quota') and 'rproxy quota verify' in c.fails('quota', '--json')
        assert 'Usage' in c.fails('quota', 'nothing')


def blocked(binary):
    """A provider that says its limit is used up counts as exhausted, whatever its windows say."""
    settings = {'connections': {'router': {'provider': 'openrouter', 'allow_paid': True}, 'go': {'provider': 'opencode-go', 'allow_paid': True}},
                'routes': {'one': {'allow_paid': True, 'targets': [{'connection': 'router', 'model': 'vendor/model'}]},
                           'two': {'allow_paid': True, 'targets': [{'connection': 'go', 'model': 'go'}]}}}
    with daemon(binary, settings, usage()) as (server, c):
        server.ready('one', ['preferred']), server.ready('two', ['preferred'])
        assert [row['resets_at'] for row in c.json('quota')['connections']] == [None, None]
        server.state['status'] = {'vendor/model': 402, 'go': 429}
        server.state['code'] = 'go_usage_limit'
        assert server.send('one')[0] in (402, 429)
        server.state['headers'] = {'Retry-After': '7200'}
        assert server.send('two')[0] == 429
        go, openrouter = c.json('quota')['connections']
        assert (go['state'], go['reason'], openrouter['state'], openrouter['reason']) == ('exhausted',) * 4, (go, openrouter)
        # The windows keep what was read. Only Go said when it starts over.
        assert go['windows'][0]['remaining_percent'] == 90 and go['windows'][0]['state'] == 'fresh', go
        assert openrouter['resets_at'] is None and go['resets_at'].endswith('Z'), (go, openrouter)
        output = c.ok('quota')
        lines = {line.split()[0]: line.split() for line in output.splitlines() if line.endswith(' exhausted')}
        assert lines['go'] == ['go', 'opencode-go', '—', 'none', go['resets_at'], '—', 'exhausted'], output
        assert lines['router'] == ['router', 'openrouter', '—', 'none', 'unknown', '—', 'exhausted'], output


def openrouter_catalog(binary):
    """A model that OpenRouter's own list rules out is saved, with a warning."""
    with router(binary, {'routes': {}}, usage(), start=False) as server:
        c = Cli(binary, server.home, EXAMPLE)
        c.env = {**server.env(), 'PROXY_ADDR': '127.0.0.1:9'}
        note = 'Warning'
        assert note not in c.ok('route', 'target', 'add', 'smart', 'router/vendor/model')
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/unlisted')
        assert note in output and 'model_not_found' in output, output
        assert [t['model'] for t in c.saved()['routes']['smart']['targets']] == ['vendor/model', 'vendor/unlisted']
        # An effort is part of what the list can rule out, also for a model the route already has.
        server.state['rows'] = [{'id': 'vendor/model', 'reasoning': {'supported_efforts': ['low']}}]
        assert note not in c.ok('route', 'target', 'add', 'smart', 'router/vendor/model', '--effort', 'low')
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/model', '--effort', 'high')
        assert note in output and 'effort_unverified' in output, output
        # One read serves every target on a connection.
        reads = len(server.state['gets'])
        c.ok('route', 'set', 'more', '--target', 'router/vendor/a', '--target', 'router/vendor/b', '--target', 'router/vendor/model')
        assert server.state['gets'][reads:] == ['/v1/models']
        # Without a key in this shell nothing is asked.
        reads = len(server.state['gets'])
        output = c.ok('route', 'set', 'other', '--target', 'router/vendor/a', '--target', 'router/vendor/b', OPENROUTER_API_KEY='')
        assert output.count('not checked') == 1 and 'OPENROUTER_API_KEY is not set' in output, output
        assert len(server.state['gets']) == reads and server.state['posts'] == []
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/c', RPROXY_QUOTA_TEST_BASE_URL='http://127.0.0.1:9')
        warning = next(line for line in output.splitlines() if 'not checked' in line)
        assert 'could not be reached' in warning and 'key' not in warning.lower(), output
        server.state['rows'] = 401
        output = c.ok('route', 'target', 'add', 'smart', 'router/vendor/d')
        assert 'not checked' in output and 'refused the key' in output, output


if __name__ == '__main__':
    program = os.path.abspath(sys.argv[1])
    scenarios = (example, when_changes_apply, guide_example, targets, edit_target, connections, typed_keys, legacy_output,
                 parser_errors, keys_in_files, routes, modes, dry_run, paid, spending_preview, concurrent, validate,
                 old_format, json_output, help_text, installer_hint, closed_output, running_server, live_edits, quota,
                 blocked, openrouter_catalog)
    for scenario in scenarios:
        if not sys.argv[2:] or scenario.__name__ in sys.argv[2:]:
            scenario(program)
    print('config CLI fixtures passed')
