# ABOUTME: Checks the host Improv Serial tool against the byte fixtures the firmware's codec is pinned to, and
# ABOUTME: runs whole conversations over a real pseudo-terminal with boot noise, the update choice included. Never opens a board's port.
import contextlib
import io
import json
import os
import pty
import select
import stat
import tempfile
import threading
import time
import tty
import unittest
from pathlib import Path
from unittest import mock

import improv_serial

FIXTURES = json.loads((Path(__file__).resolve().parent.parent / 'core/tests/fixtures/improv/frames.json').read_text())
COMMANDS = {fixture['name']: fixture for fixture in FIXTURES['commands']}
RESPONSES = {fixture['name']: fixture for fixture in FIXTURES['responses']}
RPC_IDS = {'wifi_settings': 1, 'current_state': 2, 'device_info': 3, 'scan': 4, 'update_setting': 0xE0, 'set_updates': 0xE1}
TOKEN = RESPONSES['set_updates_result_on_with_made_up_token']['strings'][1]
SSID = COMMANDS['wifi_settings']['ssid']
PASSWORD = COMMANDS['wifi_settings']['password']
BOOT_NOISE = (b'ets Jul 29 2019 12:21:46\r\n\r\nrst:0xc (SW_CPU_RESET),boot:0x1f (SPI_FAST_FLASH_BOOT)\r\n'
              b'\xff\x00garbage IMPROV in the middle of a line\n'
              b'I (312) esp_shazam_firmware::provisioning: setup: trying new Wi-Fi settings\n'
              b'W (900) wifi: an unfinished line')


def command(name):
    return bytes.fromhex(COMMANDS[name]['hex'])


def response(name):
    return bytes.fromhex(RESPONSES[name]['hex'])


def on_the_wire(*names):
    """Replies as the board writes them: a newline, the frame, a newline."""
    return b''.join(b'\n' + response(name) + b'\n' for name in names)


class FixtureTests(unittest.TestCase):
    def test_every_command_fixture_is_what_the_tool_sends(self):
        self.assertEqual(len(COMMANDS), 9)
        for name, fixture in COMMANDS.items():
            if fixture['command'] == 'wifi_settings':
                sent = improv_serial.wifi_settings(fixture['ssid'], fixture['password'])
            elif fixture['command'] == 'set_updates':
                sent = improv_serial.set_updates(fixture['on'])
            else:
                sent = improv_serial.rpc(RPC_IDS[fixture['command']])
            self.assertEqual(sent.hex(), fixture['hex'], name)

    def test_every_response_fixture_decodes_to_its_meaning(self):
        self.assertEqual(len(RESPONSES), 20)
        for name, fixture in RESPONSES.items():
            packet_type, data = improv_serial.decode(response(name))
            if fixture['type'] == 'current_state':
                self.assertEqual((packet_type, list(data)), (improv_serial.TYPE_CURRENT_STATE, [fixture['value']]), name)
            elif fixture['type'] == 'error_state':
                self.assertEqual((packet_type, list(data)), (improv_serial.TYPE_ERROR_STATE, [fixture['value']]), name)
            else:
                self.assertEqual(packet_type, improv_serial.TYPE_RPC_RESULT, name)
                self.assertEqual(data[0], RPC_IDS[fixture['command']], name)
                self.assertEqual(data[1], len(data) - 2, name)
                self.assertEqual(improv_serial.strings(data[2:]), fixture['strings'], name)

    def test_a_damaged_or_foreign_frame_decodes_to_nothing(self):
        good = response('state_ready')
        for damaged in (good[:-1] + bytes([good[-1] ^ 1]), good[:6] + b'\x02' + good[7:], good[:-1], good + b'\0', b''):
            self.assertIsNone(improv_serial.decode(damaged))

    def test_a_string_that_runs_past_its_packet_is_refused(self):
        with self.assertRaises(improv_serial.Failure):
            improv_serial.strings(bytes([5]) + b'abc')


