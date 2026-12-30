"""`rproxy settings migrate`: preview, backup, restart, and nothing lost when it stops halfway."""
import fcntl
import http.client
import json
import os
import pty
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

from background_control import owner_lock
from meridian_lifecycle import alive, unused_ports
from settings_v0_compat import Upstream

TOP, MID = 'claude-top', 'claude-mid'
OLD = {
    'aliases': {
        'ultra': {'primary': {'provider': 'meridian', 'model': TOP}},
        'genius': {'primary': {'provider': 'meridian', 'model': MID}},
        'empty': {},
    },
    'connections': {
        'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
        'unused': {'provider': 'opencode-go', 'key_env': 'FIXTURE_UNUSED_KEY'},
    },
    'routes': {'cloud-model': {'mode': 'default', 'preferred': [{'connection': 'cloud', 'model': 'cloud-fixture'}]}},
}


class Setup:
    """A profile of its own: home, port, and so also control socket."""

    def __init__(self, binary, home, upstream, settings):
        self.binary = binary
        self.path = Path(home) / "user's config/rproxy/settings.json"
        self.path.parent.mkdir(parents=True)
        self.path.write_text(json.dumps(settings))
        self.path.chmod(0o640)
        self.original = self.path.read_bytes()
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            self.port = sock.getsockname()[1]
        base = f'http://127.0.0.1:{upstream.server_port}'
        self.env = {
            'PATH': os.environ['PATH'], 'HOME': home, 'XDG_CONFIG_HOME': str(Path(home) / "user's config"),
            'PROXY_ADDR': f'127.0.0.1:{self.port}', 'MERIDIAN_ADDR': f'127.0.0.1:{upstream.server_port}',
            'RPROXY_QUOTA_TEST_BASE_URL': base, 'OLLAMA_API_KEY': 'fixture-ollama-secret',
        }

    def cli(self, *args, **env):
        merged = {k: v for k, v in {**self.env, **env}.items() if v is not None}
        result = subprocess.run([self.binary, *args], env=merged, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=100)
        assert 'fixture-' not in (result.stdout + result.stderr).replace('cloud-fixture', ''), result
        return result

    def migrate(self, *flags, ok=True, **env):
        result = self.cli('settings', 'migrate', *flags, **env)
        assert (result.returncode == 0) == ok, result
        return result.stdout if ok else result.stderr

    def files(self):
        return {p.name for p in self.path.parent.iterdir() if p.name.startswith('settings')}

    def backup(self):
        [name] = self.files() - {'settings.json'}
        assert name.startswith('settings.v0.') and name[len('settings.v0.'):-len('.json')].isdigit(), name
        path = self.path.with_name(name)
        assert path.read_bytes() == self.original
        return path

    def untouched(self):
        assert self.path.read_bytes() == self.original
        assert self.files() == {'settings.json'}, self.files()

    def status(self):
        return self.cli('status').stdout.strip()

    def model(self, name):
        """The model that answers, or the HTTP status."""
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=5)
        try:
            body = {'model': name, 'max_tokens': 16, 'messages': [{'role': 'user', 'content': 'hello'}]}
            conn.request('POST', '/v1/messages', json.dumps(body), {'Content-Type': 'application/json'})
            response = conn.getresponse()
            response.read()
            return response.getheader('x-rproxy-model') if response.status == 200 else response.status
        finally:
            conn.close()

    def serves_old(self):
        assert (self.model('ultra'), self.model('genius'), self.model('smart')) == (TOP, MID, 404)

    def serves_new(self):
        # `ultra` stays as a hidden name.
        assert [self.model(n) for n in ('genius', 'smart', 'ultra')] == [TOP, MID, TOP]

    def confirm(self, answer, before=lambda proc: None):
        """Run in a terminal, act once the preview waits, then answer unless `answer` is None."""
        master, slave = pty.openpty()
        try:
            proc = subprocess.Popen([self.binary, 'settings', 'migrate'], env=self.env,
                                    stdin=slave, stdout=slave, stderr=subprocess.PIPE, text=True)
            try:
                os.close(slave)
                shown = b''
                while b'[y/N]' not in shown:
                    shown += os.read(master, 4096)
                before(proc)
                if answer is not None:
                    os.write(master, answer.encode() + b'\n')
                stderr = proc.communicate(timeout=60)[1]
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
            return proc.returncode, shown.decode(), stderr
        finally:
            os.close(master)

    @contextmanager
    def foreground(self):
        with subprocess.Popen([self.binary], env=self.env, stderr=subprocess.DEVNULL) as proc:
            try:
                deadline = time.monotonic() + 10
                while 'is running' not in self.status():
                    assert proc.poll() is None and time.monotonic() < deadline, 'router did not start'
                    time.sleep(.05)
                yield proc
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(10)


