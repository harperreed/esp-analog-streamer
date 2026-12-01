# ABOUTME: Pushes an app image to a board over HTTP (POST /api/ota with the board's update token, read from a file), then waits for the
# ABOUTME: board to come back and checks that the ELF sha it reports is the one inside the image. Host-testable helpers, main does I/O.
import argparse
import http.client
import json
import os
import re
import stat
import sys
import time
import unicodedata
import urllib.request

HEAD_BYTES = 32 + 256
IMAGE_MAGIC = 0xE9
DESCRIPTOR_MAGIC = 0xABCD5432


class Failure(Exception):
    pass


def describe(head):
    """The app descriptor of an ESP32 image head, or a Failure naming what is wrong (the board applies the same rules)."""
    if len(head) < HEAD_BYTES:
        raise Failure('image shorter than its header')
    if head[0] != IMAGE_MAGIC:
        raise Failure('not an ESP32 app image (an ELF is not an image: use espflash save-image)')
    if int.from_bytes(head[12:14], 'little') != 0:
        raise Failure('image built for another chip')
    d = head[32:32 + 256]
    if int.from_bytes(d[0:4], 'little') != DESCRIPTOR_MAGIC:
        raise Failure('image carries no app descriptor')
    text = lambda b: b.split(b'\0', 1)[0].decode('utf-8', 'replace')
    return dict(version=text(d[16:48]), project=text(d[48:80]), idf_version=text(d[112:144]), elf_sha256=d[144:176].hex())


def token_file(path, warn):
    """The token on the first line of the file that `scripts/improv-serial updates on --token-file` wrote, taken
    exactly as written. No message carries any of the file's content."""
    try:
        with open(path, 'rb') as file:
            mode = os.fstat(file.fileno()).st_mode
            line = file.read().split(b'\n', 1)[0]
    except OSError as error:
        raise Failure(f'token file not read: {error.strerror}') from None
    if mode & (stat.S_IRWXG | stat.S_IRWXO):
        warn('token file is readable by other users; chmod 600 it')
    try:
        token = (line[:-1] if line.endswith(b'\r') else line).decode()
    except UnicodeDecodeError:
        raise Failure('token file is not UTF-8') from None
    if not token:
        raise Failure('token file has no token on its first line')
    return token


def token_from(from_file, environment, cfg_text):
    """The token to send: the --token-file's, else $OTA_TOKEN, else cfg.toml's ota_token (the token a workstation
    build seeded its board with); empty means nothing to send."""
    match = re.search(r'^\s*ota_token\s*=\s*"([^"]*)"', cfg_text or '', re.M)
    token = from_file or environment.get('OTA_TOKEN') or (match.group(1) if match else '')
    # No board adopts such a token, and http.client would quote the header value it refuses.
    if any(unicodedata.category(character) == 'Cc' and character != '\t' for character in token):
        raise Failure('the token holds a control character, such as a line break; no board accepts it')
    return token


def push(host, image, token, timeout):
    connection = http.client.HTTPConnection(host, 80, timeout=timeout)
    connection.request('POST', '/api/ota', body=image, headers={'Content-Type': 'application/octet-stream', 'Content-Length': str(len(image)), 'X-Ota-Token': token, 'Connection': 'close'})
    response = connection.getresponse()
    body = response.read(4096)
    connection.close()
    return response.status, body.decode('utf-8', 'replace')


def answer_line(status, body):
    """What to print for the board's answer: a refusal's error field plainly (a pending boot answers 409 with one),
    otherwise the status and raw body."""
    try:
        error = json.loads(body).get('error')
    except (ValueError, AttributeError):
        error = None
    if status == 202 or not error:
        return f'board answered {status}: {body.strip()}'
    return f'FAIL  board refused ({status}): {error}'


def refusal_before_upload(ota_status_body):
    """Why not to start the upload, from the board's GET /api/ota body, or None. The firmware refuses an upload
    while its running image is still pending verification (409, Refusal::Pending) before reading the body, and a
    client still sending the image then sees a connection reset instead of the answer; asking first avoids that."""
    try:
        status = json.loads(ota_status_body)
        state, setting = status.get('running_state'), status.get('setting')
    except (ValueError, AttributeError, TypeError):
        return None
    # The firmware judges the update setting first (403), then the pending image (409).
    if setting == 'off':
        return 'over-the-air updates are off on this board; turn them on over USB (scripts/improv-serial updates on)'
    if setting == 'undecided':
        return 'over-the-air updates are not chosen on this board yet; turn them on over USB (scripts/improv-serial updates on)'
    if state == 'pending_verify':
        return 'running image not yet validated (pending_verify); retry after the health mark'
    return None


