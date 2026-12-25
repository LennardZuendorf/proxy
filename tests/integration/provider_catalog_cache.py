"""Loopback test for independent, passive runtime catalog refresh."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from intelligent_routing import Fixture
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer


class Stalled(Fixture):
    calls = []
    go_exhausted = False
    gate = threading.Event()
    entered = threading.Event()
    rotated_gate = threading.Event()
    rotated_entered = threading.Event()
    cloud_recovered = threading.Event()
    old_cloud_finished = threading.Event()

    def do_GET(self):
        if self.path == '/api/tags':
            if self.headers.get('Authorization') == 'Bearer fixture-new-cloud':
                self.cloud_recovered.set()
                self.calls.append(('GET', self.path))
                self.reply({'models': [{'name': 'new-cloud-model'}]})
                return
            self.entered.set()
            self.gate.wait(20)
            try:
                super().do_GET()
            except (BrokenPipeError, ConnectionResetError):
                pass
            finally:
                self.old_cloud_finished.set()
            return
        if self.path == '/api/balance' and self.headers.get('Authorization') == 'Bearer fixture-new-cloud':
            self.calls.append(('GET', self.path))
            self.send_error(503)
            return
        if self.path != '/inference/go/v1/models':
            super().do_GET()
            return
        self.calls.append(('GET', self.path))
        text = {'input': ['text'], 'output': ['text']}
        standard = {'type': 'chat', 'modalities': text}
        models = [
            {'id': 'go-fixture', **standard, 'capabilities': {
                'tools': {'supported': True}, 'reasoning': {'efforts': ['high']}}},
            {'id': 'no-tools', **standard},
            {'id': 'embedding', **standard, 'type': 'embedding'},
            {'id': 'image-input', **standard, 'modalities': {'input': ['image'], 'output': ['text']}},
            {'id': 'image-output', **standard, 'modalities': {'input': ['text'], 'output': ['image']}},
        ]
        if self.headers.get('Authorization') == 'Bearer fixture-rotated':
            self.rotated_entered.set()
            self.rotated_gate.wait(20)
            models = [{**models[0], 'id': 'rotated-model'}]
        self.reply({'object': 'list', 'data': models})


def run(binary):
    server = LoopbackServer(('127.0.0.1', 0), Stalled)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as home:
            config = Path(home) / 'rproxy/settings.json'
            config.parent.mkdir()
            settings = {'connections': {'cloud': {'provider': 'ollama-cloud', 'included_only_confirmed': True},
                                        'go': {'provider': 'opencode-go', 'included_only_confirmed': True}},
                        'routes': {'smart': {'mode': 'intelligent', 'preferred': [
                            {'connection': 'cloud', 'model': 'cloud-fixture'},
                            {'connection': 'go', 'model': 'go-fixture'}]}}}
            cases = {
                'exact-id': ('go-fixture-v2', None, 'model_not_found'),
                'chat-type': ('embedding', None, 'text_unsupported'),
                'text-input': ('image-input', None, 'text_unsupported'),
                'text-output': ('image-output', None, 'text_unsupported'),
                'tools': ('no-tools', None, 'tools_unverified'),
                'effort': ('go-fixture', 'low', 'effort_unverified'),
                'confirmed': ('go-fixture', 'high', 'preferred'),
            }
            for alias, (model, effort, _) in cases.items():
                target = {'connection': 'go', 'model': model}
                if effort:
                    target['effort'] = effort
                settings['routes'][alias] = {'mode': 'default', 'preferred': [target]}
            config.write_text(json.dumps(settings))
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0))
                port = sock.getsockname()[1]
            env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, PROXY_ADDR=f'127.0.0.1:{port}',
                       RPROXY_QUOTA_TEST_BASE_URL=f'http://127.0.0.1:{server.server_port}',
                       OLLAMA_API_KEY='fixture-cloud', OPENCODE_API_KEY='fixture-go', FIXTURE_ROTATED='fixture-rotated', FIXTURE_NEW_CLOUD='fixture-new-cloud')
            with subprocess.Popen([binary], env=env) as proc:
                try:
                    def request(method, path, body=None, headers=None):
                        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=2)
                        try:
                            conn.request(method, path, json.dumps(body) if body is not None else None, headers or {})
                            response = conn.getresponse()
                            return response.status, json.loads(response.read())
                        finally:
                            conn.close()
                    assert Stalled.entered.wait(5), 'catalog request did not start'
                    for _ in range(200):
                        try:
                            status, explain = request('GET', '/internal/routes/explain?alias=smart')
                            if (status == 200 and (explain.get('decision') or {}).get('connection') == 'go'
                                    and explain['candidates'][1]['classification'] == 'healthy'):
                                break
                        except OSError:
                            pass
                        time.sleep(.025)
                    else:
                        raise AssertionError(('other provider blocked', explain))
                    assert 'catalog_pending' in json.dumps(explain), explain
                    before = len([c for c in Stalled.calls if c[0] == 'GET'])
                    for alias, (_, _, reason) in cases.items():
                        _, case = request('GET', f'/internal/routes/explain?alias={alias}&protocol=responses&tools=true')
                        assert case['candidates'][0]['reason'] == reason, case
                    _, case = request('GET', '/internal/routes/explain?alias=smart&protocol=messages')
                    assert all(row['reason'] == 'protocol_unsupported' for row in case['candidates']), case
                    _, case = request('GET', '/internal/routes/explain?alias=tools')
                    assert case['decision']['model'] == 'no-tools', case
                    for i in range(3):
                        request('GET', '/internal/routes/explain?alias=smart')
                        status, data = request('POST', '/v1/responses', {'model': 'smart', 'input': 'hello', 'store': False},
                                               {'Content-Type': 'application/json', 'x-rproxy-client': 'fixture',
                                                'x-rproxy-session': str(i), 'x-rproxy-session-state': 'new'})
                        assert status == 200, (status, data)
                    assert len([c for c in Stalled.calls if c[0] == 'GET']) == before, Stalled.calls
                    settings['connections']['go']['key_env'] = 'FIXTURE_ROTATED'
                    config.write_text(json.dumps(settings))
                    assert Stalled.rotated_entered.wait(5), 'rotated catalog request did not start'
                    _, pending = request('GET', '/internal/routes/explain?alias=smart')
                    assert pending['decision'] is None, pending
                    assert pending['candidates'][1]['reason'] == 'catalog_pending', pending
                    # The target may be fine once its catalog is read, so the session waits.
                    store = config.with_name('session-routes.json')
                    before = store.read_text()
                    status, reply = request('POST', '/v1/responses', {'model': 'smart', 'input': 'hello', 'store': False},
                                            {'Content-Type': 'application/json', 'x-rproxy-client': 'fixture',
                                             'x-rproxy-session': '0', 'x-rproxy-session-state': 'continue'})
                    assert status == 503 and 'Retry' in reply['error']['message'], reply
                    assert store.read_text() == before

                    Stalled.rotated_gate.set()
                    for _ in range(120):
                        _, rotated = request('GET', '/internal/routes/explain?alias=smart')
                        if rotated['candidates'][1]['reason'] == 'model_not_found':
                            break
                        time.sleep(.025)
                    else:
                        raise AssertionError(('old model leaked across credentials', rotated))
                    assert rotated['decision'] is None, rotated

                    settings['connections']['cloud']['key_env'] = 'FIXTURE_NEW_CLOUD'
                    config.write_text(json.dumps(settings))
                    assert Stalled.cloud_recovered.wait(5), 'new cloud catalog did not refresh'
                    Stalled.gate.set()
                    assert Stalled.old_cloud_finished.wait(5), 'old response did not complete'
                    for _ in range(120):
                        _, explain = request('GET', '/internal/routes/explain?alias=smart')
                        if explain['candidates'][0]['reason'] == 'model_not_found':
                            break
                        time.sleep(.025)
                    else:
                        raise AssertionError(('old cloud catalog replaced new context', explain))

                    settings['routes']['smart']['preferred'][0]['model'] = 'new-cloud-model'
                    config.write_text(json.dumps(settings))
                    _, explain = request('GET', '/internal/routes/explain?alias=smart')
                    # The catalog has the model. Without `allow_paid` it also needs a reading.
                    assert explain['decision'] is None, explain
                    assert explain['candidates'][0]['quota_freshness'] == 'unavailable', explain
                    assert explain['candidates'][0]['reason'] == 'allowance_unverified', explain
                finally:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        Stalled.gate.set()
        Stalled.rotated_gate.set()
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    run(os.path.abspath(sys.argv[1]))
    print('provider catalog cache fixtures passed')
