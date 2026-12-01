# ABOUTME: Checks the OTA push helper on the host: the image head check on real image bytes, where the token comes from,
# ABOUTME: that it is never an argument or printed, and the wait-for-board loop with an injected fetch; never contacts a board.
import contextlib
import io
import os
import tempfile
import unittest
import unittest.mock
from pathlib import Path

import ota_push

# The first 288 bytes of the home board's input-gain image (espflash save-image of ELF 008bc545…).
HEAD_HEX = ('e906022fbc520840ee00000000000000008f0100000000012000403ff4e305003254cdab000000000000000000000000'
            '3232636665333500000000000000000000000000000000000000000000000000'
            '6c69626573706964660000000000000000000000000000000000000000000000'
            '30383a30353a323300000000000000004f6374203131203230323600000000007635'
            '2e352e350000000000000000000000000000000000000000000000000000'
            '008bc545b14430a4c230f39495885ec11b7579ed1b1a24975a42652f533e92dc'
            '000063001000000000000000000000000000000000000000000000000000000000000000000000000000000000000000')
HEAD = bytes.fromhex(HEAD_HEX).ljust(ota_push.HEAD_BYTES, b'\0')


class HeadTests(unittest.TestCase):
    def test_a_real_image_head_describes_itself(self):
        d = ota_push.describe(HEAD)
        self.assertEqual((d['version'], d['project'], d['idf_version']), ('22cfe35', 'libespidf', 'v5.5.5'))
        self.assertEqual(d['elf_sha256'], '008bc545b14430a4c230f39495885ec11b7579ed1b1a24975a42652f533e92dc')

    def test_elf_short_and_foreign_images_are_refused_with_a_reason(self):
        with self.assertRaises(ota_push.Failure) as caught:
            ota_push.describe(b'\x7fELF' + bytes(ota_push.HEAD_BYTES))
        self.assertIn('espflash save-image', str(caught.exception))
        with self.assertRaises(ota_push.Failure):
            ota_push.describe(HEAD[:100])
        other = bytearray(HEAD); other[12] = 0x09
        with self.assertRaises(ota_push.Failure) as caught:
            ota_push.describe(bytes(other))
        self.assertIn('another chip', str(caught.exception))


class TokenTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.warnings = []

    def write(self, content, mode=0o600):
        path = self.directory / 'token'
        path.write_bytes(content)
        path.chmod(mode)
        return str(path)

    def test_precedence_is_file_then_environment_then_cfg(self):
        cfg = 'hostname = "x"\nota_token = "from-cfg"\n'
        self.assertEqual(ota_push.token_from('from-file', {'OTA_TOKEN': 'env'}, cfg), 'from-file')
        self.assertEqual(ota_push.token_from(None, {'OTA_TOKEN': 'env'}, cfg), 'env')
        self.assertEqual(ota_push.token_from(None, {}, cfg), 'from-cfg')
        self.assertEqual(ota_push.token_from(None, {}, 'ota_token = ""\n'), '')
        self.assertEqual(ota_push.token_from(None, {}, None), '')

    def test_the_token_file_holds_the_token_on_its_first_line(self):
        token = '00112233445566778899aabbccddeeff'
        for content in (token, token + '\n', token + '\r\n', token + '\nnotes below\n'):
            self.assertEqual(ota_push.token_file(self.write(content.encode()), self.warnings.append), token)
        # A build-file token may hold spaces: the line is taken exactly as written.
        self.assertEqual(ota_push.token_file(self.write(b' correct horse \n'), self.warnings.append), ' correct horse ')
        self.assertEqual(self.warnings, [])

    def test_a_token_with_a_line_break_or_other_control_character_is_refused_without_printing_it(self):
        # http.client names a header value it refuses, so such a token must never reach it.
        for source in (('secret\rtoken', {}, None), (None, {'OTA_TOKEN': 'secret-token\n'}, None),
                       (None, {}, 'ota_token = "secret\x01token"\n')):
            with self.assertRaises(ota_push.Failure) as caught:
                ota_push.token_from(*source)
            self.assertNotIn('secret', str(caught.exception))
        self.assertEqual(ota_push.token_from('tab\tinside', {}, None), 'tab\tinside')
        with self.assertRaises(ota_push.Failure):
            ota_push.token_from(ota_push.token_file(self.write(b'secret\r\r\n'), self.warnings.append), {}, None)

    def test_a_token_file_other_users_can_read_draws_a_warning_without_the_token(self):
        ota_push.token_file(self.write(b'very-secret-token\n', 0o644), self.warnings.append)
        self.assertEqual(len(self.warnings), 1)
        self.assertIn('chmod 600', self.warnings[0])
        self.assertNotIn('very-secret-token', self.warnings[0])

    def test_an_empty_missing_or_undecodable_token_file_fails_without_its_content(self):
        for content in (b'', b'\n', b'\nsecret-on-line-two\n', b'\xff\xfesecret'):
            with self.assertRaises(ota_push.Failure) as caught:
                ota_push.token_file(self.write(content), self.warnings.append)
            self.assertNotIn('secret', str(caught.exception))
        with self.assertRaises(ota_push.Failure):
            ota_push.token_file(str(self.directory / 'absent'), self.warnings.append)