class ReaderTests(unittest.TestCase):
    STREAM = (BOOT_NOISE + on_the_wire('state_provisioning') + b'I (1) log line\r\n'
              + on_the_wire('scan_result_ten_byte_list', 'scan_result_end_of_list')
              + b'E (2) partial' + on_the_wire('wifi_settings_result_with_address'))
    EXPECTED = ['state_provisioning', 'scan_result_ten_byte_list', 'scan_result_end_of_list',
                'wifi_settings_result_with_address']

    def test_packets_are_found_between_log_lines_at_every_chunk_size(self):
        expected = [improv_serial.decode(response(name)) for name in self.EXPECTED]
        for size in (1, 2, 5, 64, len(self.STREAM)):
            reader, found = improv_serial.Reader(), []
            for at in range(0, len(self.STREAM), size):
                found.extend(reader.feed(self.STREAM[at:at + size]))
            self.assertEqual(found, expected, f'chunks of {size}')

    def test_a_frame_with_a_bad_checksum_is_dropped_and_the_next_is_read(self):
        bad = bytearray(response('state_ready'))
        bad[-1] ^= 0xFF
        reader = improv_serial.Reader()
        found = reader.feed(b'\n' + bytes(bad) + b'\n' + on_the_wire('state_provisioned'))
        self.assertEqual(found, [improv_serial.decode(response('state_provisioned'))])

    def test_a_frame_in_the_middle_of_a_line_is_not_a_packet(self):
        # The reference client reads the same way; the firmware starts every frame on a new line.
        reader = improv_serial.Reader()
        self.assertEqual(reader.feed(b'log text ' + response('state_ready') + b'\n'), [])


class CredentialTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(__import__('tempfile').TemporaryDirectory()))
        self.warnings = []

    def write(self, content, mode=0o600):
        path = self.directory / 'wifi'
        path.write_bytes(content)
        path.chmod(mode)
        return str(path)

    def read(self, path=None, environment=None):
        return improv_serial.credentials(path, environment or {}, self.warnings.append)

    def test_the_file_gives_the_name_and_the_password_exactly_as_written(self):
        self.assertEqual(self.read(self.write(b'Caf\xc3\xa9 Net \n  pass word=1 \n')), ('Café Net ', '  pass word=1 '))
        self.assertEqual(self.read(self.write(b'net\r\npass\r\n')), ('net', 'pass'))
        self.assertEqual(self.read(self.write(b'open-network')), ('open-network', ''))
        self.assertEqual(self.read(self.write(b'open-network\n')), ('open-network', ''))
        self.assertEqual(self.warnings, [])

    def test_a_file_other_users_can_read_draws_a_warning_without_its_content(self):
        self.read(self.write(b'net\nhunter2-very-secret\n', 0o644))
        self.assertEqual(len(self.warnings), 1)
        self.assertIn('chmod 600', self.warnings[0])
        self.assertNotIn('hunter2', self.warnings[0])

    def test_the_environment_is_used_when_no_file_is_given(self):
        environment = {'IMPROV_SSID': 'net', 'IMPROV_PASSWORD': 'pass'}
        self.assertEqual(self.read(None, environment), ('net', 'pass'))
        self.assertEqual(self.read(None, {'IMPROV_SSID': 'open'}), ('open', ''))
        self.assertEqual(self.read(self.write(b'file-net\nfile-pass'), environment), ('file-net', 'file-pass'))

    def test_missing_or_undecodable_credentials_fail_without_printing_them(self):
        with self.assertRaises(improv_serial.Failure) as caught:
            self.read(None, {'IMPROV_PASSWORD': 'orphan-password'})
        self.assertNotIn('orphan-password', str(caught.exception))
        with self.assertRaises(improv_serial.Failure) as caught:
            self.read(self.write(b'net\n\xff\xfesecret'))
        self.assertNotIn('secret', str(caught.exception))

    def test_the_limits_count_bytes_and_errors_name_the_rule_only(self):
        improv_serial.wifi_settings('s' * 32, 'p' * 64)
        improv_serial.wifi_settings('\U0001F3B5' * 8, '\U0001F3B5' * 16)
        cases = [('', 'hunter2x', 'empty'), ('s' * 33, 'hunter2x', '32 bytes'), ('\U0001F3B5' * 9, 'hunter2x', '32 bytes'),
                 ('net', 'hunter2x' * 9, '64 bytes'), ('ne\0twork', 'hunter2x', 'NUL'), ('net', 'hunter2x\0', 'NUL')]
        for ssid, password, rule in cases:
            with self.assertRaises(improv_serial.Failure) as caught:
                improv_serial.wifi_settings(ssid, password)
            self.assertIn(rule, str(caught.exception))
            self.assertNotIn('hunter2', str(caught.exception))
            if ssid:
                self.assertNotIn(ssid, str(caught.exception))


