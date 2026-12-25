"""Verify passive history against the models reached on loopback."""
import json
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

from live_usage import (CLAUDE, CONNECTIONS, GPT, MERIDIAN, REASONING,
                        TOOL_TURN, Upstream, router, targets, usage)

AUTO = {'connection': 'claude', 'model': 'auto'}
ORDERED = 'First eligible target in order'
RATE_LIMIT = 'Retried after a rate limit'


@contextmanager
def running(binary, routes, answers=None):
    connections = {k: CONNECTIONS[k] for k in ('claude', 'gpt', 'router', 'cloud')}
    settings = {'connections': connections, 'routes': routes}
    with router(binary, settings, answers or usage(), start=False) as daemon:
        home = str(daemon.home.resolve())
        env = dict(daemon.env(), PATH=home, TMPDIR=home, XDG_STATE_HOME=home,
                   XDG_DATA_HOME=home, XDG_CACHE_HOME=home)
        with patch.object(daemon, 'env', return_value=env):
            daemon.start()
            yield daemon


def history(daemon):
    env = dict(daemon.env(), PROXY_ADDR=f'127.0.0.1:{daemon.port}')
    start = time.monotonic()
    result = subprocess.run([daemon.binary, 'status', '--json'], env=env,
                            capture_output=True, timeout=3, check=True)
    data = json.loads(result.stdout)
    assert time.monotonic() - start < 3
    for secret in (b'fixture-', b'ada@example.test', b'grace', b'private-project',
                   b'prompt-canary', b'header-canary', str(daemon.home).encode()):
        assert secret not in result.stdout + result.stderr
    assert data['service']['state'] == 'running'
    return data['recent_routes']


def served(daemon, expected_models, reason, *args, **kwargs):
    before = history(daemon)
    status, _, posts = daemon.send(*args, **kwargs)
    assert (status, [m for m, _ in posts]) == (200, expected_models), (status, posts)
    after = history(daemon)
    assert after[1:] == before[:19]
    model = posts[-1][0]
    provider = {'cloud': 'ollama-cloud', 'vendor/model': 'openrouter'}.get(model, 'meridian')
    visible = 'Private model' if provider != 'meridian' else model
    row = after[0]
    assert (row['provider'], row['model'], row['reason']) == (provider, visible, reason), row
    assert row['at_ms'] > 0
    return row


def served_route_matches_upstream(binary):
    routes = {
        'smart': {'mode': 'intelligent', 'targets': targets('claude', 'gpt', 'cloud')},
        'genius': {'targets': [AUTO]},
        'responsive': {'targets': targets('cloud', 'gpt')},
        'efficient': {'mode': 'saving', 'targets': targets('claude'), 'saving': targets('gpt')},
        'private-project': {'mode': 'pinned', 'targets': targets('gpt')},
    }
    with running(binary, routes) as daemon:
        daemon.ready('smart', ['preferred'] * 3)
        assert history(daemon) == []
        row = served(daemon, [CLAUDE], ORDERED, 'genius', content='prompt-canary',
                     x_custom='header-canary')
        assert row['alias'] == 'genius'
        served(daemon, [GPT], 'Skipped a target that cannot carry this request',
               'responsive', content=REASONING)
        served(daemon, [GPT], 'Healthy target in saving mode', 'efficient', 'save')
        served(daemon, [CLAUDE], ORDERED, 'efficient')
        row = served(daemon, [GPT], 'Pinned target', 'private-project', 'pin')
        assert row['alias'] == 'Custom route'
        served(daemon, [CLAUDE], 'Preferred healthy target', 'smart', 'first')
        daemon.state['status'][CLAUDE] = 503
        served(daemon, [CLAUDE, GPT], 'Retried after a temporary failure', 'smart')
        daemon.state['status'][GPT] = 429
        served(daemon, [CLAUDE, GPT, 'cloud'], RATE_LIMIT, 'smart', 'fixture-session')
        daemon.state['status'].clear()
        served(daemon, ['cloud'], 'Reused session binding', 'smart', 'fixture-session', 'continue')


