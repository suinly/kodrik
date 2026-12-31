"""macOS: python3 -I gpui-client/test-gateway.py [--check | --unified]. Only use synthetic inputs."""
import re, hashlib, json, secrets, subprocess, sys, tempfile, threading, time, uuid
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST = '127.0.0.1'
ROOT = Path(__file__).resolve().parent
SITE = ROOT / 'target/site'
BIN = (ROOT.parent / "target/debug/kodrik").resolve()
CHAT = '/api/chat/'


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != '/v1/chat/completions':
            return self.send_error(404)
        payload = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        stream = payload.get('stream')
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream' if stream else 'application/json')
        self.end_headers()
        if not stream:
            self.wfile.write(b'{"choices":[{"index":0,"message":{"role":"assistant","content":"Local fixture"},"finish_reason":"stop"}]}')
            return
        try:
            chunks = ['Synthetic ', 'local ', 'response ', 'for ', 'Horizon ', 'streaming ', 'and ', 'reconnect ', 'testing. ']
            if '--faces' in sys.argv and '[emotion:happy]' in json.dumps(payload):
                chunks[0] = '[emotion:surprised]Synthetic '
                chunks[3:4] = ['[emot', 'ion:happy]for ']
                chunks[-2] = '[emotion:neutral]reconnect '
            if 'Instant worried reply' in json.dumps(payload):
                chunks = ['[emotion:worried]Коротко.']
            for chunk in chunks:
                delta = {'index': 0, 'delta': {'content': chunk}, 'finish_reason': None}
                self.wfile.write(('data: ' + json.dumps({'choices': [delta]}) + '\n\n').encode())
                if len(chunks)>1: time.sleep(.45)
            self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
        except ConnectionError:
            pass


def upstream(method, path, body=b''):
    conn = HTTPConnection(HOST, port, timeout=60)
    conn.request(method, path, body, {'Cookie': 'kodrik_web_session=' + token,
                                     'Origin': origin, 'Content-Type': 'application/json'})
    return conn.getresponse()


def api(path, payload=None):
    with upstream('GET' if payload is None else 'POST', CHAT + path, json.dumps(payload).encode() if payload is not None else b'') as r:
        data = r.read()
        if r.status >= 300:
            raise RuntimeError((r.status, data[:500]))
        return json.loads(data)


