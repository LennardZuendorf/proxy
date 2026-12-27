"""Install a dedicated Codex profile and optionally run a real Responses tool round trip.

Run: python3 tests/integration/codex_profile.py target/debug/rproxy [--codex /path/to/codex]
"""

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import tomllib
from http.server import BaseHTTPRequestHandler
from urllib.parse import urlsplit
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


MARKER = 'rproxy-fixture-marker-f8731b'
CALL_ID = 'call_rproxy_fixture'
CIPHERTEXT = 'Zml4dHVyZS1yZWFzb25pbmctc3RhdGU='
ACK = 'rproxy fixture finished'
PROFILE = 'rproxy.config.toml'
PROVIDER = 'rproxy-local'
UPSTREAM_MODEL = 'fixture-gpt'


def environment(root):
    return {'PATH': os.environ['PATH'], 'HOME': str(root), 'TMPDIR': str(root),
            'XDG_CONFIG_HOME': str(root / 'config'), 'CODEX_HOME': str(root / 'Codex home with spaces')}


def write(env, settings):
    path = Path(env['XDG_CONFIG_HOME']) / 'rproxy/settings.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(settings))


def configure(env, routes):
    write(env, {
        'version': 1,
        'connections': {'gpt': {'provider': 'chatgpt'}, 'seat': {'provider': 'meridian'}},
        'routes': routes,
    })


def route(*connections, model=UPSTREAM_MODEL):
    return {'targets': [{'connection': connection, 'model': model} for connection in connections or ['gpt']]}


def install(binary, env, *args, error=None):
    result = subprocess.run([binary, 'install', 'codex', *args], env=env, cwd=env['HOME'],
                            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15)
    if error is None:
        assert result.returncode == 0, (result.stdout, result.stderr)
    else:
        assert result.returncode != 0 and error in result.stderr, (result.stdout, result.stderr)
    return result.stdout + result.stderr


def check_install(binary):
    with tempfile.TemporaryDirectory(prefix='rproxy-codex-install ') as tmp:
        env = environment(Path(tmp))
        home = Path(env['CODEX_HOME'])
        target = home / PROFILE
        configure(env, {'zulu': route(), 'alpha': route()})
        preview = install(binary, env, '--dry-run')
        assert str(target) in preview and 'alpha' in preview and not home.exists()
        install(binary, {**env, 'PROXY_ADDR': '127.0.0.1:0'}, '--dry-run', error='PROXY_ADDR requires a nonzero port')
        assert not home.exists()
        preview = install(binary, {k: v for k, v in env.items() if k != 'CODEX_HOME'}, '--dry-run')
        assert str(Path(tmp) / '.codex' / PROFILE) in preview and not (Path(tmp) / '.codex').exists()
        home.mkdir()
        user_config = home / 'config.toml'
        user_contents = '[model_providers.unrelated]\nname = "Keep this"\n'
        user_config.write_text(user_contents)
        install(binary, env)
        first_profile = target.read_bytes()
        config = tomllib.loads(first_profile.decode())
        assert config['model'] == 'alpha' and config['model_provider'] == PROVIDER
        provider = config['model_providers'][PROVIDER]
        auth = provider.pop('auth')
        assert auth['command'] == '/bin/sh' and auth['args'][0] == '-c', auth
        assert "PROXY_ADDR='127.0.0.1:8788'" in auth['args'][1] and ' ensure' in auth['args'][1], auth
        assert provider == {
            'name': 'rproxy', 'base_url': 'http://127.0.0.1:8788/v1',
            'wire_api': 'responses', 'requires_openai_auth': False, 'supports_websockets': False,
            'capabilities': {'remote_compaction': 'unsupported'},
        }
        assert user_config.read_text() == user_contents
        first_mtime = target.stat().st_mtime_ns
        configure(env, {'genius': route(), 'zulu': route(), 'alpha': route()})
        install(binary, env)
        assert target.read_bytes() == first_profile and target.stat().st_mtime_ns == first_mtime
        # `alpha` no longer has a single GPT target. A Meridian GPT seat qualifies.
        configure(env, {'genius': route('seat', model='gpt-fixture'), 'zulu': route(), 'alpha': route('gpt', 'seat')})
        install(binary, {**env, 'PROXY_ADDR': '[::1]:8877'})
        config = tomllib.loads(target.read_text())
        assert config['model'] == 'genius'
        assert config['model_providers'][PROVIDER]['base_url'] == 'http://[::1]:8877/v1'
        # A profile from before the startup command is still recognized and gains it.
        current = target.read_text()
        start, end = current.index(f'\n[model_providers.{PROVIDER}.auth]'), current.index(f'\n[model_providers.{PROVIDER}.capabilities]')
        target.write_text(current[:start] + current[end:])
        install(binary, {**env, 'PROXY_ADDR': '[::1]:8877'})
        assert target.read_text() == current

        kept = target.read_bytes()
        configure(env, {'genius': route('seat'), 'smart': {'targets': []}, 'alpha': route('gpt', 'seat'),
                        'saver': {**route(), 'saving': route('seat')['targets']}})
        install(binary, env, error='No qualified Codex route')
        assert target.read_bytes() == kept

        # A 0.3.0 file still offers its ChatGPT aliases.
        write(env, {'aliases': {'genius': {'primary': {'provider': 'chatgpt', 'model': UPSTREAM_MODEL}}}})
        install(binary, {**env, 'PROXY_ADDR': '[::1]:8877'})
        assert target.read_bytes() == kept
        configure(env, {'genius': route()})
        inherited = 'model_providers."rproxy-local".http_headers = { X-Fixture = "synthetic-collision" }\n'
        user_config.write_text(inherited)
        failure = install(binary, env, '--dry-run', error='already defines model_providers.rproxy-local')
        assert 'synthetic-collision' not in failure
        assert target.read_bytes() == kept and user_config.read_text() == inherited
        user_config.write_text(user_contents)
        target.write_bytes(kept + b'# edited\n')
        install(binary, env, error='does not match the rproxy-generated profile')
        assert target.read_bytes() == kept + b'# edited\n'
        target.unlink()
        dest = home / 'keep.toml'
        dest.write_text('leave this intact')
        target.symlink_to(dest)
        install(binary, env, error='must be a regular file')
        assert target.is_symlink() and dest.read_text() == 'leave this intact'
        target.unlink()
        target.mkdir()
        install(binary, env, error='must be a regular file')
        target.rmdir()
        lock = home / f'.{PROFILE}.rproxy-lock'
        lock.unlink()
        lock.symlink_to(dest)
        install(binary, env, error='must be a regular file')
        assert lock.is_symlink() and dest.read_text() == 'leave this intact'
        assert not target.exists()
        competing_home = home.parent / 'linked-codex'
        competing_home.symlink_to(home, target_is_directory=True)
        install(binary, {**env, 'CODEX_HOME': str(competing_home)}, error='must be a directory')
        install(binary, {**env, 'CODEX_HOME': str(competing_home) + '/'}, error='must be a directory')
        assert not target.exists()
    print('Codex profile selection, dry-run, collision checks and idempotent install passed')


