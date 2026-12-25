"""A damaged smart-session store must not prevent routes in default mode starting."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

with tempfile.TemporaryDirectory() as home:
    config = Path(home) / 'rproxy/settings.json'
    config.parent.mkdir()
    config.write_text(json.dumps({'aliases': {'legacy': {'primary': {'provider': 'chatgpt', 'model': 'fixture'}}}}))
    store = config.with_name('session-routes.json')
    store.write_text('broken session store')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    env = dict(os.environ, XDG_CONFIG_HOME=home, PROXY_ADDR=f'127.0.0.1:{port}')
    with subprocess.Popen([sys.argv[1]], env=env, stderr=subprocess.PIPE) as proc:
        try:
            for _ in range(100):
                try:
                    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=1)
                    conn.request('GET', '/v1/models')
                    result = json.loads(conn.getresponse().read())
                    break
                except ConnectionError:
                    time.sleep(.025)
            else:
                raise AssertionError('proxy did not start with a corrupt store')
            assert [m['id'] for m in result['data']] == ['legacy'], result
            assert store.read_text() == 'broken session store'
        finally:
            proc.terminate()
            _, stderr = proc.communicate(timeout=5)
        assert b'Session routing unavailable' in stderr
