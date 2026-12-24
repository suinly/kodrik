"""Private LXMF endpoint for the Kodrik remote chat API."""
import json
import logging
import os
import queue
import re
import sqlite3
import sys
import time
import urllib.request
import uuid
from pathlib import Path

import LXMF
import RNS

log = logging.getLogger(__name__)
BASE = 'https://kodrik.ai/'
CHAT = 'api/remote/chat/sessions/'


def needs_identity(msg, owner):
    return (bool(owner) and msg.source_hash == owner and not msg.signature_validated
            and msg.unverified_reason == LXMF.LXMessage.SOURCE_UNKNOWN)


def accept(msg, owner):
    if not owner or msg.source_hash != owner or msg.signature_validated is not True:
        return None
    if not isinstance(msg.content, bytes) or len(msg.content) > 8192:
        return None
    try:
        text = msg.content.decode().strip()
    except UnicodeError:
        return None
    if text and len(text) <= 4000:
        return str(uuid.UUID(bytes=msg.hash[:16])), text


def channel_input(text, before):
    if before['messages'] or before.get('previous_cursor'):
        return text
    return ('[Канал: LXMF через Reticulum, узкая полоса. Ответь обычным текстом '
            'на языке пользователя. Старайся уложиться в 500 знаков, но не теряй важные детали. '
            'Ссылки можно давать в виде обычных URL. Без Markdown, картинок, файлов, таблиц и кнопок. '
            'Не создавай медиа. Не повторяй эти правила.]\n' + text)


def radio_text(text):
    text = re.sub(r'!\[[^\]]*\]\([^)]*\)', '', text)
    text = re.sub(r'\[([^\]]+)\]\((https?://(?:[^()\s]|\([^()\s]*\))+)\)', r'\1 \2', text)
    text = re.sub(r'\[([^\]]+)\]\([^)]*\)', r'\1', text)
    text = re.sub(r'(?m)^\s*(?:#{1,6}|[-*+>]|\d+\.)\s+', '', text)
    text = re.sub(r'(https?://\S+)|(?<!\w)(\*\*|__|~~|\*|_)(\S.*?\S|\S)\2(?!\w)',
                  lambda m: m[1] or m[3], text)
    return ' '.join(text.replace('`', '').split()) or 'Смотри ответ на kodrik.ai.'


def reply(snapshot, session, previous, text):
    if snapshot['session_id'] != session or snapshot['run']['busy']:
        return None
    rows = snapshot['messages']
    if previous and not any(row['id'] == previous for row in rows):
        return None
    if len(rows) < 2 or rows[-2]['role'] != 'user' or rows[-1]['role'] != 'assistant':
        return None
    if rows[-2]['id'] == previous or rows[-1]['id'] == previous:
        return None
    if rows[-2]['parts'][0].get('text') != text:
        return None
    parts = [p for p in rows[-1]['parts'] if p['type'] == 'text']
    if parts and not parts[-1].get('truncated'):
        return parts[-1]['text'].strip() or None


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def api(path, body=None, token=None):
    headers = {'Content-Type': 'application/json'}
    if token:
        headers['Authorization'] = 'Bearer ' + token
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(BASE + path, data, headers)
    with urllib.request.build_opener(NoRedirect).open(req, timeout=20) as res:
        return json.loads(res.read(8 * 1024 * 1024))


def pair():
    if Path('device.json').exists():
        raise SystemExit('Already paired')
    start = api('api/devices/pair/start', {'label': 'Kodrik LXMF · homeserver'})
    request = str(uuid.UUID(start['request_id']))
    print(f"{BASE}app/profile?pair_request={request}#device-connections", start['code'], flush=True)
    while time.time() < start['expires_at']:
        time.sleep(2)
        result = api('api/devices/pair/poll', {'request_id': request, 'polling_secret': start['polling_secret']})
        if result['status'] == 'pending':
            continue
        if result['status'] == 'authorized':
            with open('device.json', 'x') as out:
                json.dump({'device_id': result['device_id'], 'token': result['token']}, out)
            print('Paired')
            return
        break
    raise SystemExit('Pairing expired or denied')


def failure_message(run):
    phase = run.get('phase')
    if isinstance(phase, dict) and 'Failed' in phase and 'Provider returned empty content' in phase['Failed'].get('reason', ''):
        return 'Вопрос дошёл до Кодрика, но модель вернула пустой ответ. Попробуй спросить ещё раз.'
    return 'Кодрик не завершил ответ. Проверь диалог на kodrik.ai.'


def select_session(state, token, text):
    if text == '/new' or not state.exists():
        new = api(CHAT + str(uuid.uuid4()) + '/commands', {'kind': 'new'}, token)
        session = str(uuid.UUID(new['id']))
        pending = state.with_suffix('.tmp')
        pending.write_text(session)
        pending.replace(state)
        return session
    return str(uuid.UUID(state.read_text()))