class MainTests(unittest.TestCase):
    TOKEN = 'a-token-that-must-not-be-printed'

    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.image = self.directory / 'image.bin'
        self.image.write_bytes(HEAD)
        self.token = self.directory / 'token'
        self.token.write_text(self.TOKEN + '\n')
        self.token.chmod(0o600)

    def run_main(self, *argv, environment=None):
        out, err = io.StringIO(), io.StringIO()
        with unittest.mock.patch.dict(os.environ, {}, clear=False), \
                contextlib.redirect_stderr(err), contextlib.redirect_stdout(out):
            os.environ.pop('OTA_TOKEN', None)
            os.environ.update(environment or {})
            try:
                code = ota_push.main(['127.0.0.1:1', str(self.image), '--cfg', '/nonexistent', '--timeout', '1', '--wait', '0', *argv])
            except SystemExit as exit:
                code = exit.code
        return code, out.getvalue(), err.getvalue()

    def test_an_unreachable_board_is_one_line_not_a_traceback(self):
        code, out, err = self.run_main('--token-file', str(self.token))
        self.assertEqual(code, 1)
        self.assertIn('unreachable', err)
        self.assertNotIn(self.TOKEN, out + err)

    def test_a_token_from_the_environment_with_a_newline_fails_plainly_and_is_not_printed(self):
        code, out, err = self.run_main(environment={'OTA_TOKEN': self.TOKEN + '\n'})
        self.assertEqual((code, out), (2, ''))
        self.assertTrue(err.startswith('FAIL  '))
        self.assertNotIn(self.TOKEN, err)

    def test_the_token_is_not_an_argument(self):
        code, out, err = self.run_main('--token', self.TOKEN)
        self.assertEqual(code, 2)
        self.assertNotIn(self.TOKEN, out)

    def test_no_token_anywhere_fails_before_the_board_is_contacted(self):
        code, out, err = self.run_main()
        self.assertEqual((code, out), (2, ''))
        self.assertIn('--token-file', err)

    def test_a_bad_token_file_fails_plainly(self):
        code, out, err = self.run_main('--token-file', str(self.directory / 'absent'))
        self.assertEqual((code, out), (2, ''))
        self.assertEqual(err, 'FAIL  token file not read: No such file or directory\n')


