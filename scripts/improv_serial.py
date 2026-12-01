# ABOUTME: Speaks Improv Serial v1 to a board's USB port: current state, device information, a Wi-Fi scan, provisioning
# ABOUTME: with credentials from a file or the environment, and the over-the-air update choice. Pure packet helpers; main() does the I/O.
import argparse
import os
import re
import stat
import sys
import tempfile
import time

HEADER = b'IMPROV'
VERSION = 1
TYPE_CURRENT_STATE = 0x01
TYPE_ERROR_STATE = 0x02
TYPE_RPC_COMMAND = 0x03
TYPE_RPC_RESULT = 0x04
RPC_WIFI_SETTINGS = 0x01
RPC_CURRENT_STATE = 0x02
RPC_DEVICE_INFO = 0x03
RPC_SCAN = 0x04
# This firmware's own commands, outside the numbers the standard uses (core/src/improv.rs says why these two).
RPC_UPDATE_SETTING = 0xE0
RPC_SET_UPDATES = 0xE1
UPDATE_SETTINGS = ('undecided', 'off', 'on')
ERROR_UNKNOWN_RPC = 0x02
ERROR_UNABLE_TO_CONNECT = 0x03
MAY_HAVE_CHANGED = 'the setting may have changed; read it with: updates show'
NO_UPDATE_CHOICE = 'this firmware has no update choice; it predates per-board update tokens'
STATE_NAMES = {0x00: 'stopped', 0x01: 'awaiting_authorization', 0x02: 'ready', 0x03: 'provisioning', 0x04: 'provisioned'}
STATE_PROVISIONED = 0x04
ERROR_NAMES = {0x00: 'none', 0x01: 'invalid RPC packet', 0x02: 'unknown RPC command', 0x03: 'unable to connect',
               0xFF: 'unknown error'}
MAX_SSID_BYTES = 32
MAX_PASSWORD_BYTES = 64
BAUD = 115200
# The board answers within a poll of its main loop; the client asks again this often until it does.
ASK_AGAIN_S = 1.0


class Failure(Exception):
    pass


def frame(packet_type, data):
    """One frame without a line ending: header, version, type, length, data and the 8-bit sum of all of it."""
    if len(data) > 255:
        raise Failure('packet data exceeds 255 bytes')
    body = HEADER + bytes([VERSION, packet_type, len(data)]) + bytes(data)
    return body + bytes([sum(body) & 0xFF])


def rpc(command, data=b''):
    return frame(TYPE_RPC_COMMAND, bytes([command, len(data)]) + data)


def wifi_settings(ssid, password):
    """The Wi-Fi settings command. The limits count bytes, as the board's do."""
    ssid_bytes, password_bytes = ssid.encode(), password.encode()
    if not ssid_bytes:
        raise Failure('network name is empty')
    if len(ssid_bytes) > MAX_SSID_BYTES:
        raise Failure(f'network name exceeds {MAX_SSID_BYTES} bytes')
    if len(password_bytes) > MAX_PASSWORD_BYTES:
        raise Failure(f'password exceeds {MAX_PASSWORD_BYTES} bytes')
    if b'\0' in ssid_bytes or b'\0' in password_bytes:
        raise Failure('credentials contain a NUL byte')
    return rpc(RPC_WIFI_SETTINGS, bytes([len(ssid_bytes)]) + ssid_bytes + bytes([len(password_bytes)]) + password_bytes)


def set_updates(on):
    """The command that turns over-the-air updates on (the board makes a new token) or off."""
    return rpc(RPC_SET_UPDATES, bytes([1 if on else 0]))


def strings(payload):
    """The length-prefixed strings of an RPC result payload (after its command and length bytes)."""
    found, at = [], 0
    while at < len(payload):
        length = payload[at]
        if at + 1 + length > len(payload):
            raise Failure('RPC result string runs past its packet')
        found.append(payload[at + 1:at + 1 + length].decode('utf-8', 'replace'))
        at += 1 + length
    return found


class Reader:
    """Finds device packets in the port's bytes the way the reference client does (improv-wifi/sdk-serial-js,
    ImprovSerial._processInput): a frame counts only at the start of a line, and its length byte says where it ends.
    Log lines, boot noise and frames with a bad checksum are dropped."""

    def __init__(self):
        self.line = bytearray()
        self.improv = None
        self.length = 0

    def feed(self, data):
        """Returns the (type, data) packets completed by these bytes."""
        packets = []
        for byte in data:
            if self.improv is False:
                if byte == 10:
                    self.improv = None
                continue
            if self.improv:
                self.line.append(byte)
                if len(self.line) == self.length:
                    packet = decode(bytes(self.line))
                    if packet is not None:
                        packets.append(packet)
                    self.improv, self.line = None, bytearray()
                continue
            if byte == 10:
                self.line = bytearray()
                continue
            self.line.append(byte)
            if len(self.line) != 9:
                continue
            self.improv = bytes(self.line[:6]) == HEADER
            if not self.improv:
                self.line = bytearray()
                continue
            self.length = 9 + self.line[8] + 1
        return packets


