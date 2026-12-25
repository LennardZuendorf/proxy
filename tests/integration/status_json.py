"""Passive status, protocol and privacy. Only disposable local profiles."""
import fcntl
import json
import os
import pty
import select
import struct
import termios
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time

from background_control import owner_lock
from meridian_lifecycle import install_fixture, unused_ports, pids


def main(binary):
    binary = str(Path(binary).resolve())
    times = {}
    with tempfile.TemporaryDirectory() as root:
        home = Path(root)
        install_fixture(home)
        port, upstream = unused_ports()
        env = dict(HOME=root, XDG_CONFIG_HOME=root, TMPDIR=root, TEST_STATE=root,
                   PATH=root, PROXY_ADDR=f'127.0.0.1:{port}', MERIDIAN_ADDR=f'127.0.0.1:{upstream}',
                   MERIDIAN_API_KEY='fixture-private-key', TERM='dumb', LANG='C')
        config = home / 'rproxy/settings.json'
        config.parent.mkdir()
        config.write_text('broken-settings')
        owner = owner_lock(env)
        path = owner.with_suffix('.sock')
        operations = owner.with_suffix('.lock')

        def status(case, expected=None, human=False):
            start = time.monotonic()
            args = [binary, 'status'] + ([] if human else ['--json'])
            result = subprocess.run(args, env=env, capture_output=True, timeout=3)
            out = result.stdout
            for marker in (root.encode(), b'private-key', b'private-prompt', b'private-failure', b'\x1b'):
                assert marker not in out + result.stderr, case
            if expected is None:
                assert result.returncode != 0 and not out and result.stderr, case
                obj = None
            else:
                assert result.returncode == 0 and len(out) <= 256 * 1024 and not result.stderr, case
                if human:
                    assert f'rproxy is {expected}' in out.decode()
                    obj = None
                else:
                    obj = json.loads(out)
                    assert out.count(b'\n') == 1 and obj['schema_version'] == 1
                    assert obj['service']['state'] == expected and obj['observed_at_ms'] > 0
            elapsed = time.monotonic() - start
            assert elapsed < 3, case
            times[case] = max(times.get(case, 0), elapsed)
            return obj

        def terminal(width, *args, **overrides):
            # Private PTY, independent of the desktop and the user's terminal.
            master, slave = pty.openpty()
            try:
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, width, 0, 0))
                spec = {**env, 'LANG': 'en_US.UTF-8', 'TERM': 'xterm-256color', **overrides}
                result = bytearray()
                deadline = time.monotonic() + 3
                with subprocess.Popen([binary, *args], env=spec, stdin=subprocess.DEVNULL,
                                      stdout=slave, stderr=subprocess.DEVNULL) as child:
                    try:
                        while time.monotonic() < deadline:
                            if select.select([master], [], [], .01)[0]:
                                result.extend(os.read(master, 8192))
                            elif child.poll() is not None:
                                assert child.returncode == 0
                                return result.decode()
                        raise AssertionError("slow terminal output")
                    finally:
                        if child.poll() is None:
                            child.kill()
            finally:
                os.close(master)
                os.close(slave)

        status('never launched', 'stopped')
        assert '⣶' in terminal(80, '--help', NO_COLOR='1')
        assert '\x1b[38;2;255;122;198m' in terminal(80, '--help', COLORFGBG='15;0')
        assert '\x1b[38;2;168;34;112m' in terminal(80, '--help', COLORFGBG='0;15')
        assert '⣶' in terminal(80, 'status')
        assert '\x1b' not in terminal(80, '--help', NO_COLOR='1')
        assert terminal(40, '--help', TERM='dumb').isascii()
        assert json.loads(terminal(80, 'status', '--json'))['service']['state'] == 'stopped'
        for flags in [['--bogus'], ['--json', '--json']]:
            bad = subprocess.run([binary, 'status', *flags], env=env, capture_output=True, timeout=3)
            assert bad.returncode and not bad.stdout
        assert not any(file.exists() for file in (owner, operations, path))
        assert not pids(home)
        owner.parent.mkdir(mode=0o700, exist_ok=True)
        assert not owner.parent.is_symlink() and owner.parent.stat().st_uid == os.geteuid()
        with operations.open('xb') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            for _ in range(3):
                status('locked', 'stopped')
            assert not owner.exists() and not pids(home)
        owner.symlink_to(config)
        status('symlink')
        owner.unlink()

        def peer(case, response, wanted=None, ops=b"SJ?"):
            done = threading.Event()
            seen = []
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(str(path))
                server.listen()
                server.settimeout(3)
                def respond():
                    try:
                        for chunk in response:
                            with server.accept()[0] as client:
                                seen.append(client.recv(1))
                                if chunk is None:
                                    done.wait(3)
                                elif chunk == 'slow':
                                    while not done.wait(.05):
                                        client.sendall(b' ')
                                else:
                                    client.sendall(chunk)
                    except (BrokenPipeError, ConnectionResetError):
                        pass
                worker = threading.Thread(target=respond)
                worker.start()
                try:
                    data = status(case, wanted)
                finally:
                    done.set()
                    worker.join()
                    path.unlink()
                assert b''.join(seen) == ops[:len(response)], (case, seen)
                return data

        with owner.open('xb') as held:
            owner.chmod(0o600)
            fcntl.flock(held, fcntl.LOCK_EX)
            status('held without socket')
            status('held human', 'starting or stopping', human=True)
            peer('silent', [None])
            peer('trickle', ['slow'])
            peer('partial', [b'', b'{"schema_version":1'])
            peer('oversized', [b'', b'a' * (256 * 1024 + 1)])
            observed = int(time.time() * 1000)
            for case, fixture in (
                ('positional snapshot', [1, observed, {'state': 'running'}, None, None]),
                ('positional service', {'schema_version': 1, 'observed_at_ms': observed,
                                        'service': ['running', None, None, None]}),
            ):
                peer(case, [b'', json.dumps(fixture).encode()])
            peer('legacy', [b'', b'', b'R'], 'running')
            peer('legacy boot', [b'', b'', b'B'], 'starting')
            peer('legacy garbage', [b'', b'', b'Rgarbage'])
            def report(state='running', gen=1, **fields):
                return json.dumps({'state': state, 'protocol': 1, 'generation': gen,
                                   'version': [0, 3, 0], 'supervised': True,
                                   'extra': 'private-failure', **fields}).encode()
            retry = peer('retry', [report('failed', can_start=True)], 'failed')
            assert retry['service']['can_start'] is True
            for fields in ({}, {'can_start': False}, {'can_start': 'true'}, {'can_start': 1}):
                failed = peer('no retry', [report('failed', **fields)], 'failed')
                assert 'can_start' not in failed['service']
            pending = peer('supervisor', [report('recovering', retry_at_ms=123, can_start=True)], 'recovering')
            assert 'can_start' not in pending['service']
            peer('unknown protocol', [report(protocol=2)])
            peer('stale running', [report(), b'', b'B'])
            peer('silent readiness', [report(), b'', None])
            peer('confirmed', [report(), b'', b'R', report()], 'running', b'SJ?S')
            worker = json.dumps({'schema_version': 1, 'observed_at_ms': int(time.time()*1000),
                                 'service': {'state': 'running'}, 'recent_routes': []}).encode()
            stopped = peer('explicit stop', [report(), worker, report('failed', explicitly_stopped=True, can_start=True)],
                           'stopped', b'SJS')
            assert 'recent_routes' not in stopped and 'can_start' not in stopped['service']
            consistent = peer('recheck', [report(), worker, report(gen=2), worker, report(gen=2)],
                              'running', b'SJSJS')
            assert consistent['recent_routes'] == []
            peer('mismatch', [report(), worker, report(gen=2), worker, report(gen=3)], None, b'SJSJS')
            for state in ('starting', 'running', 'recovering', 'failed', 'stopped'):
                fixture = {'schema_version': 1, 'observed_at_ms': int(time.time()*1000),
                           'service': {'state': state, 'can_start': True, 'last_failure': {'code': 'worker_exited',
                                       'at_ms': 123, 'message': 'private-failure'}},
                           'recent_routes': [{'alias': 'private-key', 'model': root,
                                              'provider': 'private-key', 'reason': 'private-prompt', 'at_ms': 43}]}
                data = peer('fixture '+state, [b'', json.dumps(fixture).encode()], state)
                assert 'can_start' not in data['service']
                assert data['service']['last_failure'] == {'code': 'unexpected_exit', 'at_ms': 123}
                assert ('recent_routes' in data) == (state == 'running')
        assert not pids(home)
        config.write_text('{"version":1,"connections":{},"routes":{}}')
        def action(name):
            result = subprocess.run([binary, name], env=env, capture_output=True, timeout=50)
            assert result.returncode == 0, name
        try:
            action('start')
            assert status('live', 'running')['recent_routes'] == []
            status('human', 'running', human=True)
            action('restart')
            status('restart', 'running')
            action('stop')
            for _ in range(5):
                status('after stop', 'stopped')
            assert not path.exists() and not pids(home)
            with socket.socket() as check:
                assert check.connect_ex(('127.0.0.1', port)) != 0
        finally:
            action('stop')
        assert not pids(home)
    print('Maximum seconds per status case', {k: round(v, 3) for k,v in times.items()})


if __name__ == '__main__':
    main(sys.argv[1])