class FakeBoard(threading.Thread):
    """The board's side of a pseudo-terminal. It plays a script of (bytes it must receive, bytes it then writes).
    An expected `None` means "ignore one request", as a board that is still booting does."""

    def __init__(self, master, script):
        super().__init__(daemon=True)
        self.master = master
        self.script = list(script)
        self.received = bytearray()
        self.unexpected = []
        self.stop = threading.Event()

    def run(self):
        buffer = bytearray()
        while not self.stop.is_set():
            readable, _, _ = select.select([self.master], [], [], 0.02)
            if not readable:
                continue
            try:
                chunk = os.read(self.master, 1024)
            except OSError:
                # Nobody has the other side open.
                time.sleep(0.01)
                continue
            self.received.extend(chunk)
            buffer.extend(chunk)
            while b'\n' in buffer and len(buffer) >= 12:
                end = 9 + buffer[8] + 1
                if len(buffer) < end + 1:
                    break
                request, buffer = bytes(buffer[:end]), buffer[end + 1:]
                if not self.script:
                    self.unexpected.append(request)
                    continue
                expected, reply = self.script[0]
                if expected is not None and request != expected:
                    self.unexpected.append(request)
                    continue
                self.script.pop(0)
                os.write(self.master, reply)


class PseudoTerminalTests(unittest.TestCase):
    def setUp(self):
        self.master, slave = pty.openpty()
        tty.setraw(slave)
        self.port = os.ttyname(slave)
        self.addCleanup(os.close, self.master)
        self.addCleanup(os.close, slave)
        self.enterContext(mock.patch.object(improv_serial, 'ASK_AGAIN_S', 0.1))

    def board(self, script):
        board = FakeBoard(self.master, script)
        board.start()
        self.addCleanup(board.join, 2)
        self.addCleanup(board.stop.set)
        return board

    def run_tool(self, *argv, environment=None):
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict(os.environ, environment or {}, clear=False), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = improv_serial.main([*argv, '--port', self.port, '--boot-wait', '3', '--wait', '3'])
        return code, out.getvalue(), err.getvalue()

    def test_state_waits_through_the_boot_that_opening_the_port_causes(self):
        ask = command('request_current_state')
        board = self.board([(None, b''), (None, BOOT_NOISE), (ask, on_the_wire('state_ready'))])
        code, out, err = self.run_tool('state')
        self.assertEqual((code, out, err), (0, 'state=ready\n', ''))
        self.assertEqual(board.unexpected, [])

    def test_state_of_a_provisioned_board_includes_its_address(self):
        reply = on_the_wire('state_provisioned', 'current_state_result_with_address')
        self.board([(command('request_current_state'), reply)])
        self.assertEqual(self.run_tool('state'), (0, 'state=provisioned url=http://192.168.23.154\n', ''))

    def test_state_of_a_provisioned_board_that_is_offline_has_no_address(self):
        reply = on_the_wire('state_provisioned', 'current_state_result_offline')
        self.board([(command('request_current_state'), reply)])
        self.assertEqual(self.run_tool('state'), (0, 'state=provisioned\n', ''))

    def test_info_prints_the_four_strings(self):
        self.board([(command('request_current_state'), on_the_wire('state_ready')),
                    (command('request_device_info'), b'I (5) log\n' + on_the_wire('device_info_result'))])
        code, out, err = self.run_tool('info')
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(out, 'firmware=esp-shazam version=0.1.0 chip=ESP32 name=esp-shazam-a1b2c3d4e5f6\n')

    def test_scan_lists_the_networks_strongest_first(self):
        found = on_the_wire('scan_result_network') + b'I (9) wifi: scan\r\n' + on_the_wire(
            'scan_result_ten_byte_list', 'scan_result_end_of_list')
        board = self.board([(command('request_current_state'), on_the_wire('state_ready')),
                            (command('request_scan'), found)])
        code, out, err = self.run_tool('scan')
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(out, '  -9 dBm  open     net\n -61 dBm  secured  Café Wi-Fi\n')
        self.assertEqual(board.unexpected, [])

    def test_a_scan_result_without_a_numeric_signal_fails_plainly(self):
        body = bytes([3]) + b'net' + bytes([4]) + b'loud' + bytes([2]) + b'NO'
        bad = improv_serial.frame(improv_serial.TYPE_RPC_RESULT, bytes([4, len(body)]) + body)
        self.board([(command('request_current_state'), on_the_wire('state_ready')),
                    (command('request_scan'), b'\n' + bad + b'\n')])
        code, out, err = self.run_tool('scan')
        self.assertEqual((code, out), (1, ''))
        self.assertEqual(err, 'FAIL  a scan result has a signal strength that is not a number\n')

    def test_provision_follows_a_running_board_through_its_restart(self):
        verdict = (on_the_wire('error_none', 'state_provisioning') + BOOT_NOISE
                   + on_the_wire('state_provisioned', 'wifi_settings_result_with_address'))
        board = self.board([(command('request_current_state'), on_the_wire('state_provisioned', 'current_state_result_offline')),
                            (command('wifi_settings'), verdict)])
        code, out, err = self.run_tool('provision', environment={'IMPROV_SSID': SSID, 'IMPROV_PASSWORD': PASSWORD})
        self.assertEqual((code, out, err), (0, 'provisioned url=http://192.168.23.154\n', ''))
        # The settings went out once, exactly as the fixture the firmware decodes.
        self.assertEqual(bytes(board.received).count(command('wifi_settings')), 1)
        self.assertEqual(board.unexpected, [])

    def test_provision_reads_a_file_and_reports_a_refusal_without_the_credentials(self):
        path = Path(self.enterContext(__import__('tempfile').TemporaryDirectory())) / 'wifi'
        path.write_text(f'{SSID}\n{PASSWORD}\n')
        path.chmod(0o600)
        verdict = on_the_wire('state_provisioning') + b'W (7) wifi: station disconnected\n' + on_the_wire(
            'error_unable_to_connect', 'state_ready')
        self.board([(command('request_current_state'), on_the_wire('state_ready')),
                    (command('wifi_settings'), verdict)])
        code, out, err = self.run_tool('provision', '--credentials-file', str(path))
        self.assertEqual((code, out), (1, ''))
        self.assertEqual(err, 'FAIL  the board reports: unable to connect\n')
        for secret in (SSID, PASSWORD):
            self.assertNotIn(secret, out + err)

    def test_a_port_that_never_answers_fails_with_advice(self):
        self.board([])
        with mock.patch.object(improv_serial, 'ASK_AGAIN_S', 0.05):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = improv_serial.main(['state', '--port', self.port, '--boot-wait', '0.3'])
        self.assertEqual((code, out.getvalue()), (1, ''))
        self.assertIn('no Improv Serial answer', err.getvalue())

    def ready(self):
        return (command('request_current_state'), on_the_wire('state_ready'))

    def test_updates_show_prints_the_setting_and_nothing_else(self):
        for name, word in (('update_setting_undecided', 'undecided'), ('update_setting_off', 'off'), ('update_setting_on', 'on')):
            board = self.board([self.ready(), (command('request_update_setting'), b'I (3) log\n' + on_the_wire('error_none', name))])
            self.assertEqual(self.run_tool('updates', 'show'), (0, f'updates={word}\n', ''))
            self.assertEqual(board.unexpected, [])
            board.stop.set()
            board.join(2)

    def test_updates_off_confirms(self):
        board = self.board([self.ready(), (command('set_updates_off'), on_the_wire('set_updates_result_off'))])
        self.assertEqual(self.run_tool('updates', 'off'), (0, 'updates=off\n', ''))
        self.assertEqual(bytes(board.received).count(command('set_updates_off')), 1)

    def test_updates_on_writes_the_token_to_a_private_file_and_never_prints_it(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        board = self.board([self.ready(),
                            (command('set_updates_on'), on_the_wire('set_updates_result_on_with_made_up_token'))])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, out, err), (0, f'updates=on token_file={path}\n', ''))
        self.assertEqual(path.read_text(), TOKEN + '\n')
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        self.assertNotIn(TOKEN, out + err)
        # The request went out once: a repeat would make a second token and end the first.
        self.assertEqual(bytes(board.received).count(command('set_updates_on')), 1)
        self.assertEqual([entry.name for entry in path.parent.iterdir()], ['token'])

    def test_updates_on_refuses_an_existing_token_file_before_it_asks_the_board(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        path.write_text('the-old-token\n')
        board = self.board([])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, out), (1, ''))
        self.assertIn('--force', err)
        self.assertNotIn('the-old-token', err)
        self.assertEqual(path.read_text(), 'the-old-token\n')
        self.assertEqual(bytes(board.received), b'')

    def test_updates_on_with_force_replaces_the_file_and_keeps_it_private(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        path.write_text('the-old-token\n')
        path.chmod(0o644)
        self.board([self.ready(), (command('set_updates_on'), on_the_wire('set_updates_result_on_with_made_up_token'))])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path), '--force')
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(path.read_text(), TOKEN + '\n')
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)

    def test_a_board_that_refuses_leaves_the_old_token_file_and_no_stray_file(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        path.write_text('the-old-token\n')
        self.board([self.ready(), (command('set_updates_on'), on_the_wire('error_unknown'))])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path), '--force')
        self.assertEqual((code, out), (1, ''))
        self.assertEqual(err, 'FAIL  the board reports: unknown error\n')
        self.assertEqual(path.read_text(), 'the-old-token\n')
        self.assertEqual([entry.name for entry in path.parent.iterdir()], ['token'])

    def test_a_token_that_cannot_be_saved_says_that_updates_are_on_and_what_to_do(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        board = self.board([self.ready(),
                            (command('set_updates_on'), on_the_wire('set_updates_result_on_with_made_up_token'))])
        # Another program creates the file after the tool reserved it and before the board answered.
        real_state = improv_serial.Client.state

        def state_then_collide(client, wait_s):
            path.write_text('someone-else\n')
            return real_state(client, wait_s)

        with mock.patch.object(improv_serial.Client, 'state', state_then_collide):
            code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, out), (1, ''))
        self.assertIn('updates are on, but the token was not saved', err)
        self.assertIn('updates on', err)
        self.assertNotIn(TOKEN, err)
        self.assertEqual(path.read_text(), 'someone-else\n')
        self.assertEqual([entry.name for entry in path.parent.iterdir()], ['token'])
        self.assertEqual(board.unexpected, [])

    def test_updates_on_refuses_a_path_it_could_not_finish_with_before_it_asks_the_board(self):
        directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        board = self.board([])
        for argv in (['--token-file', str(directory), '--force'], ['--token-file', '']):
            code, out, err = self.run_tool('updates', 'on', *argv)
            self.assertEqual((code, out), (1, ''), argv)
            self.assertTrue(err.startswith('FAIL  '), err)
        self.assertEqual(bytes(board.received), b'')

    def test_updates_on_saves_the_token_where_hard_links_are_not_supported(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        self.board([self.ready(), (command('set_updates_on'), on_the_wire('set_updates_result_on_with_made_up_token'))])
        with mock.patch.object(improv_serial.os, 'link', side_effect=PermissionError(1, 'Operation not permitted')):
            code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(path.read_text(), TOKEN + '\n')
        self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
        self.assertEqual([entry.name for entry in path.parent.iterdir()], ['token'])

    def test_an_unrelated_connection_error_does_not_end_updates_on(self):
        # A Wi-Fi trial that fails at boot reports "unable to connect" on the same line.
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        reply = on_the_wire('error_unable_to_connect', 'state_ready', 'set_updates_result_on_with_made_up_token')
        self.board([self.ready(), (command('set_updates_on'), reply)])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(path.read_text(), TOKEN + '\n')

    def test_updates_on_without_an_answer_says_the_setting_may_have_changed(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        self.board([self.ready(), (command('set_updates_on'), b'')])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, out), (1, ''))
        self.assertIn('may have changed', err)
        self.assertIn('updates show', err)

    def test_earlier_firmware_without_the_update_choice_is_named_as_such(self):
        self.board([self.ready(), (command('request_update_setting'), on_the_wire('error_unknown_rpc'))])
        code, out, err = self.run_tool('updates', 'show')
        self.assertEqual((code, out), (1, ''))
        self.assertIn('unknown RPC command', err)
        self.assertIn('has no update choice', err)

    def test_a_reply_that_is_not_a_32_character_token_is_refused_without_printing_it(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'token'
        body = bytes([2]) + b'on' + bytes([9]) + b'Not-Token'
        odd = improv_serial.frame(improv_serial.TYPE_RPC_RESULT, bytes([0xE1, len(body)]) + body)
        self.board([self.ready(), (command('set_updates_on'), b'\n' + odd + b'\n')])
        code, out, err = self.run_tool('updates', 'on', '--token-file', str(path))
        self.assertEqual((code, out), (1, ''))
        self.assertNotIn('Not-Token', err)
        self.assertFalse(path.exists())

    def test_line_noise_that_draws_an_error_does_not_end_a_state_request(self):
        # The board answers a damaged first request with an error and the repeat with its state.
        self.board([(None, on_the_wire('error_invalid_rpc')),
                    (command('request_current_state'), on_the_wire('error_none', 'state_ready'))])
        self.assertEqual(self.run_tool('state'), (0, 'state=ready\n', ''))


class CommandLineTests(unittest.TestCase):
    def run_main(self, *argv):
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()) as out:
            try:
                code = improv_serial.main(list(argv))
            except SystemExit as exit:
                code = exit.code
        return code, out.getvalue(), err.getvalue()

    def test_credentials_cannot_be_given_as_arguments(self):
        for argv in (['provision', '--ssid', 'net'], ['provision', '--password', 'p'], ['provision', 'net', 'pass'],
                     ['unknown']):
            self.assertEqual(self.run_main(*argv)[0], 2, argv)

    def test_the_updates_command_needs_one_action_and_on_needs_a_token_file(self):
        for argv in (['updates'], ['updates', 'maybe'], ['updates', 'on'], ['updates', 'on', '--token', 'abc'],
                     ['updates', 'off', '--token-file', '/tmp/x'], ['updates', 'show', '--force'], ['state', 'show'],
                     ['provision', 'on']):
            self.assertEqual(self.run_main(*argv)[0], 2, argv)

    def test_help_says_that_opening_the_port_resets_the_board(self):
        code, out, _ = self.run_main('--help')
        self.assertEqual(code, 0)
        text = ' '.join(out.split())
        self.assertIn('Opening the port resets this board', text)
        self.assertIn('never taken from the command line', text)

    def test_a_missing_port_fails_plainly(self):
        code, out, err = self.run_main('state', '--port', '/dev/does-not-exist-improv')
        self.assertEqual((code, out), (1, ''))
        self.assertTrue(err.startswith('FAIL  '))


if __name__ == '__main__':
    unittest.main()
