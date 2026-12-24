import unittest
import uuid
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

import bridge


class BridgeTests(unittest.TestCase):
    def test_only_signed_owner_text(self):
        owner = b'a' * 16
        msg = SimpleNamespace(source_hash=owner, signature_validated=True,
                              content='Привет'.encode(), hash=b'b'*32)
        self.assertEqual(bridge.accept(msg, owner)[1], 'Привет')
        self.assertIsNone(bridge.accept(msg, None))
        self.assertIsNone(bridge.accept(msg, b'c'*16))
        msg.signature_validated = False
        self.assertIsNone(bridge.accept(msg, owner))
        msg.signature_validated = True
        msg.content = b'\xff'
        self.assertIsNone(bridge.accept(msg, owner))

    def test_unknown_sender_key_is_requested_only_for_owner(self):
        owner = b'a' * 16
        msg = SimpleNamespace(source_hash=owner, signature_validated=False,
                              unverified_reason=bridge.LXMF.LXMessage.SOURCE_UNKNOWN)
        self.assertTrue(bridge.needs_identity(msg, owner))
        self.assertFalse(bridge.needs_identity(msg, b'c'*16))
        msg.unverified_reason = bridge.LXMF.LXMessage.SIGNATURE_INVALID
        self.assertFalse(bridge.needs_identity(msg, owner))

    def test_empty_provider_response_is_not_a_delivery_error(self):
        run = {'phase': {'Failed': {'reason': 'Response stream failed: Provider returned empty content'}}}
        self.assertIn('пустой ответ', bridge.failure_message(run))
        self.assertNotIn('пустой ответ', bridge.failure_message({'phase': {'Failed': {'reason':'timeout'}}}))

    def test_channel_context_preserves_question(self):
        q = 'Как я пишу?'
        prompt = bridge.channel_input(q, {'messages': [], 'previous_cursor': None})
        self.assertIn('LXMF', prompt)
        self.assertIn('Reticulum', prompt)
        self.assertIn('Markdown', prompt)
        self.assertIn('500', prompt)
        self.assertIn('URL', prompt)
        self.assertTrue(prompt.endswith(q))
        self.assertEqual(bridge.channel_input(q, {'messages': [{}]}), q)
        self.assertEqual(bridge.channel_input(q, {'messages': [], 'previous_cursor': 'older'}), q)

    def test_new_switches_sessions_without_sending_a_model_request(self):
        old, new = str(uuid.uuid4()), str(uuid.uuid4())
        with TemporaryDirectory() as tmp:
            state = Path(tmp) / 'session'
            state.write_text(old)
            with patch.object(bridge, 'api', return_value={'id': new}) as api:
                self.assertEqual(bridge.select_session(state, 'token', '/new'), new)
                self.assertEqual(api.call_args.args[1], {'kind': 'new'})
                self.assertEqual(bridge.select_session(state, 'token', 'Привет'), new)
                self.assertEqual(api.call_count, 1)
            with patch.object(bridge, 'api', side_effect=OSError):
                with self.assertRaises(OSError):
                    bridge.select_session(state, 'token', '/new')
                self.assertEqual(state.read_text(), new)

    def test_plain_radio_text(self):
        self.assertEqual(bridge.radio_text('# Заголовок\n- **Привет** [сайт](https://site.test) ![фото](pic.png)'), 'Заголовок Привет сайт https://site.test')
        self.assertEqual(bridge.radio_text('2 * 3 = 6'), '2 * 3 = 6')
        long_text = 'я'*500 + ' https://site.test/a_(b)?x=1&y=2'
        self.assertEqual(bridge.radio_text(long_text), long_text)
        self.assertEqual(bridge.radio_text('[сайт](https://site.test/a_(b))'), 'сайт https://site.test/a_(b)')

    def test_never_return_previous_answer(self):
        snap = {'session_id':'s', 'run':{'busy':False}, 'messages':[
            {'id':'s:0','role':'user','parts':[{'type':'text','text':'Hi'}]},
            {'id':'s:1','role':'assistant','parts':[{'type':'text','text':'old'}]}]}
        self.assertIsNone(bridge.reply(snap, 's', 's:1', 'Hi'))
        snap['messages'].extend([
            {'id':'s:2','role':'user','parts':[{'type':'text','text':'Hi'}]},
            {'id':'s:3','role':'assistant','parts':[{'type':'dynamic-tool','input':'private'}, {'type':'text','text':'новый'}]}])
        self.assertEqual(bridge.reply(snap, 's', 's:1', 'Hi'), 'новый')
        self.assertIsNone(bridge.reply(snap, 's', 's:1', 'Other'))
        self.assertIsNone(bridge.reply(snap, 'different', 's:1', 'Hi'))
        snap['run']['busy'] = True
        self.assertIsNone(bridge.reply(snap, 's', 's:1', 'Hi'))
