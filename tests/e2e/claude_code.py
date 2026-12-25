"""Run: python3 tests/e2e/claude_code.py /path/to/rproxy, with claude on PATH."""
import json, os, shutil, socket, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

MARKER = 'CLAUDE_SMOKE_PROMPT_67941'
FILE_MARKER = 'CLAUDE_SMOKE_FILE_91572'
MODEL = 'fixture-opus'

def event(kind, **fields):
    return f'event: {kind}\ndata: {json.dumps(dict(type=kind, **fields))}\n\n'.encode()

class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        if self.path == '/v1/usage/quota/all':
            return self.reply(b'{"profiles":[]}', 'application/json')
        assert self.path == '/v1/models', self.path
        self.reply(json.dumps({'object':'list','data':[{'id':MODEL,'object':'model','owned_by':'anthropic'}]}).encode(), 'application/json')
    def reply(self, body, content_type):
        self.send_response(200); self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.requests.append((self.path, body))
        found = any(isinstance(c, dict) and c.get('type') == 'tool_result' for m in body['messages'] for c in (m.get('content') if isinstance(m.get('content'), list) else []))
        start = event('message_start', message={'id':'msg_fixture','type':'message','role':'assistant','model':MODEL,'content':[],'stop_reason':None,'stop_sequence':None,'usage':{'input_tokens':10,'output_tokens':1}})
        if not found:
            block = event('content_block_start', index=0, content_block={'type':'tool_use','id':'toolu_fixture','name':'Read','input':{}}) + event('content_block_delta', index=0, delta={'type':'input_json_delta','partial_json':json.dumps({'file_path':str(self.server.file)})})
            reason = 'tool_use'
        else:
            block = event('content_block_start', index=0, content_block={'type':'text','text':''}) + event('content_block_delta', index=0, delta={'type':'text_delta','text':FILE_MARKER})
            reason = 'end_turn'
        self.reply(start + block + event('content_block_stop', index=0) + event('message_delta', delta={'stop_reason':reason,'stop_sequence':None}, usage={'output_tokens':10}) + event('message_stop'), 'text/event-stream')

def sandboxed(port, command):
    # macOS closes every other connection. Elsewhere the dead proxy variables below do it.
    if sys.platform != 'darwin': return command
    profile = f'(version 1)(allow default)(deny network-outbound)(allow network-outbound (remote ip "localhost:{port}"))'
    return ['/usr/bin/sandbox-exec', '-p', profile, *command]

def main(binary):
    claude = shutil.which('claude')
    assert claude, 'claude must be on PATH'
    with tempfile.TemporaryDirectory(prefix='rproxy-claude-') as tmp, LoopbackServer(('127.0.0.1', 0), Fixture) as server:
        home = Path(tmp); (home/'marker.txt').write_text(FILE_MARKER)
        server.file = home/'marker.txt'; server.requests = []
        worker = threading.Thread(target=server.serve_forever); worker.start()
        try:
            with socket.socket() as sock:
                sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
            settings = home / 'config/rproxy/settings.json'
            settings.parent.mkdir(parents=True)
            settings.write_text(json.dumps({'aliases': {'genius': {
                'primary': {'provider': 'meridian', 'model': MODEL}
            }}}))
            env = {'PATH':os.environ['PATH'],'HOME':tmp,'CLAUDE_CONFIG_DIR':str(home/'claude'), 'XDG_CONFIG_HOME':str(home/'config'), 'TMPDIR':tmp, 'PROXY_ADDR':f'127.0.0.1:{port}', 'MERIDIAN_ADDR':f'127.0.0.1:{server.server_port}', 'MERIDIAN_API_KEY':'fixture-key', 'ANTHROPIC_API_KEY':'fixture-client-key', 'ANTHROPIC_BASE_URL':f'http://127.0.0.1:{port}', 'DISABLE_TELEMETRY':'1', 'DISABLE_ERROR_REPORTING':'1', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC':'1', 'HTTP_PROXY':'http://127.0.0.1:1', 'HTTPS_PROXY':'http://127.0.0.1:1', 'NO_PROXY':'127.0.0.1,localhost'}
            with tempfile.TemporaryFile(mode='w+') as proxy_log, subprocess.Popen(sandboxed(server.server_port, [str(Path(binary).resolve())]), env=env, cwd=tmp, stdout=proxy_log, stderr=subprocess.STDOUT, text=True) as proxy:
                try:
                    deadline=time.monotonic()+10
                    while True:
                        if proxy.poll() is not None:
                            proxy_log.seek(0)
                            raise RuntimeError('proxy exited: '+proxy_log.read())
                        try:
                            with socket.create_connection(('127.0.0.1',port),timeout=.2): break
                        except OSError:
                            if time.monotonic()>deadline: raise
                            time.sleep(.05)
                    cmd=sandboxed(port, [claude,'--bare','--print','--no-session-persistence','--strict-mcp-config','--model','genius','--tools','Read','--allowedTools','Read','--output-format','json',f'{MARKER}: Read marker.txt and report its contents.'])
                    result=subprocess.run(cmd,cwd=tmp,env=env,stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=60)
                    assert result.returncode == 0, (result.returncode,result.stdout,result.stderr)
                    posts=server.requests
                    assert len(posts)>=2, posts
                    assert all(path.split('?', 1)[0]=='/v1/messages' and body['model']==MODEL for path,body in posts), posts
                    assert MARKER in json.dumps(posts[0][1]['messages']), posts[0]
                    assert FILE_MARKER in json.dumps(posts[-1][1]['messages']), posts[-1]
                    assert FILE_MARKER in result.stdout, result.stdout
                    print('PASS: real Claude Code prompt and Read tool result traversed legacy /v1/messages; fixture response returned to client')
                    print(f'Observed {len(posts)} Messages requests; clients pointed at loopback only.')
                finally:
                    if proxy.poll() is None:
                        proxy.terminate()
                        try:
                            proxy.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            proxy.kill()
                            proxy.wait()
        finally:
            server.shutdown(); worker.join()
if __name__ == '__main__': main(sys.argv[1])