def without_server(s):
    preview = s.migrate('--dry-run')
    for part in ('genius (from ultra)', f'before: meridian/{MID}', f'after:  meridian/{TOP}', 'smart (from genius)',
                 'Dropped: alias empty', 'A client set to genius', 'A client set to ultra',
                 'Restart client sessions', 'rproxy install omp', 'rproxy install opencode', 'session-routes.v0.',
                 'Connect', 'rproxy install codex', 'Active streams end',
                 "this shell's environment", 'nothing was changed'):
        assert part in preview, (part, preview)
    s.untouched()
    # Not even a lock file.
    assert [p.name for p in s.path.parent.iterdir()] == ['settings.json']
    assert '--yes' in s.migrate(ok=False)
    assert 'Usage' in s.migrate('--force', ok=False)
    code, _, _ = s.confirm('')
    assert code == 0
    s.untouched()

    # Keys matter only for a restart, and nothing runs here.
    done = s.migrate('--yes', OLLAMA_API_KEY=None)
    backup = s.backup()
    assert str(backup) in done, done
    assert backup.stat().st_mode & 0o777 == s.path.stat().st_mode & 0o777 == 0o640
    new = json.loads(s.path.read_text())
    assert new['version'] == 1 and set(new['routes']) == {
        'genius', 'smart', 'responsive', 'efficient', 'cloud-model'}, new
    assert new['routes']['smart'] == {'targets': [{'connection': 'meridian', 'model': MID}], 'mode': 'default'}, new
    assert 'stopped' in s.status()

    written, files = s.path.read_bytes(), s.files()
    for flags in (('--yes',), ('--dry-run',), ()):
        assert 'Nothing to migrate' in s.migrate(*flags)
    assert (s.path.read_bytes(), s.files()) == (written, files)
    s.path.unlink()
    assert 'does not exist' in s.migrate('--yes')
    assert not s.path.exists()


def refusals(s):
    """Files that only the user can put right."""
    def refused(text, *parts):
        s.path.write_text(text)
        s.original = s.path.read_bytes()
        for flag in ('--dry-run', '--yes'):
            error = s.migrate(flag, ok=False)
            assert all(part in error for part in parts), error
            s.untouched()

    smart = {'aliases': {**OLD['aliases'], 'smart': OLD['aliases']['genius']}}
    refused(json.dumps(smart), 'aliases.smart', 'Rename', str(s.path))
    two = [{'connection': 'cloud', 'model': 'a'}, {'connection': 'cloud', 'model': 'b'}]
    refused(json.dumps({**OLD, 'mode': 'pinned', 'routes': {'x': {'preferred': two}}}), 'routes.x', 'pinned')
    refused('{"aliases": ', str(s.path))
    refused(json.dumps({'alias': {}}), 'unknown field', str(s.path))
    refused(json.dumps({'version': 3}), 'newer rproxy')


def running_server(s):
    with s.foreground() as proc:
        s.serves_old()
        # The old server goes on without the key this shell lacks.
        for value in (None, ''):
            error = s.migrate('--yes', ok=False, OLLAMA_API_KEY=value)
            assert 'OLLAMA_API_KEY' in error and 'FIXTURE_UNUSED_KEY' not in error, error
        s.untouched()
        assert proc.poll() is None
        s.serves_old()

        # What was confirmed is what was shown.
        edited = json.dumps({**OLD, 'mode': 'saving'}).encode()
        code, shown, stderr = s.confirm('y', lambda proc: s.path.write_bytes(edited))
        assert code != 0 and 'changed after the preview' in stderr, (shown, stderr)
        assert s.path.read_bytes() == edited and s.files() == {'settings.json'}
        assert proc.poll() is None
        s.serves_old()
        s.path.write_bytes(s.original)

        # Until the server stops, an interrupt ends the command and nothing else.
        code, _, _ = s.confirm(None, lambda proc: proc.send_signal(signal.SIGINT))
        assert code == -signal.SIGINT, code
        s.untouched()
        assert proc.poll() is None
        s.serves_old()

        code, shown, stderr = s.confirm('y')
        assert code == 0, (shown, stderr)
        # The terminal's server is gone and one in the background took over.
        assert proc.wait(5) == 0
    s.backup()
    assert 'is running' in s.status()
    s.serves_new()


