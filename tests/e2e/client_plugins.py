"""Exercise the actual native hosts in temporary, credential-free profiles."""
import argparse
import json
import os
import subprocess
import shutil
import socket
import tempfile
import pty
import select
import shlex
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser()
parser.add_argument('binary')
parser.add_argument('--installation', choices=['native', 'rproxy'], required=True)
args = parser.parse_args()
binary = Path(args.binary).resolve()
assert binary.is_file(), f'missing rproxy executable: {binary}'
# The installed hosts, plus system tools. Nothing else, so no global rproxy leaks in.
HOST_PATH = os.pathsep.join(dict.fromkeys(
    [str(Path(path).parent) for path in map(shutil.which, ('omp', 'opencode')) if path]
    + ['/opt/homebrew/bin', '/usr/bin', '/bin']))
if args.installation == 'rproxy':
    with tempfile.TemporaryDirectory(prefix='rproxy layered ') as tmp:
        base = Path(tmp)
        env = {'HOME': tmp, 'PATH': HOST_PATH,
               'XDG_CONFIG_HOME': str(base / 'config'), 'XDG_DATA_HOME': str(base / 'data')}
        directory = base / 'config/opencode'
        directory.mkdir(parents=True)
        primary = directory / 'opencode.jsonc'
        sibling = directory / 'opencode.json'
        primary.write_text('{}\n')
        stale = json.dumps({'providers': {'rproxy': {'name':'rproxy', 'package':'@opencode/ai/providers/anthropic-compatible', 'settings':{'baseURL':'http://127.0.0.1:8788/v1','apiKey':'local-placeholder'}, 'models':{'stale':{'name':'stale','package':'@opencode/ai/providers/anthropic-compatible','capabilities':{'tools':True}}}}}})
        sibling.write_text(stale)
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode != 0 and str(sibling) in result.stderr, (result.stdout, result.stderr)
        assert primary.read_text() == '{}\n' and sibling.read_text() == stale
        assert not (base / 'data').exists()
        sibling.write_text('{}\n')
        project = base / '.opencode/opencode.jsonc'
        project.parent.mkdir()
        project.write_text('{"plugins":[{"package":"rproxy-opencode@1.0.0"}]}')
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode != 0 and str(project) in result.stderr, (result.stdout, result.stderr)
        assert primary.read_text() == '{}\n' and not (base / 'data').exists()
        project.write_text('{}')
        override = base / 'custom.jsonc'
        override.write_text('{}')
        sibling.write_text(stale)
        override_env = dict(env, OPENCODE_CONFIG=str(override))
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=override_env, text=True, capture_output=True)
        assert result.returncode != 0 and str(sibling) in result.stderr, (result.stdout, result.stderr)
        assert override.read_text() == '{}' and sibling.read_text() == stale and not (base / 'data').exists()
        sibling.write_text('{}\n')
        inline_env = dict(env, OPENCODE_CONFIG_CONTENT=stale)
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=inline_env, text=True, capture_output=True)
        assert result.returncode != 0 and 'OPENCODE_CONFIG_CONTENT' in result.stderr, (result.stdout, result.stderr)
        assert primary.read_text() == '{}\n' and sibling.read_text() == '{}\n' and not (base / 'data').exists()
        inline_env['OPENCODE_CONFIG_CONTENT'] = '{"plugins":["rproxy-opencode"]}'
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=inline_env, text=True, capture_output=True)
        assert result.returncode != 0 and 'OPENCODE_CONFIG_CONTENT' in result.stderr, (result.stdout, result.stderr)
        assert primary.read_text() == '{}\n' and not (base / 'data').exists()
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode == 0, (result.stdout, result.stderr)
        # This host only lists models. Keep its plugin from leaving a server behind.
        subprocess.run([str(binary), 'stop'], env=env, check=True, capture_output=True)
        host = subprocess.run(['opencode', '--standalone', 'models'], cwd=base, env=env, text=True, capture_output=True, timeout=60)
        assert host.returncode == 0 and 'rproxy/stale' not in host.stdout, (host.stdout, host.stderr)
    with tempfile.TemporaryDirectory(prefix='rproxy install ') as tmp:
        base = Path(tmp)
        standalone = base / 'bin/rproxy'
        standalone.parent.mkdir()
        shutil.copy2(binary, standalone)
        # Its own port, so that a server the plugin starts never takes yours.
        with socket.socket() as free:
            free.bind(('127.0.0.1', 0))
            address = f'127.0.0.1:{free.getsockname()[1]}'
        env = {'HOME': tmp, 'PATH': HOST_PATH, 'TERM': 'dumb', 'PROXY_ADDR': address,
               'XDG_CONFIG_HOME': str(base / 'config'), 'XDG_DATA_HOME': str(base / 'data')}
        def install(*arguments):
            return subprocess.run([str(standalone), 'install', *arguments],
                                  cwd=base, env=env, text=True, capture_output=True)
        result = install('opencode', '--dry-run')
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert not (base / 'config').exists() and not (base / 'data').exists()
        result = install()
        assert result.returncode != 0 and not (base / 'config').exists() and not (base / 'data').exists()
        result = install('opencode')
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert 'rproxy provider connect' in result.stdout
        assert (base / 'data/rproxy/plugins/opencode/index.ts').is_file()
        assert (base / 'data/rproxy/plugins/omp/index.ts').is_file()
        assert (base / 'data/rproxy/plugins/omp/feed.ts').is_file()
        assert (base / 'data/rproxy/plugins/omp/skills/rproxy/SKILL.md').is_file()
        assert not (base / 'config/rproxy/settings.json').exists()
        config = base / 'config/opencode/opencode.jsonc'
        contents = config.read_text()
        assert str(standalone) in contents and str(base / 'data/rproxy/plugins/opencode') in contents
        result = install('opencode')
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert config.read_text() == contents
        moved = base / 'new binary/rproxy'
        moved.parent.mkdir()
        shutil.copy2(standalone, moved)
        result = subprocess.run([str(moved), 'install', 'opencode'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode == 0 and str(moved) in config.read_text(), (result.stdout, result.stderr)
        result = install('opencode')
        assert result.returncode == 0 and str(standalone) in config.read_text(), (result.stdout, result.stderr)
        config.write_text('{"plugins":[{"package":"rproxy-opencode"}]}')
        old_config = config.read_text()
        result = install('opencode')
        assert result.returncode != 0 and config.read_text() == old_config
        config.write_text(contents)
        managed_entry = base / 'data/rproxy/plugins/opencode/index.ts'
        canonical_entry = (ROOT / 'plugins/opencode/index.ts').read_bytes()
        managed_entry.write_text('// older managed asset\n')
        result = install('opencode')
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert managed_entry.read_bytes() == canonical_entry and config.read_text() == contents
        extra = base / 'data/rproxy/plugins/omp/my-file'
        extra.write_text('leave me alone')
        result = install('opencode')
        assert result.returncode != 0 and extra.read_text() == 'leave me alone'
        extra.unlink()
        config.write_text('''{
 // keep this comment
 "providers": {"other": {}, "rproxy": {"name":"rproxy", "package":"@opencode/ai/providers/anthropic-compatible", "settings":{"baseURL":"http://127.0.0.1:8788/v1", "apiKey":"local-placeholder"}, "models":{}}},
 "plugins": []
}''')
        result = install('opencode', '--dry-run')
        assert result.returncode == 0 and 'rproxy' in config.read_text(), (result.stdout, result.stderr)
        result = install('opencode')
        assert result.returncode == 0, (result.stdout, result.stderr)
        migrated = config.read_text()
        assert '// keep this comment' in migrated and '"other"' in migrated
        assert '"providers": {"other": {}, "rproxy"' not in migrated
        def client(*args):
            result = subprocess.run(args, cwd=base, env=env, text=True, capture_output=True, timeout=60)
            assert result.returncode == 0, (args, result.stdout, result.stderr)
            return result.stdout + result.stderr
        assert 'rproxy/genius' not in client('opencode', '--standalone', 'models')
        result = install('omp')
        assert result.returncode == 0, (result.stdout, result.stderr)
        result = install('omp')
        assert result.returncode == 0, (result.stdout, result.stderr)
        result = subprocess.run([str(standalone), 'alias', 'set', 'genius', '--primary', 'meridian/opus'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert 'rproxy/genius' in client('opencode', '--standalone', 'models')
        assert 'genius' in client('omp', 'models', 'list')
        assert 'rproxy: Inspect and configure rproxy routes and connections.' in client('omp', 'render-system', '-p', '--model', 'rproxy/genius', '--no-project')
        subprocess.run([str(standalone), 'stop'], env=env, check=True, capture_output=True)
    with tempfile.TemporaryDirectory(prefix='rproxy conflict ') as tmp:
        base = Path(tmp)
        env = {'HOME': tmp, 'PATH': HOST_PATH,
               'XDG_CONFIG_HOME': str(base / 'config'), 'XDG_DATA_HOME': str(base / 'data')}
        unowned = base / 'data/rproxy/plugins/omp'
        unowned.mkdir(parents=True)
        (unowned / 'mine').write_text('keep')
        result = subprocess.run([str(binary), 'install', 'opencode'], cwd=base, env=env,
                                text=True, capture_output=True)
        assert result.returncode != 0
        assert (unowned / 'mine').read_text() == 'keep'
    with tempfile.TemporaryDirectory(prefix='rproxy omp ') as tmp:
        base = Path(tmp)
        fakebin = base / 'bin'
        fakebin.mkdir()
        omp = fakebin / 'omp'
        omp.write_text('#!/bin/sh\nif [ "$2" = list ]; then echo \'{"npm":[],"marketplace":[]}\'; fi\n')
        omp.chmod(0o755)
        env = {'HOME': tmp, 'PATH': f'{fakebin}:/usr/bin:/bin',
               'XDG_CONFIG_HOME': str(base / 'config'), 'XDG_DATA_HOME': str(base / 'data')}
        models = base / '.omp/agent/models.yml'
        models.parent.mkdir(parents=True)
        models.write_text('''# retain me
providers:
  other: {apiKey: keep}
  rproxy:
    baseUrl: http://127.0.0.1:8788
    api: anthropic-messages
    apiKey: local-placeholder
    headers: {x-meridian-agent: pi}
    models: []
''')
        before = models.read_text()
        result = subprocess.run([str(binary), 'install', 'omp', '--dry-run'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode == 0 and models.read_text() == before, (result.stdout, result.stderr)
        result = subprocess.run([str(binary), 'install', 'omp'], cwd=base, env=env, text=True, capture_output=True)
        assert result.returncode == 0, (result.stdout, result.stderr)
        assert '# retain me' in models.read_text() and 'other:' in models.read_text() and '  rproxy:' not in models.read_text()
        env.update(MERIDIAN_ADDR='127.0.0.1:1', RPROXY_TEST_LOGIN_STATUS='absent')
        def terminal(inputs, client_env=env):
            master, slave = pty.openpty()
            proc = subprocess.Popen([str(binary), 'install'], cwd=base, env=client_env,
                                    stdin=slave, stdout=slave, stderr=slave)
            os.close(slave)
            output = b''
            try:
                os.write(master, inputs.encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([master], [], [], .1)[0]:
                        try:
                            chunk = os.read(master, 65536)
                        except OSError:
                            break
                        if not chunk:
                            break
                        output += chunk
                    elif proc.poll() is not None:
                        break
                proc.wait(timeout=max(.1, deadline - time.monotonic()))
                assert proc.returncode == 0, output.decode(errors='replace')
                return output.decode(errors='replace')
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                os.close(master)
        menu_home = base / 'menu-only'
        menu_home.mkdir()
        bin_dir = menu_home / 'bin'
        bin_dir.mkdir()
        for name in ('omp', 'opencode', 'pi', 'codex'):
            stub = bin_dir / name
            stub.write_text('#!/bin/sh\nexit 1\n')
            stub.chmod(0o755)
        menu_env = dict(env, HOME=str(menu_home), PATH=str(bin_dir),
                        XDG_DATA_HOME=str(menu_home / 'data'), XDG_CONFIG_HOME=str(menu_home / 'config'))
        output = terminal('\n', menu_env)
        for option in ('1. OMP', '2. OpenCode', '3. Pi', '4. Codex CLI'):
            assert option in output, output
        assert list(menu_home.iterdir()) == [bin_dir]
        help_text = subprocess.check_output([binary, '--help'], env=menu_env, text=True)
        assert '--catalog' in help_text and 'Pi, or Codex CLI' in help_text, help_text
        settings = base / 'config/rproxy/settings.json'
        terminal('1\nq\n')
        assert not settings.exists()
        terminal('1\nmeridian\ne\ngenius\ns\nmeridian/opus\nk\ns\nf\ny\n')
        assert json.loads(settings.read_text())['routes']['genius']['targets'] == [{'connection':'meridian','model':'opus'}]
    print('standalone installer passed')
    raise SystemExit(0)
for host in ('omp', 'opencode'):
    package = ROOT / 'plugins' / host
    assert (package / 'package.json').is_file(), f'{host} native package manifest is missing'
    assert (package / 'index.ts').is_file(), f'{host} native entry point is missing'

with tempfile.TemporaryDirectory(prefix='rproxy-native-') as tmp:
    base = Path(tmp)
    env = {'HOME': tmp, 'PATH': f'{binary.parent}:{HOST_PATH}', 'TERM': 'dumb'}
    for key in ('CONFIG', 'DATA', 'CACHE', 'STATE'):
        folder = base / key.lower()
        folder.mkdir()
        env[f'XDG_{key}_HOME'] = str(folder)
    work = base / 'work'
    work.mkdir()
    def run(*cmd):
        p = subprocess.run(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=30)
        assert p.returncode == 0, (cmd, p.stdout, p.stderr)
        return p.stdout + p.stderr
    def cli(*args):
        return run(str(binary), *args)
    # These hosts only list models. Keep their plugins from leaving a server behind.
    cli('stop')
    def omp():
        return run('omp', 'models', 'list')
    assert not (base / 'config/rproxy/settings.json').exists()
    run('omp', 'plugin', 'link', str(ROOT / 'plugins/omp'), '--scope=user')
    listing = json.loads(run('omp', 'plugin', 'list', '--json'))
    assert 'rproxy-omp' in json.dumps(listing)
    initial = omp()
    assert 'genius' not in initial
    assert initial.count('rproxy provider connect') == 1
    assert not (base / 'config/rproxy/settings.json').exists()
    cli('alias', 'set', 'genius', '--primary', 'meridian/opus')
    cli('alias', 'set', 'custom', '--primary', 'meridian/sonnet')
    models = omp()
    assert 'genius' in models and 'custom' in models, models
    static_path = base / '.omp/agent/models.yml'
    static_path.write_text('''providers:
  rproxy:
    baseUrl: http://127.0.0.1:8788
    api: anthropic-messages
    apiKey: fixture
    models:
      - id: stale
  other:
    baseUrl: http://127.0.0.1:8788
    api: anthropic-messages
    apiKey: fixture
    models:
      - id: untouched
''')
    merged = omp()
    assert 'stale' in merged and 'untouched' in merged and 'genius' in merged
    static_path.write_text('''providers:
  other:
    baseUrl: http://127.0.0.1:8788
    api: anthropic-messages
    apiKey: fixture
    models:
      - id: untouched
''')
    refreshed = omp()
    assert 'stale' not in refreshed and 'untouched' in refreshed and 'genius' in refreshed
    rendered = run('omp', 'render-system', '-p', '--model', 'rproxy/genius', '--no-project')
    assert 'rproxy: Inspect and configure rproxy routes and connections.' in rendered
    settings_path = base / 'config/rproxy/settings.json'
    settings = json.loads(settings_path.read_text())
    del settings['routes']['custom']
    settings_path.write_text(json.dumps(settings))
    cli('alias', 'set', 'genius', '--fallback', 'chatgpt/model')
    cli('alias', 'set', 'fresh', '--primary', 'meridian/sonnet')
    settings = json.loads(settings_path.read_text())
    settings['connections'].update({'cloud': {'provider': 'ollama-cloud'}, 'go': {'provider': 'opencode-go'}})
    settings['routes'].update({
        'named-messages': {'targets': [{'connection': 'cloud', 'model': 'fixture'},
                                       {'connection': 'go', 'model': 'fixture'}]},
        'named-responses': {'targets': [{'connection': 'cloud', 'model': 'fixture'},
                                        {'connection': 'chatgpt', 'model': 'fixture'}]},
    })
    settings_path.write_text(json.dumps(settings))
    expected = {'genius', 'fresh', 'named-messages', 'named-responses'}
    assert expected == {row['id'] for row in json.loads(cli('aliases', '--catalog'))['models']}
    import re
    reloaded = omp()
    section = reloaded.split('rproxy (', 1)[1]
    actual = set(re.findall(r'^│\s+([A-Za-z0-9._-]+)\s+│', section, re.M)) - {'model'}
    assert actual == expected, (actual, expected)
    (work / 'opencode.json').write_text(json.dumps({
        'plugins': [str(ROOT / 'plugins/opencode')],
        'providers': {
            'rproxy': {'name':'old', 'package':'@opencode/ai/providers/anthropic-compatible', 'settings':{'baseURL':'http://127.0.0.1:8788/v1','apiKey':'fixture'}, 'models':{'stale':{'name':'stale'}}},
            'other': {'name':'other', 'package':'@opencode/ai/providers/anthropic-compatible', 'settings':{'baseURL':'http://127.0.0.1:8788/v1','apiKey':'fixture'}, 'models':{'untouched':{'name':'untouched'}}},
        },
    }))
    output = run('opencode', '--standalone', 'models')
    actual = set(re.findall(r'^rproxy/([^\s]+)', output, re.M))
    assert actual == expected | {'stale'}, (actual, expected)
    assert 'other/untouched' in output
    config = json.loads((work / 'opencode.json').read_text())
    del config['providers']['rproxy']
    (work / 'opencode.json').write_text(json.dumps(config))
    output = run('opencode', '--standalone', 'models')
    actual = set(re.findall(r'^rproxy/([^\s]+)', output, re.M))
    assert actual == expected and 'other/untouched' in output, (actual, expected)
# Native installation and generated installation override both work without a
# globally installed rproxy on PATH. The missing-native case is diagnostic.
with tempfile.TemporaryDirectory(prefix='rproxy-no-path-') as tmp:
    base = Path(tmp)
    env = {'HOME':tmp, 'PATH':HOST_PATH, 'TERM':'dumb'}
    for key in ('CONFIG', 'DATA', 'CACHE', 'STATE'):
        folder = base / key.lower()
        folder.mkdir()
        env[f'XDG_{key}_HOME'] = str(folder)
    work = base / 'work'
    work.mkdir()
    def no_path_run(*cmd):
        p = subprocess.run(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=30)
        assert p.returncode == 0, (cmd, p.stdout, p.stderr)
        return p.stdout + p.stderr
    no_path_run(str(binary), 'alias', 'set', 'genius', '--primary', 'meridian/opus')
    no_path_run(str(binary), 'stop')
    omp_package = base / 'omp-package'
    shutil.copytree(ROOT / 'plugins/omp', omp_package)
    no_path_run('omp', 'plugin', 'link', str(omp_package), '--scope=user')
    missing = no_path_run('omp', 'models', 'list')
    assert 'Put rproxy on PATH' in missing, missing
    fake = base / 'feed'
    origin = 'http://127.0.0.1:8788'
    legacy_row = {'id': 'legacy-fixture', 'label': 'Legacy Fixture', 'status': 'mapped',
                  'primary': {'provider': 'meridian', 'model': 'opus'}, 'fallback': None,
                  'transport': 'anthropic-messages'}
    legacy = {'schema_version': 1, 'gateway': origin, 'aliases': [legacy_row]}
    old_usage = 'Error: "Usage: rproxy aliases [--json | defaults [--dry-run]] | alias set ALIAS ..."'

    def put_feed(catalog, legacy=legacy):
        if catalog is None:
            catalog_command = 'printf "%s\n" ' + shlex.quote(old_usage) + ' >&2; exit 1'
        else:
            catalog_command = 'printf "%s\n" ' + shlex.quote(json.dumps(catalog))
        legacy_command = 'printf "%s\n" ' + shlex.quote(json.dumps(legacy))
        fake.write_text('#!/bin/sh\nif [ "$2" = "--catalog" ]; then\n'
                        + catalog_command + '\nelse\n' + legacy_command + '\nfi\n')
        fake.chmod(0o755)
        return no_path_run('omp', 'models', 'list')

    (omp_package / 'rproxy-install.json').write_text(json.dumps({'rproxyExecutable':str(fake)}))
    assert 'legacy-fixture' in put_feed(None)
    assert 'legacy-fixture' in put_feed({'schema_version': 2})
    invalid_row = {**legacy_row, 'primary': None}
    invalid_legacy = put_feed(None, {**legacy, 'aliases': [invalid_row]})
    assert 'Invalid rproxy alias row' in invalid_legacy, invalid_legacy
    catalog = {'schema_version': 1, 'gateway': origin, 'models': [
        {'id': 'future-only', 'label': 'Future', 'capabilities': {'transports': ['future']}},
        {'id': 'supported-fixture', 'label': 'Supported',
         'capabilities': {'transports': ['future', 'openai-responses']}},
    ]}
    supported = put_feed(catalog)
    assert 'supported-fixture' in supported and 'future-only' not in supported and 'legacy-fixture' not in supported, supported
    assert 'Invalid rproxy catalog row' in put_feed({**catalog, 'models': catalog['models'] * 2})
    assert 'Invalid rproxy gateway' in put_feed({**catalog, 'gateway': 'https://example.test'})
    assert 'Invalid rproxy catalog transports' in put_feed({**catalog, 'models': [
        {'id': 'empty', 'label': 'Empty', 'capabilities': {'transports': []}},
    ]})
    (omp_package / 'rproxy-install.json').write_text(json.dumps({'rproxyExecutable':str(binary)}))
    installed = no_path_run('omp', 'models', 'list')
    assert 'genius' in installed, installed
    (work / 'opencode.json').write_text(json.dumps({'plugins':[{'package':str(ROOT / 'plugins/opencode'), 'options':{'rproxyExecutable':str(binary)}}]}))
    installed = no_path_run('opencode', '--standalone', '--print-logs', 'models')
    assert 'rproxy/genius' in installed, installed
print('native host discovery passed')

# A deterministic local server stands in for the gateway. It asks each host to
# read a real fixture file, then answers; no provider credentials are involved.
import select
import threading
from urllib.parse import urlsplit
from http.server import BaseHTTPRequestHandler
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

def assert_messages_tool_link(body):
    blocks = [block for message in body['messages'] for block in (message.get('content') if isinstance(message.get('content'), list) else []) if isinstance(block, dict)]
    uses = {block['id'] for block in blocks if block.get('type') == 'tool_use'}
    results = [block for block in blocks if block.get('type') == 'tool_result']
    assert any(block.get('tool_use_id') in uses and 'rproxy-wire-marker' in json.dumps(block.get('content')) for block in results), [(block.get('type'), block.get('id'), block.get('tool_use_id')) for block in blocks]

def assert_responses_tool_link(body):
    items = body['input']
    uses = {item['call_id'] for item in items if item.get('type') == 'function_call'}
    results = [item for item in items if item.get('type') == 'function_call_output']
    assert any(item.get('call_id') in uses and 'rproxy-wire-marker' in json.dumps(item.get('output')) for item in results), [(item.get('type'), item.get('call_id')) for item in items]
    assert all(item.get('type') != 'item_reference' for item in items)

class Gateway(BaseHTTPRequestHandler):
    calls = []
    def log_message(self, *_):
        pass
    def do_POST(self):
        length = int(self.headers['content-length'])
        body = json.loads(self.rfile.read(length))
        self.calls.append((self.path, dict(self.headers), body))
        if urlsplit(self.path).path == '/v1/responses':
            history = body.get('input', [])
            has_result = any(item.get('type') == 'function_call_output' for item in history if isinstance(item, dict))
            has_second = 'second turn marker' in json.dumps(history)
            self.send_response(200)
            self.send_header('content-type', 'text/event-stream')
            self.end_headers()
            def emit(kind, **fields):
                self.wfile.write(f'event: {kind}\ndata: {json.dumps(dict(type=kind, **fields))}\n\n'.encode())
            response = {'id':'resp_fixture','object':'response','created_at':1,'model':body['model'],'status':'in_progress','output':[],'error':None,'incomplete_details':None}
            emit('response.created', response=response)
            if not has_result and not has_second:
                arguments = json.dumps({'path':str(Path(self.server.work) / 'marker.txt')})
                item = {'id':'fc_fixture','type':'function_call','status':'completed','call_id':'call_read_fixture','name':'read','arguments':arguments}
                emit('response.output_item.added', output_index=0, item={**item, 'status':'in_progress', 'arguments':''})
                emit('response.function_call_arguments.delta', item_id='fc_fixture', output_index=0, delta=arguments)
                emit('response.function_call_arguments.done', item_id='fc_fixture', output_index=0, arguments=arguments)
            else:
                item = {'id':'msg_fixture','type':'message','role':'assistant','status':'completed','content':[{'type':'output_text','text':'fixture complete','annotations':[]}]}
                emit('response.output_item.added', output_index=0, item={**item, 'status':'in_progress', 'content':[]})
                emit('response.content_part.added', item_id='msg_fixture', output_index=0, content_index=0, part={'type':'output_text','text':'','annotations':[]})
                emit('response.output_text.delta', item_id='msg_fixture', output_index=0, content_index=0, delta='fixture complete')
                emit('response.output_text.done', item_id='msg_fixture', output_index=0, content_index=0, text='fixture complete')
                emit('response.content_part.done', item_id='msg_fixture', output_index=0, content_index=0, part=item['content'][0])
            emit('response.output_item.done', output_index=0, item=item)
            response.update(status='completed', output=[item], usage={'input_tokens':1,'output_tokens':1,'total_tokens':2,'input_tokens_details':{'cached_tokens':0},'output_tokens_details':{'reasoning_tokens':0}})
            emit('response.completed', response=response)
            return
        messages = body.get('messages', [])
        has_result = any(isinstance(m.get('content'), list) and any(x.get('type') == 'tool_result' for x in m['content'] if isinstance(x, dict)) for m in messages)
        has_second = any('second turn marker' in json.dumps(m) for m in messages)
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        def send(event, value):
            self.wfile.write(f'event: {event}\ndata: {json.dumps(value)}\n\n'.encode())
        send('message_start', {'type':'message_start','message':{'id':'msg_test','type':'message','role':'assistant','model':body['model'],'content':[],'stop_reason':None,'stop_sequence':None,'usage':{'input_tokens':1,'output_tokens':1}}})
        if not has_result and not has_second:
            send('content_block_start', {'type':'content_block_start','index':0,'content_block':{'type':'tool_use','id':'tool_read_fixture','name':'read','input':{}}})
            send('content_block_delta', {'type':'content_block_delta','index':0,'delta':{'type':'input_json_delta','partial_json':json.dumps({'path':str(Path(self.server.work) / 'marker.txt')})}})
            send('content_block_stop', {'type':'content_block_stop','index':0})
            reason = 'tool_use'
        else:
            send('content_block_start', {'type':'content_block_start','index':0,'content_block':{'type':'text','text':''}})
            send('content_block_delta', {'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':'fixture complete'}})
            send('content_block_stop', {'type':'content_block_stop','index':0})
            reason = 'end_turn'
        send('message_delta', {'type':'message_delta','delta':{'stop_reason':reason,'stop_sequence':None},'usage':{'output_tokens':1}})
        send('message_stop', {'type':'message_stop'})

with tempfile.TemporaryDirectory(prefix='rproxy-wire-') as tmp, LoopbackServer(('127.0.0.1', 0), Gateway) as server:
    server.work = tmp
    Path(tmp, 'marker.txt').write_text('rproxy-wire-marker')
    env = {'HOME':tmp,'PATH':f'{binary.parent}:{HOST_PATH}','TERM':'dumb','PROXY_ADDR':f'127.0.0.1:{server.server_port}'}
    for key in ('CONFIG','DATA','CACHE','STATE'):
        folder = Path(tmp, key.lower())
        folder.mkdir()
        env[f'XDG_{key}_HOME'] = str(folder)
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        def wire_run(*cmd):
            p = subprocess.run(cmd, cwd=tmp, env=env, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=40)
            assert p.returncode == 0, (cmd, p.stdout, p.stderr)
            return p.stdout + p.stderr
        wire_run(str(binary), 'alias', 'set', 'genius', '--primary', 'meridian/opus')
        wire_run('omp', 'plugin', 'link', str(ROOT / 'plugins/omp'), '--scope=user')
        session = '3b4e6504-8526-4b9e-8503-d512a2d183ca'
        opts = ['omp', '--model', 'rproxy/genius', '--session-id', session, '--tools', 'read', '--auto-approve', '--no-title', '--offline', '--no-lsp', '--no-pty', '-p']
        wire_run(*opts, 'Read marker.txt')
        wire_run(*opts, 'second turn marker')
        calls = Gateway.calls
        assert len(calls) >= 3, calls
        assert all(urlsplit(path).path == '/v1/messages' for path, _, _ in calls), [path for path, _, _ in calls]
        assert_messages_tool_link(calls[1][2])
        assert 'second turn marker' in json.dumps(calls[-1][2])
        headers = [{k.lower(): v for k, v in h.items()} for _, h, _ in calls]
        assert all(h.get('x-session-id') == session for h in headers), [h.get('x-session-id') for h in headers]
        fresh = 'ad770780-910d-4c12-8d94-5925a5f40018'
        fresh_opts = opts.copy()
        fresh_opts[fresh_opts.index(session)] = fresh
        wire_run(*fresh_opts, 'Read marker.txt')
        assert Gateway.calls[-1][1].get('x-session-id') == fresh
        Gateway.calls.clear()
        wire_run(str(binary), 'alias', 'set', 'genius', '--fallback', 'chatgpt/model')
        response_session = '30776c98-caa0-47a3-b50d-49995b6e4567'
        response_opts = opts.copy()
        response_opts[response_opts.index(session)] = response_session
        wire_run(*response_opts, 'Read marker.txt')
        wire_run(*response_opts, 'second turn marker')
        calls = Gateway.calls
        assert len(calls) >= 3, len(calls)
        assert all(urlsplit(path).path == '/v1/responses' for path, _, _ in calls), [path for path, _, _ in calls]
        for _, _, body in calls:
            assert body.get('store') is False and 'previous_response_id' not in body
        assert_responses_tool_link(calls[1][2])
        assert 'second turn marker' in json.dumps(calls[-1][2])
        wire_run(str(binary), 'alias', 'set', 'genius', '--no-fallback')
        Gateway.calls.clear()
        server.host = 'opencode'
        Path(tmp, 'opencode.json').write_text(json.dumps({
            'plugins':[str(ROOT / 'plugins/opencode')],
            'providers':{'other':{'name':'other', 'package':'@opencode/ai/providers/anthropic-compatible', 'settings':{'baseURL':f'http://127.0.0.1:{server.server_port}/v1','apiKey':'fixture'}, 'models':{'untouched':{'name':'untouched'}}}},
        }))
        env['OPENCODE_PASSWORD'] = 'fixture-only'
        with subprocess.Popen(['opencode', 'serve', '--stdio', '--port', '0'], cwd=tmp, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as host:
            try:
                ready, _, _ = select.select([host.stdout], [], [], 15)
                assert ready, 'OpenCode server did not report readiness'
                startup = json.loads(host.stdout.readline())
                url = startup.get('url') or startup.get('origin')
                parts = urlsplit(url)
                if parts.password:
                    from urllib.parse import unquote
                    env['OPENCODE_PASSWORD'] = unquote(parts.password)
                    env['OPENCODE_USERNAME'] = unquote(parts.username)
                    url = f'{parts.scheme}://{parts.hostname}:{parts.port}'
                wire_run('opencode', '--server', url, 'models')
                skills = json.loads(wire_run('opencode', '--server', url, 'api', 'GET', '/api/skill'))['data']
                skill = next(item for item in skills if item.get('name') == 'rproxy')
                assert skill['content'] == (ROOT / 'plugins/omp/skills/rproxy/SKILL.md').read_text()
                assert Path(skill['path']).resolve() == (ROOT / 'plugins/omp/skills/rproxy/SKILL.md').resolve()
                output = wire_run('opencode', '--server', url, 'run', '--model', 'rproxy/genius', '--format', 'json', '--auto', 'Read marker.txt')
                events = [json.loads(line) for line in output.splitlines() if line.startswith('{')]
                session_id = next(event['sessionID'] for event in events if 'sessionID' in event)
                wire_run('opencode', '--server', url, 'run', '--model', 'rproxy/genius', '--session', session_id, '--auto', 'second turn marker')
                all_calls = Gateway.calls
                def lower_headers(call):
                    return {k.lower(): v for k, v in call[1].items()}
                calls = [call for call in all_calls if lower_headers(call).get('x-opencode-session') == session_id]
                def summary(call):
                    blocks = [block for message in call[2].get('messages', []) for block in (message.get('content') if isinstance(message.get('content'), list) else []) if isinstance(block, dict)]
                    return {'headers': {k: v for k, v in lower_headers(call).items() if k in ('x-opencode-session', 'x-meridian-source', 'x-meridian-agent')}, 'blocks': [(b.get('type'), b.get('id') or b.get('tool_use_id'), str(b.get('content', ''))[:160]) for b in blocks]}
                assert len(calls) >= 3, [summary(c) for c in all_calls]
                assert all(urlsplit(path).path == '/v1/messages' for path, _, _ in calls), [path for path, _, _ in calls]
                linked = [c for c in calls if 'rproxy-wire-marker' in json.dumps(c[2])]
                assert linked, [summary(c) for c in all_calls]
                assert_messages_tool_link(linked[0][2])
                assert 'second turn marker' in json.dumps(calls[-1][2])
                for call in all_calls:
                    h = lower_headers(call)
                    if h.get('x-meridian-source', '').startswith('subagent-'):
                        assert not any(key in h for key in ('x-opencode-session', 'x-session-affinity', 'x-session-id', 'session-id', 'session_id')), summary(call)
                output = wire_run('opencode', '--server', url, 'run', '--model', 'rproxy/genius', '--format', 'json', '--auto', 'second turn marker')
                fresh_events = [json.loads(line) for line in output.splitlines() if line.startswith('{')]
                fresh_session = next(event['sessionID'] for event in fresh_events if 'sessionID' in event)
                assert fresh_session != session_id
                assert any(lower_headers(c).get('x-opencode-session') == fresh_session for c in Gateway.calls)
                wire_run('opencode', '--server', url, 'run', '--model', 'other/untouched', '--auto', 'second turn marker')
                unrelated = [c for c in Gateway.calls if c[2].get('model') == 'untouched']
                assert unrelated
                assert all('x-meridian-agent' not in lower_headers(c) and 'x-meridian-source' not in lower_headers(c) for c in unrelated)
            finally:
                host.terminate()
                host.wait(timeout=5)
        wire_run(str(binary), 'alias', 'set', 'genius', '--fallback', 'chatgpt/model')
        Gateway.calls.clear()
        Path(tmp, 'opencode.json').write_text(json.dumps({'plugins':[str(ROOT / 'plugins/opencode')]}))
        with subprocess.Popen(['opencode', 'serve', '--stdio', '--port', '0'], cwd=tmp, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as host:
            try:
                ready, _, _ = select.select([host.stdout], [], [], 15)
                assert ready, 'OpenCode server did not report readiness'
                startup = json.loads(host.stdout.readline())
                url = startup.get('url') or startup.get('origin')
                parts = urlsplit(url)
                if parts.password:
                    from urllib.parse import unquote
                    env['OPENCODE_PASSWORD'] = unquote(parts.password)
                    env['OPENCODE_USERNAME'] = unquote(parts.username)
                    url = f'{parts.scheme}://{parts.hostname}:{parts.port}'
                wire_run('opencode', '--server', url, 'models')
                output = wire_run('opencode', '--server', url, 'run', '--model', 'rproxy/genius', '--format', 'json', '--auto', 'Read marker.txt')
                events = [json.loads(line) for line in output.splitlines() if line.startswith('{')]
                session_id = next(event['sessionID'] for event in events if 'sessionID' in event)
                wire_run('opencode', '--server', url, 'run', '--model', 'rproxy/genius', '--session', session_id, '--auto', 'second turn marker')
                calls = [call for call in Gateway.calls if lower_headers(call).get('x-opencode-session') == session_id]
                assert len(calls) >= 3, [(c[0], lower_headers(c).get('x-meridian-source')) for c in Gateway.calls]
                assert all(urlsplit(path).path == '/v1/responses' for path, _, _ in calls), [path for path, _, _ in calls]
                for _, _, body in calls:
                    assert body.get('store') is False and 'previous_response_id' not in body, list(body)
                linked = [c for c in calls if 'rproxy-wire-marker' in json.dumps(c[2])]
                assert linked
                assert_responses_tool_link(linked[0][2])
                assert 'second turn marker' in json.dumps(calls[-1][2])
                assert all(lower_headers(c).get('session-id') == session_id for c in calls)
            finally:
                host.terminate()
                host.wait(timeout=5)
    finally:
        server.shutdown()
        thread.join()
print('OMP and OpenCode Messages and Responses wire fixture passed')
