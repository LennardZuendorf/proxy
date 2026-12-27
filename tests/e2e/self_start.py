"""Run: python3 tests/e2e/self_start.py /path/to/rproxy, with omp, opencode, pi and claude on PATH.

Each client sends its first prompt while no rproxy server runs. Nothing here starts one."""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

from claude_code import MODEL, Fixture, event

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

ANSWER = 'SELF_START_ANSWER_51877'
PROMPT = 'Reply with one word.'


def tool_call(command):
    return (event('content_block_start', index=0, content_block={'type': 'tool_use', 'id': 'toolu_fixture', 'name': 'bash', 'input': {}})
            + event('content_block_delta', index=0, delta={'type': 'input_json_delta', 'partial_json': json.dumps({'command': command})}))


class Answer(Fixture):
    def do_POST(self):
        self.rfile.read(int(self.headers['Content-Length']))
        self.server.requests.append(self.path)
        command, self.server.command = self.server.command, None
        message = {'id': 'msg_fixture', 'type': 'message', 'role': 'assistant', 'model': MODEL, 'content': [],
                   'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}
        block = tool_call(command) if command else (
            event('content_block_start', index=0, content_block={'type': 'text', 'text': ''})
            + event('content_block_delta', index=0, delta={'type': 'text_delta', 'text': ANSWER}))
        self.reply(event('message_start', message=message) + block
                   + event('content_block_stop', index=0)
                   + event('message_delta', delta={'stop_reason': 'tool_use' if command else 'end_turn', 'stop_sequence': None},
                           usage={'output_tokens': 1})
                   + event('message_stop'), 'text/event-stream')


def listening(port):
    with socket.socket() as probe:
        probe.settimeout(.2)
        return probe.connect_ex(('127.0.0.1', port)) == 0


def run(command, env, cwd, stdin=None):
    result = subprocess.run(command, cwd=cwd, env=env, input=stdin or '', text=True, capture_output=True, timeout=120)
    assert result.returncode == 0, (command, result.stdout, result.stderr)
    return result.stdout + result.stderr


def environment(base, port, upstream):
    env = {'HOME': str(base), 'PATH': os.environ['PATH'], 'TERM': 'dumb', 'NO_COLOR': '1', 'TMPDIR': str(base),
           'PROXY_ADDR': f'127.0.0.1:{port}', 'MERIDIAN_ADDR': f'127.0.0.1:{upstream}',
           'PI_OFFLINE': '1', 'PI_CODING_AGENT_DIR': str(base / 'pi'), 'CLAUDE_CONFIG_DIR': str(base / 'claude'),
           'DISABLE_TELEMETRY': '1', 'DISABLE_ERROR_REPORTING': '1', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1',
           'OPENCODE_DISABLE_MODELS_FETCH': 'true',
           'HTTP_PROXY': 'http://127.0.0.1:1', 'HTTPS_PROXY': 'http://127.0.0.1:1', 'NO_PROXY': '127.0.0.1,localhost'}
    for key in ('CONFIG', 'DATA', 'CACHE', 'STATE'):
        env[f'XDG_{key}_HOME'] = str(base / key.lower())
        (base / key.lower()).mkdir()
    return env


def install(name):
    return lambda binary, env, cwd: run([binary, 'install', name], env, cwd)


def connect_claude(binary, env, cwd):
    run([binary, 'settings'], env, cwd, stdin='c\n3\ny\nq\n')


CLIENTS = {
    'omp': (install('omp'), ['omp', '--model', 'rproxy/genius', '--no-title', '--offline', '--no-lsp', '--no-pty', '-p', PROMPT]),
    'opencode': (install('opencode'), ['opencode', '--standalone', 'run', '--model', 'rproxy/genius', '--auto', PROMPT]),
    'pi': (install('pi'), ['pi', '--model', 'rproxy/genius', '--no-session', '-p', PROMPT]),
    'claude': (connect_claude, ['claude', '--print', '--no-session-persistence', '--strict-mcp-config', '--model', 'genius', PROMPT]),
}


def first_prompt(binary, name, upstream, server, lose_server=False):
    setup, command = CLIENTS[name]
    with tempfile.TemporaryDirectory(prefix=f'rproxy-self-start-{name}-') as tmp:
        base = Path(tmp)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        env = environment(base, port, upstream)
        work = base / 'work'
        work.mkdir()
        settings = base / 'config/rproxy/settings.json'
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'aliases': {'genius': {'primary': {'provider': 'meridian', 'model': MODEL}}}}))
        try:
            setup(binary, env, work)
            assert not listening(port), 'setup started the server'
            server.requests.clear()
            if lose_server:
                # The tool takes the server away between two model requests of one run.
                server.command = f'"{binary}" stop && rm "{base}"/config/rproxy/stopped-*'
            output = run(command, env, work)
            assert ANSWER in output, output
            assert server.requests, 'the prompt did not pass through rproxy'
            assert listening(port), 'the server did not stay up'
        finally:
            subprocess.run([binary, 'stop'], env=env, capture_output=True, timeout=30)


def main(binary, names):
    for name in names:
        assert shutil.which(name), f'{name} must be on PATH'
    with LoopbackServer(('127.0.0.1', 0), Answer) as server:
        server.requests, server.command = [], None
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            for name in names:
                first_prompt(binary, name, server.server_port, server)
                print(f'PASS: {name} answered its first prompt with no server running')
            if 'pi' in names:
                first_prompt(binary, 'pi', server.server_port, server, lose_server=True)
                print('PASS: pi started a server lost during a run before its next request')
        finally:
            server.shutdown()
            worker.join()


if __name__ == '__main__':
    main(str(Path(sys.argv[1]).resolve()), sys.argv[2:] or list(CLIENTS))