def decode(packet):
    """(type, data) of one whole frame, or None when its version or checksum is wrong."""
    if len(packet) < 10 or packet[:6] != HEADER or packet[6] != VERSION:
        return None
    if len(packet) != 9 + packet[8] + 1 or sum(packet[:-1]) & 0xFF != packet[-1]:
        return None
    return packet[7], packet[9:-1]


class Client:
    """One conversation with a board. `port` reads with a short timeout and writes whole buffers (pyserial's Serial)."""

    def __init__(self, port, clock=time.monotonic):
        self.port = port
        self.clock = clock
        self.reader = Reader()
        self.pending = []

    def send(self, packet):
        # The newline lets the board's decoder resynchronize; it is not part of the frame.
        self.port.write(packet + b'\n')
        self.port.flush()

    def packets(self, deadline):
        """Yields device packets until the deadline."""
        while True:
            while self.pending:
                yield self.pending.pop(0)
            if self.clock() >= deadline:
                return
            self.pending.extend(self.reader.feed(self.port.read(256)))

    def ask(self, packet, wait_s, repeat):
        """Sends a command and yields the packets that follow, until the caller has its answer or the wait ends.
        With `repeat` the command goes out again every second: a board that was just reset is still booting."""
        deadline = self.clock() + wait_s
        while self.clock() < deadline:
            self.send(packet)
            if not repeat:
                yield from self.packets(deadline)
                return
            yield from self.packets(min(deadline, self.clock() + ASK_AGAIN_S))

    def state(self, wait_s):
        """(state name, dashboard address or None). Error packets are skipped: line noise from the reset can draw
        one, and the repeated request gets the real answer."""
        state = None
        for packet_type, data in self.ask(rpc(RPC_CURRENT_STATE), wait_s, repeat=True):
            if packet_type == TYPE_CURRENT_STATE and data:
                state = data[0]
                if state != STATE_PROVISIONED:
                    return STATE_NAMES.get(state, f'unknown ({state})'), None
            elif packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_CURRENT_STATE]) and state == STATE_PROVISIONED:
                urls = strings(data[2:])
                return 'provisioned', urls[0] if urls else None
        raise Failure('no Improv Serial answer; is this the esp-shazam firmware, and has the board finished booting?')

    def info(self, wait_s):
        for packet_type, data in self.ask(rpc(RPC_DEVICE_INFO), wait_s, repeat=True):
            if packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_DEVICE_INFO]):
                found = strings(data[2:])
                if len(found) < 4:
                    raise Failure('device information has fewer than four strings')
                return dict(zip(('firmware', 'version', 'chip', 'name'), found))
        raise Failure('no device information answer')

    def scan(self, wait_s):
        """[(name, rssi, secured)], strongest first."""
        networks = []
        for packet_type, data in self.ask(rpc(RPC_SCAN), wait_s, repeat=False):
            if packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_SCAN]):
                found = strings(data[2:])
                if not found:
                    return sorted(networks, key=lambda network: -network[1])
                if len(found) >= 3:
                    try:
                        networks.append((found[0], int(found[1]), found[2] != 'NO'))
                    except ValueError:
                        raise Failure('a scan result has a signal strength that is not a number') from None
            else:
                refuse(packet_type, data)
        raise Failure('the scan did not finish')

    def provision(self, ssid, password, wait_s):
        """Sends the settings once and waits for the board's verdict. A running board restarts to try them, so the
        wait covers a boot and one connection trial. Returns the dashboard address, or None when the board sent none."""
        for packet_type, data in self.ask(wifi_settings(ssid, password), wait_s, repeat=False):
            if packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_WIFI_SETTINGS]):
                urls = strings(data[2:])
                return urls[0] if urls else None
            refuse(packet_type, data)
        raise Failure('the board gave no verdict; ask for its state, and send the settings again if it is not provisioned')

    def updates(self, wait_s):
        """Whether the board accepts over-the-air updates: 'undecided', 'off' or 'on'."""
        for packet_type, data in self.ask(rpc(RPC_UPDATE_SETTING), wait_s, repeat=False):
            if packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_UPDATE_SETTING]):
                found = strings(data[2:])
                if found and found[0] in UPDATE_SETTINGS:
                    return found[0]
                raise Failure('the board gave an update setting this tool does not know')
            refuse(packet_type, data, {ERROR_UNKNOWN_RPC: NO_UPDATE_CHOICE})
        raise Failure('the board did not report its update setting')

    def set_updates(self, on, wait_s):
        """Turns updates on or off. The command goes out once: a second "on" would make a second token and end
        the first. Returns the board's new token for on, None for off."""
        for packet_type, data in self.ask(set_updates(on), wait_s, repeat=False):
            if packet_type == TYPE_RPC_RESULT and data[:1] == bytes([RPC_SET_UPDATES]):
                found = strings(data[2:])
                if not on and found == ['off']:
                    return None
                if on and len(found) == 2 and found[0] == 'on' and re.fullmatch('[0-9a-f]{32}', found[1]):
                    return found[1]
                raise Failure(f'the board gave an answer this tool does not know; {MAY_HAVE_CHANGED}')
            # A Wi-Fi trial that fails meanwhile reports on the same line; it says nothing about this command.
            if (packet_type, bytes(data[:1])) != (TYPE_ERROR_STATE, bytes([ERROR_UNABLE_TO_CONNECT])):
                refuse(packet_type, data, {ERROR_UNKNOWN_RPC: NO_UPDATE_CHOICE})
        raise Failure(f'the board did not confirm; {MAY_HAVE_CHANGED}')


