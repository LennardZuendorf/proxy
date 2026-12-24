#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import tempfile

binary = os.path.abspath(sys.argv[1])
with tempfile.TemporaryDirectory() as home:
    env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home, MERIDIAN_ADDR='127.0.0.1:1', RPROXY_TEST_LOGIN_STATUS='unknown')
    p = subprocess.run([binary, 'models', '--json'], env=env, capture_output=True, text=True)
    assert p.returncode == 0, p.stderr
    data = json.loads(p.stdout)
    assert data['schema_version'] == 1
    assert {row['id'] for row in data['providers']} == {'meridian', 'chatgpt'}
    assert next(row for row in data['providers'] if row['id'] == 'meridian')['status'] == 'unreachable'
    p = subprocess.run([binary, 'provider', 'connect', 'chatgpt'], env=env, capture_output=True, text=True)
    assert p.returncode == 0, p.stderr
    assert 'rproxy alias set genius --primary meridian/fable --dry-run' in p.stdout
    assert not os.listdir(home), os.listdir(home)

if '--network' in sys.argv:
    import http.server
    import pty
    import select
    import threading
    import time
    from pathlib import Path

    class Fixture(http.server.BaseHTTPRequestHandler):
        status = 200
        payload = b'{"object":"list","data":[{"id":"opus"},{"id":"sonnet"}]}'
        def do_GET(self):
            assert self.path == '/v1/models'
            self.send_response(self.status)
            self.end_headers()
            self.wfile.write(self.payload)
        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory() as home:
            env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home,
                       MERIDIAN_ADDR=f'127.0.0.1:{server.server_port}',
                       RPROXY_TEST_LOGIN_STATUS='absent', PATH='/usr/bin:/bin')
            def catalog():
                result = subprocess.run([binary, 'models', '--json'], env=env, capture_output=True, text=True, timeout=10)
                assert result.returncode == 0, result.stderr
                return json.loads(result.stdout)['providers']
            for code, body, expected in [(200, Fixture.payload, 'available'), (401, b'', 'authentication_required'),
                                          (403, b'', 'authentication_required'), (200, b'bad', 'invalid_catalog'), (200, b'{"object":"list","data":[{}]}', 'invalid_catalog'),
                                          (200, b'{"object":"list","data":[]}', 'empty'), (200, Fixture.payload, 'available')]:
                Fixture.status, Fixture.payload = code, body
                meridian, chatgpt = catalog()
                assert meridian['status'] == expected, meridian
                if expected in ('available', 'empty'):
                    assert meridian['detected'] is True
                assert chatgpt['status'] == 'saved_login_absent'
                assert chatgpt['model_kind'] == 'candidate'
            Fixture.payload = json.dumps({"object": "list", "data": [{"id": "claude-opus-4-\u001b[31m"}, {"id": "chatgpt/foo"}, {"id": "opus"}, {"id": "sonnet"}]}).encode()
            result = subprocess.run([binary, 'provider', 'connect', 'meridian'], env=env, capture_output=True, text=True, timeout=10)
            assert result.returncode == 0, result.stderr
            assert '\x1b' not in result.stdout
            assert '\\u{1b}' in result.stdout
            Fixture.payload = b'{"object":"list","data":[{"id":"opus"},{"id":"sonnet"}]}'
            def terminal(inputs, code=0):
                master, slave = pty.openpty()
                proc = subprocess.Popen([binary, 'provider', 'connect'], stdin=slave, stdout=slave, stderr=slave, env=env)
                os.close(slave)
                output = b''
                try:
                    os.write(master, inputs.encode())
                    deadline = time.monotonic() + 10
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
                    try:
                        proc.wait(timeout=max(.1, deadline - time.monotonic()))
                    except subprocess.TimeoutExpired:
                        raise AssertionError('terminal timed out: ' + output.decode(errors='replace'))
                    assert proc.returncode == code, output.decode(errors='replace')
                    return output.decode(errors='replace')
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    os.close(master)
            path = Path(home) / 'rproxy/settings.json'
            terminal('meridian\na\nq\n')
            assert not path.exists()
            output = terminal('meridian\na\ns\nf\ny\n')
            assert 'transport=anthropic-messages' in output
            saved = json.loads(path.read_text())
            assert saved['version'] == 1
            assert saved['connections'] == {'meridian': {'provider': 'meridian'}}
            assert saved['routes'] == {'genius': {'targets': []}, 'efficient': {'targets': []},
                                       'smart': {'targets': [{'connection': 'meridian', 'model': 'opus'}]},
                                       'responsive': {'targets': [{'connection': 'meridian', 'model': 'sonnet'}]}}
            terminal('meridian\ne\nsmart\nk\ns\nchatgpt/gpt-fixture\ns\nchatgpt\nn\ncustom\ns\nmanual-model\nk\ns\nf\ny\n')
            saved = json.loads(path.read_text())
            assert saved['routes']['smart']['targets'] == [{'connection': 'meridian', 'model': 'opus'},
                                                           {'connection': 'chatgpt', 'model': 'gpt-fixture'}]
            assert saved['routes']['custom']['targets'] == [{'connection': 'chatgpt', 'model': 'manual-model'}]
            original = path.read_bytes()
            output = terminal('meridian\ne\nsmart\nk\nc\ns\nf\nn\n')
            assert 'Save these routes?' in output
            assert path.read_bytes() == original
            # Race the final confirmation: another writer wins after the snapshot.
            master, slave = pty.openpty()
            proc = subprocess.Popen([binary, 'provider', 'connect', 'meridian'], stdin=slave, stdout=slave, stderr=slave, env=env)
            os.close(slave)
            try:
                os.write(master, b'meridian\ne\nsmart\nk\nc\ns\nf\n')
                output = b''
                deadline = time.monotonic() + 10
                while b'Save these routes?' not in output and time.monotonic() < deadline:
                    if select.select([master], [], [], .1)[0]:
                        try:
                            chunk = os.read(master, 65536)
                        except OSError:
                            break
                        if not chunk:
                            break
                        output += chunk
                assert b'Save these routes?' in output, output
                winning = b'{"version":1,"routes":{}}\n'
                path.write_bytes(winning)
                os.write(master, b'y\n')
                proc.wait(timeout=5)
                assert proc.returncode != 0
                assert path.read_bytes() == winning
                # A 0.3.0 file is not offered for editing.
                legacy = b'{"aliases":{}}\n'
                path.write_bytes(legacy)
                assert 'rproxy settings migrate' in terminal('meridian\na\ns\nf\ny\n', code=1)
                assert path.read_bytes() == legacy
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                os.close(master)
            # One family for each free tier. What the wizard does not touch stays as it is.
            Fixture.payload = json.dumps({"object": "list", "data": [
                {"id": f"claude-{family}-5"} for family in ("fable", "opus", "sonnet", "haiku")]}).encode()
            kept = {'version': 1, 'mode': 'spread',
                    'connections': {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
                                    'meridian': {'provider': 'meridian', 'profile': 'work'}},
                    'routes': {'custom': {'mode': 'saving', 'policy': {'weekly': 9.0},
                                          'targets': [{'connection': 'cloud', 'model': m} for m in 'abc'],
                                          'saving': [{'connection': 'cloud', 'model': 'd', 'effort': 'high'}]},
                               'smart': {'targets': [{'connection': 'cloud', 'model': 'mine', 'weight': 4}]}}}
            path.write_text(json.dumps(kept))
            output = terminal('meridian\na\ns\nf\ny\n')
            saved = json.loads(path.read_text())
            weekly = saved['routes']['custom']['policy']['weekly']
            saved['routes']['custom']['policy'] = {'weekly': weekly}
            assert saved == {**kept, 'connections': {**kept['connections'], 'meridian-2': {'provider': 'meridian'}},
                             'routes': {**kept['routes'], **{
                                 tier: {'targets': [{'connection': 'meridian-2', 'model': f'claude-{family}-5'}]}
                                 for tier, family in [('genius', 'fable'), ('responsive', 'sonnet'), ('efficient', 'haiku')]}}}, saved
            # It names the commands for a route that has more targets than it can edit.
            output = terminal('meridian\ne\ncustom\nc\nk\nq\n')
            assert 'rproxy route target' in output, output
    finally:
        server.shutdown()
        server.server_close()
