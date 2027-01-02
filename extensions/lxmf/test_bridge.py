import unittest
import uuid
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

    def test_horizon_only(self):
        rid = str(uuid.uuid4())
        with patch.object(bridge, 'api') as api, patch.object(bridge.Path, 'read_text', return_value='{"token":"test"}'):
            self.assertIn('Horizon', bridge.chat(rid, '/new', b'o'))
            api.assert_not_called()
            path = 'api/remote/chat/lxmf/' + rid
            api.side_effect = [{'request_id': rid}, {'request_id': rid, 'answer': 'radio'}]
            with patch.object(bridge.time, 'sleep'):
                self.assertEqual(bridge.chat(rid, 'hi', b'o'), 'radio')
            self.assertEqual(api.call_args_list[0].args, (path, {'text': 'hi'}, 'test'))
            self.assertEqual(api.call_args.args, (path,))
            api.side_effect = None
            api.return_value = {'request_id': 'other', 'answer': 'private'}
            with self.assertRaises(ValueError):
                bridge.chat(rid, 'hi', b'o')

    def test_plain_radio_text(self):
        self.assertEqual(bridge.radio_text('# Заголовок\n- **Привет** [сайт](https://site.test) ![фото](pic.png)'), 'Заголовок Привет сайт https://site.test')
        self.assertEqual(bridge.radio_text('2 * 3 = 6'), '2 * 3 = 6')
        long_text = 'я'*500 + ' https://site.test/a_(b)?x=1&y=2'
        self.assertEqual(bridge.radio_text(long_text), long_text)
        self.assertEqual(bridge.radio_text('[сайт](https://site.test/a_(b))'), 'сайт https://site.test/a_(b)')