def refuse(packet_type, data, hints=None):
    """Raises for an error packet; every other packet is skipped. `hints` adds advice for an error code."""
    if packet_type == TYPE_ERROR_STATE and data and data[0] != 0:
        hint = (hints or {}).get(data[0])
        raise Failure(f'the board reports: {ERROR_NAMES.get(data[0], f"error {data[0]}")}' + (f' ({hint})' if hint else ''))


class TokenFile:
    """Where a new update token goes: a file only its owner can read. `reserve` runs before the board is asked, so a
    path that cannot be written fails while the old token still works. The token reaches PATH in one step; a failure
    at any point leaves whatever PATH held."""

    def __init__(self, path, force):
        self.path = path
        self.force = force
        self.descriptor = None
        self.temporary = None

    def reserve(self):
        if not self.path or os.path.isdir(self.path):
            raise Failure('--token-file must name a file')
        if not self.force and os.path.lexists(self.path):
            raise Failure(f'{self.path} exists; give --force to replace it')
        # mkstemp creates the file with mode 600.
        self.descriptor, self.temporary = tempfile.mkstemp(prefix='.update-token-', dir=os.path.dirname(os.path.abspath(self.path)))

    def store(self, token):
        os.write(self.descriptor, token.encode() + b'\n')
        os.fsync(self.descriptor)
        if self.force:
            os.replace(self.temporary, self.path)
            self.temporary = None
        else:
            # A link fails if PATH appeared since `reserve`; a rename would overwrite it.
            try:
                os.link(self.temporary, self.path)
            except FileExistsError:
                raise
            except OSError:
                # No hard links here: create PATH itself, which also fails if it exists.
                descriptor = os.open(self.path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
                try:
                    os.write(descriptor, token.encode() + b'\n')
                    os.fsync(descriptor)
                finally:
                    os.close(descriptor)

    def release(self):
        if self.descriptor is not None:
            os.close(self.descriptor)
            self.descriptor = None
        if self.temporary is not None:
            os.unlink(self.temporary)
            self.temporary = None


def credentials(path, environment, warn):
    """(ssid, password) from the file, else from IMPROV_SSID and IMPROV_PASSWORD. The file's first line is the network
    name and its second the password, taken exactly as written; a missing second line means an open network."""
    if path:
        with open(path, 'rb') as file:
            mode = os.fstat(file.fileno()).st_mode
            lines = file.read().split(b'\n')
        if mode & (stat.S_IRWXG | stat.S_IRWXO):
            warn('credentials file is readable by other users; chmod 600 it')
        fields = [line[:-1] if line.endswith(b'\r') else line for line in lines]
        try:
            return fields[0].decode(), (fields[1] if len(fields) > 1 else b'').decode()
        except UnicodeDecodeError:
            raise Failure('credentials file is not UTF-8') from None
    if 'IMPROV_SSID' in environment:
        return environment['IMPROV_SSID'], environment.get('IMPROV_PASSWORD', '')
    raise Failure('no credentials: give --credentials-file, or set IMPROV_SSID and IMPROV_PASSWORD')


def arguments(argv):
    parser = argparse.ArgumentParser(
        prog='scripts/improv-serial', allow_abbrev=False,
        description='Talk Improv Serial to an esp-shazam board over USB: read its setup state, give it Wi-Fi settings, '
                    'or choose whether it accepts over-the-air updates.',
        epilog='Opening the port resets this board (its USB bridge pulses the reset line), so every command waits for '
               'the boot first. The reset also stops playback: do not use this during an audio test. '
               'Credentials are never taken from the command line and never printed. '
               'provision reads them from --credentials-file (line 1: network name, line 2: password) or from '
               'IMPROV_SSID and IMPROV_PASSWORD. '
               'updates show prints undecided, off or on. updates off makes the board refuse updates over the network. '
               'updates on makes a new update token on the board, which ends any earlier one, and writes it to '
               '--token-file (mode 600); the token is never printed. Give that file to scripts/ota-push --token-file. '
               'See docs/usb-setup.md.')
    parser.add_argument('command', choices=('state', 'info', 'scan', 'provision', 'updates'))
    parser.add_argument('action', nargs='?', choices=('show', 'on', 'off'), help='updates only: what to do')
    parser.add_argument('--port', default=os.environ.get('ESPFLASH_PORT', '/dev/ttyUSB0'),
                        help='serial device (default: $ESPFLASH_PORT or /dev/ttyUSB0)')
    parser.add_argument('--credentials-file', metavar='PATH', help='provision only: file holding the name and password')
    parser.add_argument('--token-file', metavar='PATH', help='updates on only: file to write the new update token to')
    parser.add_argument('--force', action='store_true', help='updates on only: replace an existing --token-file')
    parser.add_argument('--boot-wait', type=float, default=30.0, metavar='S',
                        help='seconds to wait for the first answer after the port opens (default 30)')
    parser.add_argument('--wait', type=float, default=60.0, metavar='S',
                        help='seconds to wait for a scan or a provisioning verdict (default 60)')
    args = parser.parse_args(argv)
    turning_on = args.command == 'updates' and args.action == 'on'
    if (args.command == 'updates') != (args.action is not None):
        parser.error('updates takes one of show, on, off; the other commands take no action')
    if turning_on != (args.token_file is not None):
        parser.error('updates on needs --token-file PATH, and only updates on takes it')
    if args.force and not turning_on:
        parser.error('--force goes with updates on')
    return args


def run(args, port, environment, out, warn):
    """Carries out one command. Every command starts with a state request, which waits out the boot."""
    client = Client(port)
    if args.command == 'provision':
        # Read and check the credentials before the board is asked anything.
        ssid, password = credentials(args.credentials_file, environment, warn)
        wifi_settings(ssid, password)
    if args.command == 'updates' and args.action == 'on':
        token_file = TokenFile(args.token_file, args.force)
        token_file.reserve()
        try:
            client.state(args.boot_wait)
            token = client.set_updates(True, args.wait)
            try:
                token_file.store(token)
            except OSError as error:
                raise Failure(f'updates are on, but the token was not saved ({error.strerror}); '
                              'run updates on again for a new token') from None
        finally:
            token_file.release()
        print(f'updates=on token_file={args.token_file}', file=out)
        return
    state, url = client.state(args.boot_wait)
    if args.command == 'state':
        print(f'state={state}' + (f' url={url}' if url else ''), file=out)
    elif args.command == 'info':
        info = client.info(args.wait)
        print(' '.join(f'{key}={value}' for key, value in info.items()), file=out)
    elif args.command == 'scan':
        for name, rssi, secured in client.scan(args.wait):
            print(f'{rssi:>4} dBm  {"secured" if secured else "open   "}  {name}', file=out)
    elif args.command == 'updates' and args.action == 'show':
        print(f'updates={client.updates(args.wait)}', file=out)
    elif args.command == 'updates':
        client.set_updates(False, args.wait)
        print('updates=off', file=out)
    else:
        url = client.provision(ssid, password, args.wait)
        print('provisioned' + (f' url={url}' if url else ' (the board reported no address)'), file=out)


def main(argv=None):
    args = arguments(argv)
    import serial
    try:
        with serial.Serial(args.port, BAUD, timeout=0.1) as port:
            run(args, port, os.environ, sys.stdout, lambda text: print(f'warning: {text}', file=sys.stderr))
    except (Failure, OSError) as failure:
        print(f'FAIL  {failure}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
