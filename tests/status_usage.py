"""Quota status against the disposable loopback daemon from live_usage."""
import json
from pathlib import Path
import subprocess
import sys
import time

from live_usage import CONNECTIONS, KEY, MERIDIAN, OLLAMA, key, router, targets, usage


def status(daemon):
    root = str(daemon.home)
    env = {**daemon.env(), 'PROXY_ADDR': f'127.0.0.1:{daemon.port}'}
    start = time.monotonic()
    read = subprocess.run([daemon.binary, 'status', '--json'], env=env, capture_output=True, timeout=3)
    assert read.returncode == 0 and len(read.stdout) <= 256 * 1024
    result = json.loads(read.stdout)
    assert time.monotonic() - start < 3 and result['service']['state'] == 'running'
    for marker in (b'private-', b'ada@example.test', b'fixture-', b'hosted-v1-', b'meridian-v1-', root.encode()):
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
        assert auto['position'] == 1 and auto['list'] == 'saving' and not auto['blocked']
        assert len(opus['windows']) == 3 and len(auto['windows']) == 2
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


if __name__ == '__main__':
    waiting_is_not_stopped(str(Path(sys.argv[1]).resolve(strict=True)))
