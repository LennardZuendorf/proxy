"""Run with candidate and published v0.3.0 binaries plus pinned OMP and OpenCode on PATH.

python3 tests/e2e/published_upgrade.py target/debug/rproxy target/upgrade/rproxy
Both installers and both servers use a disposable home and loopback providers.
"""
import json
import os
import re
import select
import shutil
import subprocess
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'integration'))

from live_usage import CLAUDE, GPT, Upstream as UsageUpstream, router, usage
from plugin_gateway import ANSWER, CALL_ID, MARKER, PROMPT, Upstream as ToolUpstream, responses_events
from chatgpt_responses import CALL

SEAT = {'connection': 'work', 'model': GPT}
SAVING = [{'connection': 'work', 'model': 'gpt-small'}]
OLD = {
    'aliases': {
        'ultra': {'primary': {'provider': 'meridian', 'model': 'auto'},
                  'fallback': {'provider': 'meridian', 'model': 'claude-backup'}},
        'genius': {'primary': {'provider': 'chatgpt', 'model': GPT}},
    },
    'connections': {'work': {'provider': 'meridian', 'profile': 'grace'},
                    'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True}},
    'routes': {
        'triple': {'mode': 'intelligent', 'preferred': [SEAT, *SAVING, dict(SEAT, model='gpt-other')],
                   'saving': SAVING},
        'existing': {'mode': 'intelligent', 'preferred': [{'connection': 'cloud', 'model': 'cloud'}]},
    },
}


class ClientTools(ToolUpstream, UsageUpstream):
    """Use the gateway's streamed tool replies with the usage suite's catalogs."""
    do_GET = UsageUpstream.do_GET


def pending_rollback(candidate, published):
    """The candidate can serve v0 settings before the user chooses to migrate."""
    with router(published, {}, usage(), start=False) as daemon:
        path = daemon.home / 'rproxy/settings.json'
        store = path.with_name('session-routes.json')
        path.write_text(json.dumps(OLD))
        daemon.start()
        daemon.ready('existing', ['preferred'])
        daemon.sent('existing', 'original', stream=True)
        daemon.binary = candidate
        daemon.start()
        for tier in ('ultra', 'genius'):
            daemon.sent(tier, x_claude_code_session_id='multi', stream=True)
        daemon.stop()
        before = store.read_bytes()
        assert len(json.loads(before)['entries']) == 3
        env = {**daemon.env(), 'PROXY_ADDR': f'127.0.0.1:{daemon.port}'}
        subprocess.run([candidate, 'settings', 'migrate', '--yes'], env=env, check=True,
                       capture_output=True, timeout=15)
        assert store.read_bytes() == before
        for name in ('settings', 'session-routes'):
            [backup] = path.parent.glob(name + '.v0.*.json')
            shutil.copyfile(backup, path.with_name(name + '.json'))
        daemon.binary = published
        daemon.start()
        daemon.ready('existing', ['preferred'])
        daemon.sent('existing', 'original', 'continue', stream=True)
        [full] = path.parent.glob('session-routes.before.*.json')
        assert full.read_bytes() == before
        print('published v0 recovery after serving pending migration passed', flush=True)


def run(candidate, published):
    with router(published, {}, usage(), start=False) as daemon:
        home = daemon.home.resolve()
        work = home / 'work'
        work.mkdir()
        path = home / 'rproxy/settings.json'
        daemon.state['streams'] = {'/responses': b''.join(responses_events({'model': GPT}, None, None))}
        daemon.state['sessions'] = []
        store = path.with_name('session-routes.json')
        path.write_text(json.dumps(OLD))
        original = path.read_bytes()
        binary = home / 'bin/rproxy'
        binary.parent.mkdir()
        shutil.copy2(published, binary)
        daemon.binary = str(binary)
        daemon.start()
        env = {**daemon.env(), 'PROXY_ADDR': f'127.0.0.1:{daemon.port}',
               'PATH': f"{binary.parent}{os.pathsep}{os.environ['PATH']}",
               'XDG_DATA_HOME': str(home / 'data'), 'XDG_CACHE_HOME': str(home / 'cache'),
               'XDG_STATE_HOME': str(home / 'state'), 'TMPDIR': str(home), 'TERM': 'dumb',
               'NO_COLOR': '1', 'OPENCODE_DISABLE_MODELS_FETCH': 'true', 'PI_OFFLINE': '1',
               'HTTP_PROXY': 'http://127.0.0.1:1', 'HTTPS_PROXY': 'http://127.0.0.1:1',
               'ALL_PROXY': 'http://127.0.0.1:1', 'NO_PROXY': '127.0.0.1,localhost'}
        sandbox = []
        if sys.platform == 'darwin':
            sandbox = ['/usr/bin/sandbox-exec', '-p', '(version 1)(allow default)(deny network-outbound)'
                       '(allow network-outbound (remote ip "localhost:*"))']

        def cli(*args, ok=True, host=False, **extra):
            cmd = [*sandbox, *args] if host else list(args)
            result = subprocess.run(cmd, env={**env, **extra}, cwd=work, capture_output=True,
                                    stdin=subprocess.DEVNULL, text=True, timeout=90)
            assert (result.returncode == 0) == ok, (args, result.stderr[-600:])
            return result.stdout if ok else result.stderr

        def discover(expected):
            names = ('ultra', 'genius', 'smart', 'triple', 'existing')
            output = cli('omp', 'models', 'list', host=True)
            section = output.split('\nrproxy (', 1)[1].split('\n\n', 1)[0]
            found = set(re.findall(r'^│\s*(\S+)\s*│', section, re.MULTILINE)) - {'model'}
            assert found == expected, ('omp', found, output[-500:])
            print('omp', sorted(found), flush=True)
            # Load the workspace plugins in a private server before listing models.
            with subprocess.Popen([*sandbox, 'opencode', 'serve', '--stdio', '--port', '0'],
                                  cwd=work, env={**env, 'OPENCODE_PASSWORD': 'fixture-only'},
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True) as host:
                try:
                    assert select.select([host.stdout], [], [], 15)[0]
                    startup = json.loads(host.stdout.readline())
                    url = urlsplit(startup.get('url') or startup['origin'])
                    auth = dict(OPENCODE_PASSWORD=unquote(url.password or 'fixture-only'),
                                OPENCODE_USERNAME=unquote(url.username or 'opencode'))
                    oc = ('opencode', '--server', f'{url.scheme}://{url.hostname}:{url.port}')
                    tier = 'smart' if 'smart' in expected else 'genius'
                    out = cli(*oc, 'run', '--model', f'rproxy/{tier}', '--title', 'test',
                              '--format', 'json', 'hello', host=True, **auth)
                    assert ANSWER in out, out[-500:]
                    output = cli(*oc, 'models', host=True, **auth)
                    found = {name for name in names if f'rproxy/{name}' in output}
                    assert found == expected, ('opencode', found, output[-500:])
                    print('opencode', sorted(found), flush=True)
                finally:
                    host.terminate()
                    host.wait(timeout=10)

        def install():
            for client in ('omp', 'opencode'):
                cli(binary, 'install', client, host=True)

        def tools():
            server = daemon.server
            server.marker = work / 'marker.txt'
            server.marker.write_text(MARKER)
            server.RequestHandlerClass = ClientTools
            try:
                for command in [
                    ('omp', '--model', 'rproxy/triple', '--tools', 'read', '--auto-approve',
                     '--no-title', '--offline', '--no-lsp', '--no-pty', '--no-session', '-p'),
                    ('opencode', 'run', '--standalone', '--model', 'rproxy/triple',
                     '--title', 'test', '--auto', '--format', 'json'),
                ]:
                    server.calls = []
                    output = cli(*command, PROMPT, host=True)
                    assert ANSWER in output and len(server.calls) >= 2, command[0]
                    assert all(path == '/v1/responses' and body['model'] == GPT and
                               headers.get('x-meridian-profile') == 'grace'
                               for path, body, headers in server.calls)
                    follow_up = server.calls[-1][1]['input']
                    assert any(item.get('type') == 'function_call_output' and item['call_id'] == CALL_ID
                               and MARKER in json.dumps(item['output']) for item in follow_up)
                    print(command[0], 'refreshed plugin tool loop passed', flush=True)
            finally:
                server.RequestHandlerClass = UsageUpstream

        def swap(source):
            staging = binary.with_suffix('.next')
            shutil.copy2(source, staging)
            staging.replace(binary)

        assert cli(binary, '--version').strip() == 'rproxy 0.3.0'
        assert 'Usage' in cli(binary, 'aliases', '--catalog', ok=False)
        feed = json.loads(cli(binary, 'aliases', '--json'))
        assert {a['id'] for a in feed['aliases'] if a['status'] == 'mapped'} == {'ultra', 'genius'}
        install()
        plugins = home / 'data/rproxy/plugins'
        assert '--catalog' not in (plugins / 'omp/feed.ts').read_text()
        discover({'ultra', 'genius'})
        assert daemon.sent('ultra')[0] == CLAUDE
        daemon.ready('existing', ['preferred'])
        daemon.sent('existing', 'original', stream=True)
        sessions = store.read_bytes()
        assert daemon.binding('original')['committed']
        swap(candidate)
        assert json.loads(cli(binary, 'aliases', '--json')) == feed
        discover({'ultra', 'genius'})
        preview = cli(binary, 'settings', 'migrate', '--dry-run')
        assert path.read_bytes() == original and store.read_bytes() == sessions
        assert 'rproxy install omp' in preview and 'rproxy install opencode' in preview
        try:
            cli(binary, 'settings', 'migrate', '--yes')
            assert daemon.process.wait(10) == 0
            routes = json.loads(path.read_text())['routes']
            assert [t['model'] for t in routes['genius']['targets']] == ['auto', 'claude-backup']
            assert routes['smart']['targets'][0]['model'] == GPT
            assert routes['triple']['targets'] == OLD['routes']['triple']['preferred']
            assert routes['triple']['saving'] == SAVING
            assert 'version' in cli(published, 'aliases', '--json', ok=False)
            discover({'genius', 'smart'})
            install()
            assert '--catalog' in (plugins / 'omp/feed.ts').read_text()
            discover({'genius', 'smart', 'triple', 'existing'})
            daemon.ready('existing', ['preferred'])
            daemon.sent('existing', 'original', 'continue', stream=True)
            assert daemon.sent('ultra')[0] == daemon.sent('genius')[0] == CLAUDE
            daemon.ready('triple', ['preferred'] * 3)
            tools()
            for route in ('smart', 'triple'):
                replay(daemon, route)
            assert daemon.binding('triple')['held']
            cli(binary, 'stop')
            [backup] = path.parent.glob('settings.v0.*.json')
            session_backup = backup.with_name(backup.name.replace('settings.', 'session-routes.'))
            assert backup.read_bytes() == original and session_backup.read_bytes() == sessions
            assert store.read_bytes() != sessions
            shutil.copy2(backup, path)
            shutil.copy2(session_backup, store)
            swap(published)
            cli(binary, 'start')
            discover({'ultra', 'genius'})
            daemon.ready('existing', ['preferred'])
            daemon.sent('existing', 'original', 'continue', stream=True)
            assert daemon.sent('ultra')[0] == CLAUDE

            # Repeat with a real v0 daemon and break only the replacement environment.
            sessions = store.read_bytes()
            swap(candidate)
            failure = cli(binary, 'settings', 'migrate', '--yes', ok=False, MERIDIAN_ADDR='invalid')
            assert 'were migrated' in failure and 'did not start' in failure, failure
            assert json.loads(path.read_text())['version'] == 1
            assert 'stopped' in cli(binary, 'status')
            recovery = failure.split('while stopped, run ', 1)[1].split(' && rproxy start', 1)[0]
            assert 'session-routes.v0.' in recovery
            cli('sh', '-c', recovery)
            assert path.read_bytes() == original and store.read_bytes() == sessions
            swap(published)
            cli(binary, 'start')
            daemon.ready('existing', ['preferred'])
            daemon.sent('existing', 'original', 'continue', stream=True)
        finally:
            cli(binary, 'stop')


def replay(daemon, route):
    history = [{'role': 'user', 'content': 'Read marker'}]
    reasoning = {'type': 'reasoning', 'id': 'rs_fixture', 'summary': [], 'encrypted_content': 'opaque'}
    for turn in ('new', 'continue'):
        assert daemon.sent(route, route, turn, stream=True, tools=True, content=history)[0] == GPT
        body = daemon.state['last_request']
        assert body['input'] == history and body['tools'][0]['name'] == 'look'
        if route == 'triple':
            assert daemon.state['posts'][-1] == (GPT, 'grace')
        history += [reasoning, dict(CALL, name='look'), {'type': 'function_call_output', 'call_id': CALL['call_id'], 'output': 'ok'}]


if __name__ == '__main__':
    binaries = [Path(arg).resolve() for arg in sys.argv[1:]]
    pending_rollback(*binaries)
    run(*binaries)
    print('published v0.3.0 upgrade and rollback passed')