def ota_status(host):
    """The board's GET /api/ota body, or None when it cannot be read (the upload then decides)."""
    try:
        with urllib.request.urlopen(f'http://{host}/api/ota', timeout=3) as response:
            return response.read(4096).decode('utf-8', 'replace')
    except Exception:
        return None


def identity(host):
    """The board's (elf sha, boot token) from /api/metrics."""
    with urllib.request.urlopen(f'http://{host}/api/metrics', timeout=3) as response:
        value = json.load(response)
        return value.get('build_elf_sha256'), value.get('boot_token')


def wait_for_board(host, expected_sha, deadline_s, boot_before=None, now=time.monotonic, sleep=time.sleep, fetch=None):
    """Polls until the board reports `expected_sha` from a boot other than `boot_before` (pushing the image it already
    runs must still prove a restart), or the deadline passes; returns ((sha, boot_token), seconds)."""
    if fetch is None:
        fetch = lambda: identity(host)
    started = now()
    seen = (None, None)
    while now() - started < deadline_s:
        try:
            seen = fetch()
        except Exception:
            seen = (None, None)
        if seen[0] == expected_sha and seen[1] != boot_before:
            return seen, round(now() - started, 1)
        sleep(2)
    return seen, round(now() - started, 1)


def main(argv=None):
    parser = argparse.ArgumentParser(prog='scripts/ota-push', allow_abbrev=False, description='Push an app image (espflash save-image output) to a board over HTTP and confirm it boots into it.')
    parser.add_argument('host', help='board address')
    parser.add_argument('image', help='app image file (.bin from espflash save-image, not the ELF)')
    parser.add_argument('--token-file', metavar='PATH',
                        help="file holding the board's update token on its first line, as scripts/improv-serial updates on "
                             'writes it (default: $OTA_TOKEN, else ota_token in firmware/cfg.toml). The token is never '
                             'taken as an argument and never printed.')
    parser.add_argument('--cfg', default='firmware/cfg.toml',
                        help='cfg.toml to read ota_token from: the token a workstation build seeded its board with')
    parser.add_argument('--wait', type=float, default=120.0, help='seconds to wait for the board to come back (default 120)')
    parser.add_argument('--timeout', type=float, default=180.0, help='upload socket timeout in seconds')
    args = parser.parse_args(argv)
    with open(args.image, 'rb') as file:
        image = file.read()
    try:
        description = describe(image[:HEAD_BYTES])
    except Failure as error:
        print(f'FAIL  {error}', file=sys.stderr)
        return 2
    cfg_text = ''
    if os.path.exists(args.cfg):
        with open(args.cfg) as file:
            cfg_text = file.read()
    try:
        from_file = token_file(args.token_file, lambda text: print(f'warning: {text}', file=sys.stderr)) if args.token_file else None
        token = token_from(from_file, os.environ, cfg_text)
    except Failure as error:
        print(f'FAIL  {error}', file=sys.stderr)
        return 2
    if not token:
        print('FAIL  no token: pass --token-file, set OTA_TOKEN, or set ota_token in cfg.toml', file=sys.stderr)
        return 2
    try:
        _, boot_before = identity(args.host)
    except Exception:
        boot_before = None
    refusal = refusal_before_upload(ota_status(args.host))
    if refusal:
        print(f'FAIL  board refused before the upload: {refusal}', file=sys.stderr)
        return 1
    print(f"pushing {len(image)} bytes, version {description['version']}, elf {description['elf_sha256'][:16]}… to {args.host}")
    try:
        status, body = push(args.host, image, token, args.timeout)
    except OSError as error:
        print(f'FAIL  board unreachable during the upload: {error}', file=sys.stderr)
        return 1
    except ValueError:
        # http.client refused a header value. Its message quotes the value, so it is not printed.
        print('FAIL  the token cannot be sent as an HTTP header', file=sys.stderr)
        return 2
    if status != 202:
        print(answer_line(status, body), file=sys.stderr)
        return 1
    print(answer_line(status, body))
    (seen_sha, seen_boot), seconds = wait_for_board(args.host, description['elf_sha256'], args.wait, boot_before)
    if seen_sha == description['elf_sha256'] and seen_boot != boot_before:
        print(f'OK    board restarted into elf {seen_sha[:16]}… (boot {str(seen_boot)[:8]}) after {seconds} s')
        return 0
    print(f'FAIL  after {seconds} s the board reports elf {str(seen_sha)[:16]}… boot {str(seen_boot)[:8]}; expected the pushed image from a new boot (rollback or still booting)', file=sys.stderr)
    return 1


if __name__ == '__main__':
    sys.exit(main())
