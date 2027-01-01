"""macOS: python3 -I gpui-client/restart-gateway.py (synthetic gateway only)."""
import signal
import hashlib, json, secrets, shutil, subprocess, tempfile, threading, time, uuid
from contextlib import contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST = '127.0.0.1'
ROOT = Path(__file__).resolve().parent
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
        # Title generation also uses this endpoint. Count only the marked turn.
        messages = json.dumps(payload['messages'])
        if not stream and 'criteria' in messages and 'branch_restart' in messages:
            verdict = {'choices': [{'id': 'branch_restart', 'choice': 'destructive'}]}
            reply = {'role': 'assistant', 'content': json.dumps(verdict)}
            self.wfile.write(json.dumps({'choices': [{'index': 0, 'message': reply, 'finish_reason': 'stop'}]}).encode())
            return
        if 'Delegate restart' in messages and 'Horizon worker' not in messages and 'branch_restart' not in messages and any(
                t.get('function', {}).get('name') == 'create_thread' for t in payload.get('tools', [])):
            args = {'title':'Restart check', 'task':'Restart turn', 'message':'Checking now'}
            call = {'index':0, 'id':'branch_restart', 'type':'function',
                    'function':{'name':'create_thread', 'arguments':json.dumps(args)}}
            delta = {'role':'assistant', 'tool_calls':[call]}
            data = json.dumps({'choices':[{'index':0,'delta':delta,'finish_reason':'tool_calls'}]}).encode()
            self.wfile.write(b'data: ' + data + b'\n\ndata: [DONE]\n\n')
            return
        review = 'Internal Horizon completion' in messages and 'Recovered reply' in messages
        marked = any(m.get('role') == 'user' and m.get('content') == 'Restart turn'
                     for m in payload['messages']) or ('Horizon worker' in messages and 'Restart turn' in messages)
        if marked:
            attempts.append(bool(stream))
        interrupt = marked and len(attempts) == 1
        text = 'Recovered reply' if marked else 'Seed reply'
        if 'Weather check' in messages:
            text = 'Sunny'
        if review:
            text = 'Reviewed result'
        if interrupt:
            text = 'Interrupted fragment'
        if not stream:
            message = {'role': 'assistant', 'content': text if marked else 'Local fixture'}
            choice = {'index': 0, 'message': message, 'finish_reason': 'stop'}
            self.wfile.write(json.dumps({'choices': [choice]}).encode())
            return
        delta = {'index': 0, 'delta': {'content': text}, 'finish_reason': None}
        self.wfile.write(('data: ' + json.dumps({'choices': [delta]}) + '\n\n').encode())
        if interrupt:
            # Never finish this stream: only a fresh model call can recover it.
            self.connection.settimeout(30)
            self.connection.recv(1)
            return
        self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')

def upstream(method, path, body=b''):
    conn = HTTPConnection(HOST, port, timeout=5)
    conn.request(method, path, body, {'Cookie': 'kodrik_web_session=' + token,
                                     'Origin': origin, 'Content-Type': 'application/json'})
    return conn.getresponse()


def api(path, payload=None):
    with upstream('GET' if payload is None else 'POST', CHAT + path, json.dumps(payload).encode() if payload is not None else b'') as r:
        data = r.read()
        if r.status >= 300:
            raise RuntimeError((r.status, data[:500]))
        return json.loads(data)


def wait_for(path, ready):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        view = api(path)
        if view.get('blocked_reason'):
            raise RuntimeError(view)
        if ready(view):
            return view
        time.sleep(.1)
    raise TimeoutError(view)


@contextmanager
def gateway():
    with (home / 'err').open('a') as log:
        proc = subprocess.Popen(
            ['/usr/bin/sandbox-exec', '-p', profile, str(BIN), '--data-dir', 'data', 'gateway'],
            cwd=tmp, env={'NO_PROXY': HOST, 'HOME': tmp, 'TMPDIR': tmp, 'PATH': '', 'RUST_LOG': 'warn'},
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=log)
    try:
        for _ in range(150):
            if proc.poll() is not None:
                raise RuntimeError((home / 'err').read_text()[-1500:])
            try:
                api('sessions')
                break
            except ConnectionRefusedError:
                time.sleep(.1)
        else:
            raise TimeoutError('gateway startup')
        yield proc
    finally:
        proc.kill()
        proc.wait(timeout=5)


def check(condition, detail):
    if not condition:
        raise AssertionError(detail)