class PrecheckTests(unittest.TestCase):
    # GET /api/ota from the office board 2026-10-23 20:30 UTC, 55 s into a boot: the state the firmware answers 409 to.
    PENDING = '{"running":"ota_1","boot":"ota_1","running_state":"pending_verify","validated":false,"enabled":true,"update_slot":"ota_0","update_slot_bytes":2031616}'
    VALID = '{"running":"ota_1","boot":"ota_1","running_state":"valid","validated":true,"enabled":true,"update_slot":"ota_0","update_slot_bytes":2031616}'

    def test_a_pending_running_slot_is_refused_before_any_byte_is_sent(self):
        # The board answers 409 before reading the body, and a client still sending 1.6 MB sees a reset instead of
        # the answer (office board 2026-10-23 20:30 UTC), so the pusher asks first.
        self.assertEqual(ota_push.refusal_before_upload(self.PENDING),
                         'running image not yet validated (pending_verify); retry after the health mark')
        self.assertIsNone(ota_push.refusal_before_upload(self.VALID))
        self.assertIsNone(ota_push.refusal_before_upload('not json'))
        self.assertIsNone(ota_push.refusal_before_upload(None))

    def test_a_board_with_updates_off_or_not_chosen_is_refused_before_any_byte_is_sent(self):
        # The firmware answers 403 before it reads the body; asking first avoids sending the image for nothing.
        off = self.VALID.replace('"enabled":true', '"enabled":false,"setting":"off"')
        undecided = self.VALID.replace('"enabled":true', '"enabled":false,"setting":"undecided"')
        on = self.VALID.replace('"enabled":true', '"enabled":true,"setting":"on"')
        self.assertIn('updates are off', ota_push.refusal_before_upload(off))
        self.assertIn('scripts/improv-serial updates on', ota_push.refusal_before_upload(off))
        self.assertIn('not chosen', ota_push.refusal_before_upload(undecided))
        self.assertIsNone(ota_push.refusal_before_upload(on))
        # Earlier firmware reports no setting: the upload decides.
        self.assertIsNone(ota_push.refusal_before_upload(self.VALID))


class AnswerTests(unittest.TestCase):
    # The board's 409 while its running image is still pending verification (firmware/src/web.rs, Refusal::Pending).
    PENDING = '{"error":"running image not yet validated; retry after the health mark"}'

    def test_a_refusal_prints_its_reason_plainly(self):
        self.assertEqual(ota_push.answer_line(409, self.PENDING), 'FAIL  board refused (409): running image not yet validated; retry after the health mark')

    def test_acceptance_and_bodies_without_a_reason_print_as_is(self):
        self.assertEqual(ota_push.answer_line(202, '{"accepted":true}\n'), 'board answered 202: {"accepted":true}')
        self.assertEqual(ota_push.answer_line(500, '<html>oops</html>'), 'board answered 500: <html>oops</html>')
        self.assertEqual(ota_push.answer_line(404, ''), 'board answered 404: ')


class WaitTests(unittest.TestCase):
    def test_wait_returns_when_the_board_reports_the_pushed_sha_from_a_new_boot(self):
        clock = [0.0]
        # Pushing the image the board already runs: the same sha from the old boot token is not success.
        answers = iter([Exception('down'), (None, None), ('new', 'boot-old'), ('new', 'boot-new')])
        def fetch():
            value = next(answers)
            if isinstance(value, Exception): raise value
            return value
        seen, seconds = ota_push.wait_for_board('h', 'new', 60, 'boot-old', now=lambda: clock[0], sleep=lambda s: clock.__setitem__(0, clock[0] + s), fetch=fetch)
        self.assertEqual((seen, seconds), (('new', 'boot-new'), 6.0))

    def test_wait_gives_up_at_the_deadline_with_the_last_identity_seen(self):
        clock = [0.0]
        seen, seconds = ota_push.wait_for_board('h', 'new', 10, 'boot-old', now=lambda: clock[0], sleep=lambda s: clock.__setitem__(0, clock[0] + s), fetch=lambda: ('old', 'boot-old'))
        self.assertEqual(seen, ('old', 'boot-old'))
        self.assertGreaterEqual(seconds, 10)


if __name__ == '__main__':
    unittest.main()
