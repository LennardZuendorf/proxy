"""Quota status against the disposable loopback daemon from live_usage."""
import json
from pathlib import Path
import subprocess
import sys
import threading
import time

from live_usage import CONNECTIONS, GPT, KEY, MERIDIAN, OLLAMA, Upstream, key, router, targets, usage


def status(daemon):
    root = str(daemon.home)
    env = {**daemon.env(), 'PROXY_ADDR': f'127.0.0.1:{daemon.port}'}
    start = time.monotonic()
    read = subprocess.run([daemon.binary, 'status', '--json'], env=env, capture_output=True, timeout=3)
    assert read.returncode == 0 and len(read.stdout) <= 256 * 1024
    result = json.loads(read.stdout)
    assert time.monotonic() - start < 3 and result['service']['state'] == 'running'
    for marker in (b'private-', b'ada@example.test', b'grace', b'fixture-', b'hosted-v1-', b'meridian-v1-', root.encode()):
        assert marker not in read.stdout + read.stderr
    return result.get('quota')


def wait_for(daemon, predicate):
    until = time.monotonic() + 8
    while time.monotonic() < until:
        result = status(daemon)
        if predicate(result):
            return result
        time.sleep(.1)
    raise AssertionError(result)


def waiting_is_not_stopped(binary):
    answers = usage()
    answers[OLLAMA] = 'hang'
    answers[KEY] = key(None, None)
    sample = answers[MERIDIAN]['profiles'][0]
    sample['windows'].append({'type': 'seven_day_opus', 'utilization': 1})
    connections = {**CONNECTIONS, 'cloud': {**CONNECTIONS['cloud'], 'allow_paid': True},
                   'private-big': {**CONNECTIONS['router'], 'monthly_budget_usd': 12},
                   'private-small': {**CONNECTIONS['router'], 'monthly_budget_usd': 6}}
    settings = {'connections': connections, 'routes': {
        'private-1': {'targets': targets('cloud', 'claude'), 'saving': [{'connection': 'claude', 'model': 'auto'}]},
        'private-2': {'allow_paid': True, 'targets': targets('cloud', 'router') +
                      [{'connection': name, 'model': 'vendor/model'} for name in ('private-big', 'private-small')]}}}
    with router(binary, settings, answers, start=False) as daemon:
        root = str(daemon.home)
        env = {**daemon.env(), 'PATH': root, 'XDG_CACHE_HOME': root, 'XDG_DATA_HOME': root, 'XDG_STATE_HOME': root}
        daemon.env = lambda: env
        daemon.start()
        quota = wait_for(daemon, lambda q: q and q['targets'][-1]['windows'] and q['targets'][1]['windows'])
        assert quota['freshness'] == 'unavailable' and quota['observed_at_ms'] is None
        free, opus, auto, paid, no_budget, big, small = quota['targets']
        assert free['waiting_for_usage'] and not paid['waiting_for_usage']
        assert free['private_ordinal'] == 1 and paid['private_ordinal'] == 2
        assert opus['position'] == 2 and opus['list'] == 'main' and opus['blocked']
        assert auto['position'] == 1 and auto['list'] == 'saving' and auto['blocked']
        assert len(opus['windows']) == 3 and auto['windows'] == opus['windows']
        assert {w['kind'] for w in auto['windows']} == {'five_hour', 'weekly', 'weekly_family'}
        assert auto['observed_at_ms'] == sample['fetchedAt']
        assert no_budget['freshness'] == 'unavailable' and not no_budget['waiting_for_usage']
        assert big['windows'][0]['remaining_percent'] == 50 and not big['blocked']
        assert small['windows'][0]['remaining_percent'] == 0 and small['blocked']
        for _ in range(4):
            assert status(daemon)['targets'][2]['observed_at_ms'] == sample['fetchedAt']
        for path in (OLLAMA, MERIDIAN, KEY):
            assert daemon.state['gets'].count(path) == 1, daemon.state['gets']
        assert daemon.state['posts'] == []
        (daemon.home / 'rproxy/settings.json').write_text('{')
        wait_for(daemon, lambda q: q is None)


def cold_meridian_waits_for_safe_usage(binary):
    """The same GPT seat needs a reading only when spending lacks consent."""
    settings = {'connections': {'gpt': {**CONNECTIONS['gpt'], 'allow_paid': True}},
                'routes': {'free': {'targets': targets('gpt')},
                           'paid': {'allow_paid': True, 'targets': targets('gpt')}}}
    reading, release = threading.Event(), threading.Event()

    class DelayedUsage(Upstream):
        def do_GET(self):
            if self.path == MERIDIAN:
                reading.set()
                assert release.wait(12)
            super().do_GET()

    with router(binary, settings, usage(), start=False) as daemon:
        root = str(daemon.home)
        env = dict(daemon.env(), PATH=root, XDG_CACHE_HOME=root, XDG_DATA_HOME=root, XDG_STATE_HOME=root)
        daemon.env = lambda: env
        daemon.server.RequestHandlerClass = DelayedUsage
        try:
            daemon.start()
            assert reading.wait(5)
            pending = wait_for(daemon, lambda q: q and q['targets'][0].get('waiting_for_usage'))
            free, paid = pending['targets']
            assert free['freshness'] == 'unavailable' and free['observed_at_ms'] is None
            assert paid['waiting_for_usage'] is False
            daemon.refused(503, 'free')
            assert daemon.sent('paid') == (GPT, None)
        finally:
            release.set()
        ready = wait_for(daemon, lambda q: q and q['freshness'] == 'fresh')
        assert all(t['waiting_for_usage'] is False for t in ready['targets'])
        assert daemon.sent('free') == (GPT, 'grace')
        assert daemon.state['gets'].count(MERIDIAN) == 1


if __name__ == '__main__':
    candidate = str(Path(sys.argv[1]).resolve(strict=True))
    waiting_is_not_stopped(candidate)
    cold_meridian_waits_for_safe_usage(candidate)