def frame(kind, **fields):
    value = json.dumps({'type': kind, **fields})
    return f'event: {kind}\ndata: {value}\n\n'.encode()


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        path = urlsplit(self.path).path
        if path != '/responses':
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers['content-length'])))
        self.server.records.append((self.headers, body))
        has_result = any(item.get('type') == 'function_call_output' for item in body['input'])
        response = dict(id='resp_final' if has_result else 'resp_initial', object='response',
                        created_at=1, model=body['model'], status='in_progress', output=[], error=None,
                        incomplete_details=None)
        events = [frame('response.created', response=response)]
        items = []
        if not has_result:
            tool = next(t for t in body['tools'] if t.get('name') in ('exec_command', 'shell_command', 'shell'))
            props = tool['parameters']['properties']
            key = 'cmd' if 'cmd' in props else 'command'
            command = ['cat', 'marker.txt'] if props[key].get('type') == 'array' else 'cat marker.txt'
            arguments = json.dumps({key: command})
            reasoning = dict(id='rs_fixture', type='reasoning', summary=[], encrypted_content=CIPHERTEXT)
            events += [frame('response.output_item.added', output_index=0, item=reasoning),
                       frame('response.output_item.done', output_index=0, item=reasoning)]
            items.append(reasoning)
            index = 1
            item = dict(id='fc_fixture', type='function_call', name=tool['name'],
                        call_id=CALL_ID, arguments=arguments, status='completed')
            events += [
                frame('response.output_item.added', output_index=index,
                      item={**item, 'arguments': '', 'status': 'in_progress'}),
                frame('response.function_call_arguments.delta', item_id='fc_fixture', output_index=index,
                      delta=arguments),
                frame('response.function_call_arguments.done', item_id='fc_fixture', output_index=index,
                      arguments=arguments),
            ]
        else:
            index = 0
            part = {'type': 'output_text', 'text': ACK, 'annotations': []}
            item = dict(id='msg_fixture', type='message', role='assistant', content=[part], status='completed')
            events += [
                frame('response.output_item.added', output_index=0, item={**item, 'content': [], 'status': 'in_progress'}),
                frame('response.content_part.added', output_index=0, content_index=0, part={**part, 'text': ''}),
                frame('response.output_text.delta', item_id='msg_fixture', output_index=0, content_index=0, delta=ACK),
                frame('response.output_text.done', item_id='msg_fixture', output_index=0, content_index=0, text=ACK),
                frame('response.content_part.done', item_id='msg_fixture', output_index=0, content_index=0, part=part),
            ]
        items.append(item)
        events.append(frame('response.output_item.done', output_index=index, item=item))
        response.update(status='completed', output=items, usage=dict(
            input_tokens=1, output_tokens=1, total_tokens=2,
            input_tokens_details={'cached_tokens': 0}, output_tokens_details={'reasoning_tokens': 0}))
        events.append(frame('response.completed', response=response))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(sum(map(len, events))))
        self.end_headers()
        self.wfile.write(events[0])
        self.wfile.flush()
        self.wfile.writelines(events[1:])