def closed_stdout(s):
    """Nobody reads the output any more, but the server must come back."""
    for last in ('The old file is kept', 'rproxy is stopped'):
        with s.foreground() as proc:
            command = subprocess.Popen([s.binary, 'settings', 'migrate', '--yes'], env=s.env, text=True,
                                       stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            while last not in (line := command.stdout.readline()):
                assert line, 'output ended early'
            command.stdout.close()
            stderr = command.stderr.read()
            command.stderr.close()
            assert command.wait(60) == 0 and stderr == '', (last, stderr)
            assert proc.wait(5) == 0
        assert 'is running' in s.status()
        s.serves_new()
        assert 'stopped' in s.cli('stop').stdout
        s.backup().unlink()
        s.path.write_bytes(s.original)


# A Meridian that rproxy starts itself, and that takes a while to stop.
SLOW_MERIDIAN = """#!{python}
import os, signal, sys, time
sys.path.insert(0, {tests!r})
from pathlib import Path
from meridian_lifecycle import fake_meridian
state = Path(os.environ['TEST_STATE'])
def stop(*_):
    (state / 'stopping').touch()
    time.sleep(1.5)
    os._exit(0)
signal.signal(signal.SIGTERM, stop)
(state / 'server').write_text(str(os.getppid()))
fake_meridian()
"""


def interrupted(s):
    """Once the server is told to stop, the migration finishes whatever happens."""
    state = Path(s.env['HOME'])
    fixture = state / 'meridian'
    fixture.write_text(SLOW_MERIDIAN.format(python=sys.executable, tests=str(Path(__file__).resolve().parent)))
    fixture.chmod(0o755)
    s.env.update(PATH=f"{state}:{s.env['PATH']}", TEST_STATE=str(state),
                 MERIDIAN_ADDR=f'127.0.0.1:{unused_ports()[0]}')
    with s.foreground() as proc:
        s.serves_old()
        with subprocess.Popen([s.binary, 'settings', 'migrate', '--yes'], env=s.env, text=True,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as command:
            deadline = time.monotonic() + 10
            while not (state / 'stopping').exists():
                assert command.poll() is None and time.monotonic() < deadline, 'the server was not stopped'
                time.sleep(.01)
            for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                command.send_signal(number)
            stdout, stderr = command.communicate(timeout=60)
        assert command.returncode == 0, (command.returncode, stdout, stderr)
        assert proc.wait(5) == 0
    s.backup()
    s.serves_new()

    # The new server does not inherit the deaf ears.
    server = int((state / 'server').read_text())
    assert server != proc.pid
    status = Path(f'/proc/{server}/status')
    if status.exists():
        fields = dict(line.split(':\t', 1) for line in status.read_text().splitlines())
        held = sum(1 << (n - 1) for n in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP))
        assert not int(fields['SigBlk'], 16) & held and not int(fields['SigIgn'], 16) & held, fields
    os.kill(server, signal.SIGINT)
    deadline = time.monotonic() + 10
    while 'stopped' not in s.status():
        assert time.monotonic() < deadline, 'the new server ignores SIGINT'
        time.sleep(.05)
    # Its Meridian went with it.
    assert not any(alive(int(pid)) for pid in (state / 'pids').read_text().split())


def failed_save(s):
    """The save fails after the server stopped. A directory in place of the lock
    file does that for root too, who may write in a read-only directory."""
    s.path.with_name('.settings.json.rproxy-lock').mkdir()
    with s.foreground() as proc:
        error = s.migrate('--yes', ok=False)
        assert proc.wait(5) == 0
    assert s.path.read_bytes() == s.original
    assert 'not migrated' in error and 'runs again' in error and str(s.backup()) in error, error
    assert 'is running' in s.status()
    s.serves_old()


def read_only_directory(s):
    """Here the backup fails, so the server is not even stopped."""
    with s.foreground() as proc:
        s.path.parent.chmod(0o555)
        try:
            error = s.migrate('--yes', ok=False)
        finally:
            s.path.parent.chmod(0o755)
        assert 'backup failed' in error, error
        assert proc.poll() is None
        s.untouched()
        s.serves_old()


def failed_start(s):
    """This shell's environment does not suit the server."""
    store = s.path.with_name('session-routes.json')
    original = b'{"entries":[]}\n'
    store.write_bytes(original)
    with s.foreground() as proc:
        error = s.migrate('--yes', ok=False, MERIDIAN_ADDR='fixture')
        assert proc.wait(5) == 0
    assert json.loads(s.path.read_text())['version'] == 1
    backup = s.backup()
    assert 'were migrated' in error and 'did not start' in error and str(backup) in error, error
    assert 'stopped' in s.status()
    # The command it prints does go back.
    copy = error[error.index('cp -p '):error.index(' && rproxy start')]
    sessions = backup.with_name(backup.name.replace('settings.', 'session-routes.'))
    assert sessions.read_bytes() == original
    assert shlex.split(copy) == ['cp', '-p', str(backup), str(s.path), '&&',
                                 'cp', '-p', str(sessions), str(store)], copy
    store.write_bytes(b'{}')
    subprocess.run(['sh', '-c', copy], check=True)
    assert store.read_bytes() == original and s.path.read_bytes() == s.original
    assert s.cli('start').returncode == 0
    s.serves_old()


def version_two_preserves_version_one(s):
    v1 = {
        'version': 1,
        'mode': 'default',
        'connections': {'claude': {'provider': 'meridian', 'profile': 'personal'}},
        'routes': {
            'smart': {'targets': [{'connection': 'claude', 'model': MID, 'effort': 'high'}],
                      'saving': [{'connection': 'claude', 'model': TOP}], 'allow_paid': True}
        }
    }
    s.path.write_text(json.dumps(v1))
    original = s.path.read_bytes()
    assert 'version 2' in s.migrate('--to', '2', '--dry-run')
    assert s.path.read_bytes() == original and s.files() == {'settings.json'}
    with s.foreground() as proc:
        assert 'version 1' in s.migrate('--dry-run')
        assert 'version 2' not in s.migrate('--dry-run')
        assert 'settings.v1.' in s.migrate('--to', '2', '--yes')
        assert proc.poll() is None
        assert s.model('smart') == MID
    assert json.loads(s.path.read_text()) == {**v1, 'version': 2}
    assert json.loads(s.cli('settings', 'validate', '--json').stdout)['format'] == 2
    [backup] = s.path.parent.glob('settings.v1.*.json')
    assert backup.read_bytes() == original
    assert backup.stat().st_mode & 0o777 == 0o640


def version_two_refuses_unverified_worker(s):
    s.path.write_bytes(b'{"version":1}\n')
    s.original = s.path.read_bytes()
    owner = owner_lock(s.env)
    owner.parent.mkdir(mode=0o700, exist_ok=True)
    with owner.open('wb') as lock:
        owner.chmod(0o600)
        fcntl.flock(lock, fcntl.LOCK_EX)
        assert 'running worker must be stopped' in s.migrate('--to', '2', '--yes', ok=False)
        s.untouched()


def version_two_preserves_legacy_conversion(s):
    preview = s.migrate('--to', '2', '--dry-run')
    assert 'to version 2' in preview and 'genius (from ultra)' in preview
    s.untouched()
    s.migrate('--to', '2', '--yes')
    written = json.loads(s.path.read_text())
    assert written['version'] == 2
    assert written['routes']['smart']['targets'][0]['model'] == MID
    assert written['routes']['genius']['targets'][0]['model'] == TOP
    s.backup()


def main(binary):
    cases = [without_server, refusals, running_server, closed_stdout, interrupted, failed_save, failed_start,
             version_two_preserves_version_one, version_two_preserves_legacy_conversion,
             version_two_refuses_unverified_worker]
    if os.geteuid() != 0:
        cases.append(read_only_directory)
    with LoopbackServer(('127.0.0.1', 0), Upstream) as upstream:
        threading.Thread(target=upstream.serve_forever, daemon=True).start()
        for case in cases:
            with tempfile.TemporaryDirectory() as home:
                setup = Setup(binary, home, upstream, OLD)
                try:
                    case(setup)
                finally:
                    subprocess.run([binary, 'stop'], env=setup.env, capture_output=True, timeout=20)
            print(f'{case.__name__} passed')
        upstream.shutdown()


if __name__ == '__main__':
    main(str(Path(sys.argv[1]).resolve()))
    print('settings migration passed')