attempts = []
with tempfile.TemporaryDirectory(dir='/private/tmp') as tmp, ThreadingHTTPServer((HOST, 0), Model) as model:
    home = Path(tmp)
    with ThreadingHTTPServer((HOST, 0), BaseHTTPRequestHandler) as reservation:
        port = reservation.server_port
    origin = f'http://{HOST}:{port}'
    BIN = shutil.copyfile(BIN, home / "kodrik")
    BIN.chmod(0o700)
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
    with gateway() as first:
        sid = api('sessions', {})['id']
        session = 'sessions/' + sid
        api('send', {'id': sid, 'text': 'Seed turn', 'request_id': str(uuid.uuid4())})
        seed = wait_for(session, lambda h: not h['busy'] and 'Seed reply' in str(h['messages']))
        send = {'id': sid, 'text': 'Restart turn', 'request_id': str(uuid.uuid4())}
        receipt = api('send', send)
        request = session + '/requests/' + send['request_id']
        live = wait_for(session + '/run', lambda v: 'Interrupted fragment' in str(v['live']['current']))
        running = api(request)
        before = api(session)
        run_id = live['run_id']
        check(run_id and running['run_id'] == run_id and running['status'] == 'Running', running)
        check(before['busy'] and attempts == [True], (before, attempts))
        check(before['messages'][:2] == seed['messages'] and len(before['messages']) == 3, before)

    check(first.returncode == -signal.SIGKILL, first.returncode)
    with gateway():
        # Observe autonomous recovery before attempting any client replay.
        done = wait_for(request, lambda r: r['status'] == 'Done')
        final = wait_for(session, lambda h: not h['busy'])
        snapshot = api(session + '/run')
        check(done['run_id'] == snapshot['run_id'] == run_id and snapshot['phase'] == 'Completed', done)
        messages = final['messages']
        check(messages[:-1] == before['messages'] and snapshot['messages'] == messages, messages)
        expected = [('user', 'Seed turn'), ('assistant', 'Seed reply'),
                    ('user', send['text']), ('assistant', 'Recovered reply')]
        check([(m['role'], m['parts']) for m in messages] ==
              [(role, [{'type': 'text', 'text': text}]) for role, text in expected], messages)
        check(len(attempts) == 2, attempts)
        replay = api('send', send)
        check(replay['submission_id'] == receipt['submission_id'] and replay['run_id'] == run_id
              and replay['status'] == 'Done', replay)
        after = api(session)
        check(not after['busy'] and after['messages'] == messages and api(request) == done, after)
        check(len(attempts) == 2, attempts)
        print(f"PASS: SIGKILL during {live['phase']}, same run Completed, history intact, "
              f"one final reply, same-ID replay deduplicated; model attempts (stream): {attempts}")

        attempts.clear()
        api('horizon', {})
        task = {'request_id':str(uuid.uuid4()), 'text':'Delegate restart'}
        ack = api('horizon/messages', task)
        feed = 'horizon/feed'
        page = wait_for(feed, lambda p: any(r.get('approval_required') for r in p['active_runs']))
        run, = page['active_runs']
        approval, = run['approvals']
        check(abs(time.time()*1000 - approval['created_at']) < 60000, approval)
        check(approval['tool_name'] == 'create_thread' and approval['run_id'] == run['run_id'], approval)
        check(json.loads(approval['arguments_json'])['task'] == 'Restart turn', approval)
        path = CHAT + 'sessions/' + run['session_id'] + '/command-approvals/' + approval['id']
        for approve, status in [(True, 204), (False, 409)]:
            with upstream('POST', path, json.dumps({'approve': approve}).encode()) as response:
                check(response.status == status, (response.status, response.read()))
        check({'id': approval['id'], 'approve': True} in api(feed)['approval_decisions'], approval)
        page = wait_for(feed, lambda p: attempts == [True] and any(e['body'] == 'Checking now' for e in p['events']))
        branch, = [e['thread_id'] for e in page['events'] if e['kind']=='accepted']
        worker, = [r for r in page['active_runs'] if r['thread_id'] == branch]
        api('horizon/messages', {'request_id': str(uuid.uuid4()), 'text': 'Weather check'})
        page = wait_for(feed, lambda p: any(e['body'] == 'Sunny' and e['thread_id'] is None for e in p['events']))
        check(worker in page['active_runs'] and attempts == [True], page)

    with gateway():
        page = wait_for(feed, lambda p: any(e['body']=='Reviewed result' for e in p['events']))
        check(api('horizon/messages', task)['message_id']==ack['message_id'], page)
        restored, = page['approval_history']
        check(restored['approval']['id'] == approval['id'] and restored['approve'] is True, restored)
        check(restored['approval']['arguments_json'] == approval['arguments_json'], restored)
        check(not api(feed + '?thread=' + branch)['approval_history'], branch)
        events = api(feed)['events']
        check([e['thread_id'] for e in events if e['kind']=='accepted']==[branch], events)
        result, = [e for e in events if e['body']=='Reviewed result']
        check(result['reply']['id']==ack['message_id'], result)
        check([link['thread_id'] for link in result['links']] == [branch], result)
        check(len(attempts) == 2, attempts)
        print('PASS: worker restart, one branch and one reviewed reply to the original request')