def history_constraints(binary):
    sonnet = {'connection': 'claude', 'model': 'claude-sonnet-5-6'}
    routes = {'smart': {'targets': [*targets('claude', 'router'), sonnet], 'allow_paid': True}}
    answers = usage()
    with running(binary, routes, answers) as daemon:
        daemon.ready('smart', ['preferred'] * 3)
        daemon.state['status'][CLAUDE] = 429
        served(daemon, [CLAUDE, 'vendor/model'], RATE_LIMIT, 'smart', 'old', messages=TOOL_TURN[:1])
        daemon.state['status'].clear()
        answers[MERIDIAN]['profiles'][0]['windows'].append({
            'type': 'seven_day_opus', 'utilization': 1, 'resetsAt': int((time.time() + 3600) * 1000)})
        daemon.start()
        daemon.ready('smart', ['exhausted', 'preferred', 'preferred'])
        assert history(daemon) == []
        served(daemon, ['vendor/model'], 'Skipped an exhausted target', 'smart', messages=TOOL_TURN[:1])
        served(daemon, [sonnet['model']], 'Kept history on a compatible target',
               'smart', messages=TOOL_TURN)
        served(daemon, ['vendor/model'], 'Reused remembered target',
               'smart', 'old', 'continue', messages=TOOL_TURN)


def records_at_headers(binary):
    routes = {'smart': {'targets': targets('claude')}}
    release = threading.Event()

    def hold_body(upstream):
        upstream.rfile.read(int(upstream.headers['Content-Length']))
        upstream.send_response(200)
        upstream.send_header('Content-Type', 'application/json')
        upstream.send_header('Content-Length', '2')
        upstream.end_headers()
        release.wait(10)
        upstream.wfile.write(b'{}')

    with running(binary, routes) as daemon, patch.object(Upstream, 'do_POST', hold_body):
        daemon.ready('smart', ['preferred'])
        with ThreadPoolExecutor(max_workers=1) as pool:
            result = pool.submit(daemon.send, 'smart')
            try:
                until = time.monotonic() + 5
                while time.monotonic() < until:
                    rows = history(daemon)
                    if rows:
                        break
                    time.sleep(.025)
                assert [row['model'] for row in rows] == [CLAUDE] and not result.done()
            finally:
                release.set()
            assert result.result(timeout=5)[0] == 200
            assert history(daemon) == rows


def no_phantom_success(binary):
    routes = {'smart': {'targets': [AUTO, *targets('claude')]},
              'genius': {'mode': 'intelligent', 'targets': targets('claude')}}
    with running(binary, routes) as daemon:
        daemon.ready('smart', ['preferred', 'preferred'])
        daemon.refused(409, 'genius', 'missing', 'continue')
        daemon.state['status'][CLAUDE] = 503
        status, _, calls = daemon.send('smart')
        assert (status, [m for m, _ in calls]) == (503, [CLAUDE])
        assert history(daemon) == []
        daemon.state['status'].clear()

        # Block the commit after the provisional binding is saved and before headers arrive.
        daemon.state['posts'].clear()
        daemon.state['hold'][CLAUDE] = time.time() + 10
        with ThreadPoolExecutor(max_workers=1) as pool:
            result = pool.submit(daemon.send, 'genius', 'commit')
            try:
                for _ in range(200):
                    if daemon.state['posts']:
                        break
                    time.sleep(.025)
                assert daemon.state['posts'] and not daemon.binding('commit')['committed']
                assert history(daemon) == []
                store = daemon.home / 'rproxy/session-routes.json'
                store.rename(store.with_suffix('.backup'))
                store.mkdir()
            finally:
                daemon.state['hold'].clear()
            assert result.result(timeout=5)[0] == 500
        assert history(daemon) == []


def status_does_not_rotate(binary):
    first, second = targets('claude', 'gpt')
    routes = {'smart': {'mode': 'spread', 'targets': [{**first, 'weight': 3}, second],
                        'policy': {'five_hour': .01, 'weekly': .01}}}
    with running(binary, routes) as daemon:
        expected = []
        for poll in (False, True):
            if poll:
                daemon.start()
            daemon.ready('smart', ['preferred', 'preferred'])
            sequence = []
            for index in range(21):
                model, _ = daemon.sent('smart', f'turn-{poll}-{index}')
                sequence.append(model)
                if poll:
                    rows = history(daemon)
                    assert [row['model'] for row in rows] == sequence[:-21:-1]
                    assert all(row['reason'] == 'Weighted turn' for row in rows)
            if poll:
                assert sequence == expected and len(rows) == 20
            else:
                assert sequence[:4] == [CLAUDE, CLAUDE, GPT, CLAUDE]
                expected = sequence


if __name__ == '__main__':
    candidate = str(Path(sys.argv[1]).resolve(strict=True))
    for scenario in (served_route_matches_upstream, history_constraints,
                     records_at_headers, no_phantom_success, status_does_not_rotate):
        scenario(candidate)
    print('status routing fixtures passed')