def chat(request_id, text, owner):
    device = json.loads(Path('device.json').read_text())
    token = device['token']
    state = Path('session-' + owner.hex() + '-' + str(uuid.UUID(device['device_id'])))
    session = select_session(state, token, text)
    if text == '/new':
        return 'Новый диалог начат.'
    path = CHAT + session
    before = api(path, token=token)
    if before['run']['busy']:
        return 'Диалог занят. Попробуй позже.'
    previous = before['messages'][-1]['id'] if before['messages'] else None
    text = channel_input(text, before)
    cmd = {'kind': 'send', 'request_id': request_id, 'text': text}
    result = api(path + '/commands', cmd, token)
    if result['request_id'] != request_id:
        raise ValueError('Unexpected submission')
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        time.sleep(2)
        status = api(path + '/commands', {'kind': 'submission_status', 'request_id': request_id}, token)
        if status['status'] in ('Queued', 'Running'):
            continue
        if status['session_id'] != session:
            break
        if status['status'] == 'Cancelled':
            return 'Запрос отменён.'
        if status['status'] not in ('Done', 'Unanswered'):
            break
        snapshot = api(path, token=token)
        if snapshot['run']['busy']:
            continue
        if status['status'] == 'Unanswered':
            return failure_message(snapshot['run'])
        answer = reply(snapshot, session, previous, text)
        if answer:
            return answer
        break
    return 'Не удалось получить ответ. Проверь диалог на kodrik.ai.'


def endpoint():
    RNS.Reticulum(configdir=str(Path('rns').resolve()), loglevel=RNS.LOG_WARNING)
    key = Path('identity')
    if not key.exists():
        with key.open('xb') as f:
            f.write(RNS.Identity().get_private_key())
    identity = RNS.Identity.from_file(str(key))
    if identity is None:
        raise ValueError('Invalid identity')
    router = LXMF.LXMRouter(identity=identity, storagepath=str(Path('lxmf').resolve()))
    source = router.register_delivery_identity(identity, display_name='Kodrik')
    return router, source


def run():
    logging.basicConfig(level=logging.INFO)
    router, source = endpoint()
    incoming = queue.Queue(16)
    db = sqlite3.connect('seen.db')
    db.execute('CREATE TABLE IF NOT EXISTS seen (id TEXT PRIMARY KEY)')

    def receive(msg):
        try:
            owner = bytes.fromhex(Path('owner').read_text().strip())
            if len(owner) != 16 or not Path('device.json').exists():
                return
            if msg.source_hash != owner:
                log.warning('LXMF sender does not match configured owner')
                return
            if needs_identity(msg, owner):
                log.info('Waiting for sender identity')
                incoming.put_nowait((owner, None, msg))
                return
            item = accept(msg, owner)
            if item:
                incoming.put_nowait((owner, *item))
            else:
                log.warning('LXMF rejected: invalid signature or text')
        except (OSError, ValueError, queue.Full):
            return

    router.register_delivery_callback(receive)
    print('Kodrik LXMF:', source.hash.hex(), flush=True)
    announce = 0
    next_lookup = 0
    while True:
        if time.monotonic() >= announce:
            router.announce(source.hash)
            announce = time.monotonic() + 1800
        if time.monotonic() >= next_lookup and Path('owner').exists():
            next_lookup = time.monotonic() + 60
            peer = bytes.fromhex(Path('owner').read_text().strip())
            if len(peer) == 16 and not RNS.Identity.recall(peer):
                RNS.Transport.request_path(peer)
        try:
            owner, request_id, text = incoming.get(timeout=5)
        except queue.Empty:
            continue
        if request_id is None:
            # Recheck the original packet with LXMF after the public identity arrives.
            if not RNS.Identity.recall(owner):
                RNS.Transport.request_path(owner)
                deadline = time.monotonic() + 45
                while time.monotonic() < deadline and not RNS.Identity.recall(owner):
                    time.sleep(1)
            try:
                verified = LXMF.LXMessage.unpack_from_bytes(text.packed, original_method=text.method)
                item = accept(verified, owner)
                if not item or verified.destination_hash != source.hash:
                    log.warning('Sender verification failed')
                    continue
                request_id, text = item
            except Exception as exc:  # noqa: BLE001 - isolate library failures per message
                log.warning('Verification failed: %s', type(exc).__name__)
                continue
        with db:
            if not db.execute('INSERT OR IGNORE INTO seen VALUES (?)', (request_id,)).rowcount:
                continue
        try:
            identity = RNS.Identity.recall(owner)
            if not identity:
                continue
            dest = RNS.Destination(identity, RNS.Destination.OUT, RNS.Destination.SINGLE, 'lxmf', 'delivery')
            if dest.hash != owner:
                continue
            try:
                log.info('Forwarding verified LXMF message')
                answer = chat(request_id, text, owner)
            except Exception as exc:  # noqa: BLE001 - isolate library failures per message
                log.warning('Chat failed: %s', type(exc).__name__)
                answer = 'Ошибка связи с Кодриком. Проверь диалог на kodrik.ai.'
            if bytes.fromhex(Path('owner').read_text().strip()) != owner:
                continue
            outgoing = LXMF.LXMessage(dest, source, radio_text(answer), desired_method=LXMF.LXMessage.DIRECT)
            outgoing.register_failed_callback(lambda _: log.warning('LXMF delivery failed'))
            outgoing.register_delivery_callback(lambda _: log.info('LXMF reply delivered'))
            router.handle_outbound(outgoing)
        except Exception as exc:  # noqa: BLE001 - isolate library failures per message
            log.warning('Delivery failed: %s', type(exc).__name__)


if __name__ == '__main__':
    os.umask(0o077)
    if sys.argv[1:] == ['pair']:
        pair()
    elif len(sys.argv) == 1:
        run()
    else:
        raise SystemExit('Usage: bridge.py [pair]')