class Preview(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get('Host') != origin[7:] or self.headers.get('Sec-Fetch-Site', 'none') not in ('same-origin', 'none'):
            return self.send_error(403)
        path = self.path.partition('?')[0]
        if self.command == 'POST':
            if self.headers.get('Origin') != origin:
                return self.send_error(403)
            body = b''
            if path == CHAT + 'send':
                try:
                    n = int(self.headers.get('Content-Length', 0))
                    if not 0 < n <= 16384:
                        return self.send_error(400)
                    obj = json.loads(self.rfile.read(n))
                    if set(obj) != {'id', 'text', 'request_id'} or obj['id'] != sid or not isinstance(obj['text'], str) or obj['text'].lstrip().startswith('/'):
                        return self.send_error(400)
                    uuid.UUID(str(obj['request_id']))
                    body = json.dumps(obj).encode()
                except (ValueError, TypeError):
                    return self.send_error(400)
            elif not re.fullmatch(re.escape(session) + r'/runs/[0-9a-f-]{36}/stop', path):
                return self.send_error(404)
        elif path in ('/api/profile', session, session + '/events', session + '/run') or re.fullmatch(re.escape(session) + r'/requests/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}', path, re.I):
            body = b''
        else:
            file = path[1:] or 'index.html'
            types = {'marked.js':'text/javascript', 'transport.js':'text/javascript', 'live.js':'text/javascript', 'index.html':'text/html; charset=utf-8', 'app.js':'text/javascript', 'start.js':'text/javascript', 'app_bg.wasm':'application/wasm', 'IBMPlexSans-Regular.ttf':'font/ttf'}
            if file not in types or not (SITE / file).is_file():
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', types[file])
            self.send_header('Cache-Control', 'no-store')
            self.send_header('Content-Security-Policy', "default-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' blob: data:; connect-src 'self'")
            self.end_headers()
            self.wfile.write((SITE / file).read_bytes())
            return
        try:
            with upstream(self.command, self.path, body) as r:
                self.send_response(r.status)
                self.send_header('Content-Type', r.headers.get('Content-Type', 'application/json'))
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                while chunk := r.read1(65536):
                    self.wfile.write(chunk)
        except ConnectionError:
            pass

    do_POST = do_GET


with tempfile.TemporaryDirectory(dir='/private/tmp') as tmp, ThreadingHTTPServer((HOST, 0), Model) as model, ThreadingHTTPServer((HOST, 0), Preview) as web:
    home = Path(tmp)
    import shutil
    BIN = shutil.copyfile(BIN, home / "kodrik")
    BIN.chmod(0o700)
    origin = f'http://{HOST}:{web.server_port}'
    with ThreadingHTTPServer((HOST, 0), Preview) as reservation:
        port = reservation.server_port
    if '--hosted' in sys.argv:
        origin = f'http://{HOST}:{port}'
    token = secrets.token_hex(32)
    (home/'data/web').mkdir(parents=True)
    (home/'data/web/auth.json').write_text(json.dumps({'password_hash': None, 'generation': None, 'sessions': {hashlib.sha256(token.encode()).hexdigest(): int(time.time()) + 3600}}))
    (home/'data/config.toml').write_text(f'''[gateway]
[provider.primary]
type = "openai"
protocol = "chat_completions"
model = "test"
api_key = "synthetic"
api_base = "http://{HOST}:{model.server_port}/v1"
[companion]
learning_enabled = false
proactive_enabled = false
[web]
enabled = true
listen = "{HOST}:{port}"
base_url = "{origin}/"
''')
    profile = f'''(version 1)(allow default)(deny network-outbound network-inbound network-bind process-fork process-exec file-read* file-write*)
(allow process-exec (literal "{BIN}"))
(allow file-map-executable sysctl-read mach-lookup file-read-metadata)
(allow file-read* (literal "{BIN}") (subpath "/private/preboot") (subpath "/Library/Apple") (subpath "/usr") (subpath "/System") (subpath "/dev") (subpath "/private/etc"))
(allow file-write* (literal "/dev/null")) (allow file-read* (subpath "/private/var/db/dyld") (subpath "/private/var/db/timezone") (literal "/private") (literal "/private/tmp") (literal "/")) (allow file-read* file-write* (subpath "{tmp}"))
(allow network-bind network-inbound (local ip "localhost:{port}"))
(allow network-outbound (remote ip "localhost:{model.server_port}"))'''
    threading.Thread(target=model.serve_forever, daemon=True).start()
    proc = subprocess.Popen(['/usr/bin/sandbox-exec', '-p', profile, str(BIN), '--data-dir', 'data', 'gateway'], cwd=tmp, env={'NO_PROXY':'127.0.0.1','HOME':tmp, 'TMPDIR':tmp, 'PATH':'', 'RUST_LOG':'warn'}, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=(home/"err").open("w"))
    try:
        for _ in range(150):
            if proc.poll() is not None:
                raise RuntimeError((proc.returncode, (home/"err").read_text()[-1500:]))
            try:
                sid = api('sessions', {})['id']
                break
            except ConnectionRefusedError:
                time.sleep(.1)
        else:
            raise TimeoutError('gateway startup')
        session = CHAT + 'sessions/' + sid
        api('send', {'id': sid, 'text':'Synthetic greeting', 'request_id':str(uuid.uuid4())})
        for _ in range(80):
            time.sleep(.15)
            history = api('sessions/' + sid)
            if history.get('blocked_reason'): raise RuntimeError((history, (home/'err').read_text()[-1200:]))
            if not history['busy'] and 'Synthetic local response' in json.dumps(history):
                break
        else:
            raise RuntimeError(history)
        print(f'{origin}/?horizon=1&id={sid}', flush=True)
        if '--unified' in sys.argv or '--hosted' in sys.argv:
            threading.Thread(target=web.serve_forever, daemon=True).start()
            subprocess.run(['node', ROOT / 'unified-gateway.mjs', origin, str(port), *sys.argv[1:]],
                           input=token, text=True, check=True, timeout=45)
        elif '--check' not in sys.argv:
            web.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        proc.kill()
        proc.wait()