def run_wire(binary, codex, started_by_codex=False):
    with tempfile.TemporaryDirectory(prefix='rproxy-codex-wire ') as tmp, LoopbackServer(
            ('127.0.0.1', 0), Upstream) as upstream:
        root = Path(tmp)
        marker = root / 'marker.txt'
        marker.write_text(MARKER)
        env = environment(root)
        configure(env, {'genius': route()})
        with socket.socket() as reserve:
            reserve.bind(('127.0.0.1', 0))
            port = reserve.getsockname()[1]
        env['PROXY_ADDR'] = f'127.0.0.1:{port}'
        install(binary, env)

        upstream.records = []
        thread = threading.Thread(target=upstream.serve_forever)
        thread.start()
        gateway = None
        try:
            mac_sandbox = Path('/usr/bin/sandbox-exec')

            def loopback_command(destination, command, extra=''):
                if not mac_sandbox.is_file():
                    return command
                allowed = f'(remote ip "localhost:{destination}")'
                if destination == '*':
                    allowed += ' (remote unix-socket)'  # The server's control socket.
                policy = (f'(version 1)(allow default)(deny network-outbound)'
                          f'(allow network-outbound {allowed}){extra}')
                return [str(mac_sandbox), '-p', policy, *command]

            provider = {'CHATGPT_API_BASE': f'http://127.0.0.1:{upstream.server_port}',
                        'CHATGPT_ACCESS_TOKEN': 'fixture-token', 'CHATGPT_ACCOUNT_ID': 'fixture-account'}
            if started_by_codex:
                # The profile's auth command starts the server, which inherits these.
                env = {**env, **provider}
            else:
                gateway = subprocess.Popen(loopback_command(upstream.server_port, [binary]), cwd=tmp,
                    env={**env, **provider}, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                for _ in range(120):
                    with socket.socket() as check:
                        if check.connect_ex(('127.0.0.1', port)) == 0:
                            break
                    assert gateway.poll() is None, gateway.stdout.read()
                    time.sleep(.05)
                else:
                    raise RuntimeError('rproxy fixture failed to bind')
            tool_sandbox = 'danger-full-access' if mac_sandbox.is_file() else 'read-only'
            policy = f'(deny file-write* (literal {json.dumps(str(marker))}))'
            # A server that Codex starts shares its sandbox and must still reach the provider.
            result = subprocess.run(loopback_command('*' if started_by_codex else port, [codex,
                '-c', 'approval_policy="never"', 'exec', '--ephemeral', '--profile', 'rproxy',
                '--sandbox', tool_sandbox, '--skip-git-repo-check', '--json',
                'Read the temporary marker.txt with the shell, then report that you read it.'], policy),
                cwd=tmp, env={**env, 'XDG_DATA_HOME': tmp, 'XDG_CACHE_HOME': tmp},
                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
            assert result.returncode == 0 and ACK in result.stdout, (result.stdout, result.stderr)
            assert len(upstream.records) == 2, upstream.records
            for headers, body in upstream.records:
                assert body['model'] == UPSTREAM_MODEL and body['store'] is False and body['stream'] is True
                assert headers.get('session-id') and headers.get('Authorization') == 'Bearer fixture-token'
                assert any(tool['type'] == 'function' for tool in body['tools'])
                assert not any(key in body for key in ('previous_response_id', 'conversation'))
            history = upstream.records[-1][1]['input']
            assert any(item.get('type') == 'reasoning' and item.get('encrypted_content') == CIPHERTEXT
                       for item in history)
            assert any(item.get('type') == 'function_call' and item.get('call_id') == CALL_ID
                       for item in history)
            assert any(item.get('type') == 'function_call_output' and item.get('call_id') == CALL_ID
                       and MARKER in json.dumps(item.get('output')) for item in history)
        finally:
            if gateway is not None:
                gateway.terminate()
                gateway.wait(timeout=5)
            if started_by_codex:
                subprocess.run([binary, 'stop'], env=env, capture_output=True, timeout=30)
            upstream.shutdown()
            thread.join()
    if started_by_codex:
        print('Codex started a stopped rproxy before its first request')
    else:
        print('Codex Responses streamed tool call and encrypted reasoning replay passed through rproxy')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--codex', type=Path)
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    check_install(binary)
    if args.codex:
        run_wire(binary, str(args.codex.resolve()))
        run_wire(binary, str(args.codex.resolve()), started_by_codex=True)
