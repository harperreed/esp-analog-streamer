# ABOUTME: Builds a public Linecast release candidate from a clean export of HEAD with the committed public config, checks every
# ABOUTME: image byte it publishes, and activates a release in the catalog only with a hardware acceptance receipt. No board access.
import argparse
import dataclasses
import datetime
import functools
import gzip
import hashlib
import io
import json
import operator
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zlib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
PRODUCT = 'Linecast'
CONFIG_SECTION = 'esp-shazam-firmware'
PUBLIC_CONFIG = 'firmware/cfg.public.toml'
DECISIONS = 'installer/releases/distribution-decisions.json'
SECTOR = 0x1000
TABLE_BYTES = 0xC00
IMAGE_MAGIC = 0xE9
DESCRIPTOR_MAGIC = 0xABCD5432
# Classic ESP32 image header codes (ESP-IDF esp_app_format.h).
FLASH_MODES = {0: 'qio', 1: 'qout', 2: 'dio', 3: 'dout'}
FLASH_SIZES = {0: 1, 1: 2, 2: 4, 3: 8, 4: 16}
FLASH_SPEEDS = {0: '40m', 1: '26m', 2: '20m', 0xF: '80m'}
PARTITION_TYPES = {0: 'app', 1: 'data'}
PARTITION_SUBTYPES = {'app': {0: 'factory', 0x10: 'ota_0', 0x11: 'ota_1'}, 'data': {0: 'ota', 1: 'phy', 2: 'nvs'}}
PRIVATE_FILES = ('firmware/cfg.toml',)
PRIVATE_DIRECTORIES = ('test/fixtures/songs/', 'backups/')
LICENSE_FILES = {'LICENSE': ('licenses/LICENSE', 'license'), 'mp3/vendor/shine/COPYING': ('licenses/shine-COPYING', 'license'),
                 'mp3/vendor/shine/UPSTREAM.md': ('licenses/shine-UPSTREAM.md', 'notice')}
BUNDLE_FILES = [*LICENSE_FILES, PUBLIC_CONFIG, 'firmware/src/config.rs', 'firmware/Cargo.lock']
BUILD_ENVIRONMENT = ('PATH', 'HOME', 'LIBCLANG_PATH', 'RUSTUP_HOME', 'CARGO_HOME', 'TMPDIR', 'LANG', 'LC_ALL')
# Task 7's hardware run must pass each of these on the exact published bytes.
ACCEPTANCE_CHECKS = ['browser_install', 'ota_metadata_initialised', 'wifi_provisioned', 'wrong_password_recoverable',
                     'power_cycle_rejoin', 'settings_preserved', 'audio_stream']
SHINE_REVIEW = 'docs/audit-evidence/2026-10-13/shine-review.md'
# (id, kind, text, source). A mechanical requirement is checked from the bytes; a decision needs a person's entry in DECISIONS.
REQUIREMENTS = [
    ('source-bundle', 'mechanical', 'The exact source of the release revision ships beside the binary.', SHINE_REVIEW),
    ('license-texts', 'mechanical', "The GPL-3.0 text, Shine's Library GPL v2 COPYING and Shine's change notices ship beside the binary.", SHINE_REVIEW),
    ('dependency-inventory', 'mechanical', 'Every crate in the firmware build graph is listed with its version, checksum and licence.',
     'docs/superpowers/specs/2026-11-07-public-web-installer-design.md'),
    ('relink-recipient-rebuild', 'decision',
     'A recipient can rebuild the firmware from the bundle with a modified Shine library (Library GPL v2, sections 4 and 6). '
     'The 2026-10-13 probe was local and used external tools; no recipient rebuild is verified.', 'docs/audit-evidence/2026-10-13/mp3-relink.md'),
    ('license-compatibility', 'decision',
     'The distribution terms of the whole image are chosen: GPL-3.0-or-later firmware linked with Library GPL v2 Shine. '
     'No "or later" grant was found for Shine, and its section 3 conversion is not exercised.', SHINE_REVIEW),
    ('sdk-and-dependency-sources', 'decision',
     'How the sources and notices of ESP-IDF, its components and the locked crates reach recipients. '
     'The bundle holds this repository only and names the rest by version and checksum.',
     'docs/superpowers/specs/2026-11-07-public-web-installer-design.md'),
    ('source-bundle-contents', 'decision',
     'The source bundle is the whole tracked tree. It includes plans and audit evidence that name local addresses, '
     'devices, rooms and people. Confirm that all of it may be public, or define what the bundle leaves out.', 'docs/web-installer-release.md'),
    ('build-machine-paths', 'decision',
     'The images hold no path that names the build machine\'s home directory, or a person accepts the ones they hold. '
     'Rust panic locations carry absolute source paths.', 'docs/web-installer-release.md'),
]


class Failure(Exception):
    pass


@dataclasses.dataclass(frozen=True)
class Board:
    id: str
    name: str
    chip_family: str
    chip_id: int
    espflash_chip: str
    target: str
    flash_bytes: int
    flash_mode: str
    flash_frequency: str
    bootloader_offset: int
    table_offset: int
    # Partitions a first install must leave as they are, so saved settings survive a reinstall.
    keep: tuple


BOARDS = {'a1s': Board(id='a1s', name='Ai-Thinker ESP32-A1S Audio Kit (ES8388)', chip_family='ESP32', chip_id=0, espflash_chip='esp32',
                       target='xtensa-esp32-espidf', flash_bytes=4 * 1024 * 1024, flash_mode='dio', flash_frequency='80m',
                       bootloader_offset=0x1000, table_offset=0x8000, keep=('nvs', 'phy_init', 'ota_1'))}


@dataclasses.dataclass
class Export:
    revision: str
    version: str
    root: Path
    bundle: bytes
    public_config: dict
    files: dict


@dataclasses.dataclass
class BuildOutputs:
    elf: Path
    bootloader: Path
    sdkconfig: Path


@dataclasses.dataclass
class Inputs:
    board: str
    version: str
    revision: str
    merged: bytes
    app_image: bytes
    partitions_csv: str
    sdkconfig: str
    public_config: dict
    source_bundle: bytes
    dependencies: list
    decisions: list
    tools: dict


def is_private(name):
    return name in PRIVATE_FILES or name.startswith(PRIVATE_DIRECTORIES)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def board_for(name):
    if name not in BOARDS:
        raise Failure(f'unknown board {name}: this packager builds {", ".join(BOARDS)} only')
    return BOARDS[name]


# --- documents -------------------------------------------------------------------------------------------------------

@functools.cache
def schema():
    return json.loads((REPO / 'installer/releases/schema.json').read_text())


def schema_errors(document, rule, root, where=''):
    """What breaks the JSON Schema subset that installer/releases/schema.json uses, as '/path: reason' lines."""
    if '$ref' in rule:
        rule = functools.reduce(operator.getitem, rule['$ref'].removeprefix('#/').split('/'), root)
    here = f'{where or "/"}: '
    kinds = {'object': dict, 'array': list, 'string': str, 'boolean': bool, 'integer': int, 'number': (int, float)}
    kind = rule.get('type')
    if kind and (not isinstance(document, kinds[kind]) or (kind in ('integer', 'number') and isinstance(document, bool))):
        return [here + f'not a JSON {kind}']
    errors = []
    if 'const' in rule and (document != rule['const'] or type(document) is not type(rule['const'])):
        errors.append(here + f'must be {json.dumps(rule["const"])}')
    if 'enum' in rule and document not in rule['enum']:
        errors.append(here + f'must be one of {", ".join(map(str, rule["enum"]))}')
    if isinstance(document, str):
        if len(document) < rule.get('minLength', 0):
            errors.append(here + 'is empty')
        if len(document) > rule.get('maxLength', len(document)):
            errors.append(here + 'is too long')
        if 'pattern' in rule and not re.search(rule['pattern'], document):
            errors.append(here + 'does not have the required form')
    if 'minimum' in rule and document < rule['minimum']:
        errors.append(here + f'is below {rule["minimum"]}')
    if isinstance(document, list):
        if not rule.get('minItems', 0) <= len(document) <= rule.get('maxItems', len(document)):
            errors.append(here + 'has the wrong number of items')
        for index, item in enumerate(document):
            errors += schema_errors(item, rule.get('items', {}), root, f'{where}/{index}')
    if isinstance(document, dict):
        properties = rule.get('properties', {})
        errors += [f'{where}/{name}: is required' for name in rule.get('required', []) if name not in document]
        for name, value in document.items():
            if name in properties:
                errors += schema_errors(value, properties[name], root, f'{where}/{name}')
            elif rule.get('additionalProperties', True) is False:
                errors.append(f'{where}/{name}: is not allowed')
            elif isinstance(rule.get('additionalProperties'), dict):
                errors += schema_errors(value, rule['additionalProperties'], root, f'{where}/{name}')
    return errors


def checked(document, kind, label):
    errors = schema_errors(document, schema()['$defs'][kind], schema())
    if errors:
        raise Failure(f'{label}: {errors[0]}')
    return document


def read_json(path, label):
    try:
        return json.loads(Path(path).read_text())
    except FileNotFoundError:
        raise Failure(f'{label} {path}: not found') from None
    except (OSError, ValueError) as error:
        raise Failure(f'{label} {path}: not readable JSON ({type(error).__name__})') from None


def safe_path(path):
    """A relative path of plain names, or a Failure. Refuses URLs, absolute paths, '..' and hidden names."""
    if schema_errors(path, schema()['$defs']['path'], schema()):
        raise Failure(f'unsafe path {str(path)[:80]!r}: use a relative path of plain names inside the release')
    return path


def json_bytes(document):
    return (json.dumps(document, indent=2, sort_keys=True) + '\n').encode()


# --- public configuration --------------------------------------------------------------------------------------------

def config_fields(config_rs):
    """The build settings firmware/src/config.rs declares, as name -> Rust type."""
    body = re.search(r'pub struct Config \{(.*?)\n\}', config_rs, re.S)
    if not body:
        raise Failure('firmware/src/config.rs: no Config struct found')
    return dict(re.findall(r'^\s*(\w+):\s*([^,\n]+),', body.group(1), re.M))


def read_public_config(text, config_rs):
    """The public build settings and release notes. Messages name settings and never quote a value."""
    try:
        document = tomllib.loads(text)
    except tomllib.TOMLDecodeError:
        raise Failure(f'{PUBLIC_CONFIG}: not valid TOML') from None
    if set(document) != {CONFIG_SECTION, 'release-notes'}:
        missing = {CONFIG_SECTION, 'release-notes'} - set(document)
        raise Failure(f'{PUBLIC_CONFIG}: needs exactly the tables [{CONFIG_SECTION}] and [release-notes]'
                      + (f'; missing {", ".join(sorted(missing))} (song_recognition lives in release-notes)' if missing else ''))
    values, notes, fields = document[CONFIG_SECTION], document['release-notes'], config_fields(config_rs)
    # toml-cfg ignores a key it does not know, so a misspelled key would silently build the default.
    if set(values) != set(fields):
        raise Failure(f'{PUBLIC_CONFIG}: must state every setting of config.rs and no other; '
                      f'unknown: {", ".join(sorted(set(values) - set(fields))) or "none"}; '
                      f'missing: {", ".join(sorted(set(fields) - set(values))) or "none"}')
    for name, kind in fields.items():
        value = values[name]
        wanted = {'bool': bool, 'f32': float, "&'static str": str}.get(kind, int)
        # toml-cfg pastes a value into Rust source: a string with a quote, a backslash or a control character does not survive.
        if type(value) is not wanted or (wanted is str and re.search(r'["\\\x00-\x1f]', value)):
            raise Failure(f'{PUBLIC_CONFIG}: {name} must be a plain {kind} value')
    if values['ota_token'] != '':
        raise Failure(f'{PUBLIC_CONFIG}: ota_token must be empty; a public image carries no update token')
    if 'song_recognition' not in notes or not all(isinstance(note, str) and note for note in notes.values()):
        raise Failure(f'{PUBLIC_CONFIG}: release-notes needs text for song_recognition and for every other note')
    return dict(path=PUBLIC_CONFIG, sha256=sha256(text.encode()), values=values, release_notes=notes)


def read_decisions(text):
    try:
        document = json.loads(text)
    except ValueError:
        raise Failure(f'{DECISIONS}: not JSON') from None
    return checked(document, 'decisions', DECISIONS)['decisions']


# --- flash images ----------------------------------------------------------------------------------------------------

def parse_partition_csv(text):
    rows = []
    for line in text.splitlines():
        cells = [cell.strip() for cell in line.split('#')[0].split(',')]
        if cells == ['']:
            continue
        try:
            rows.append(dict(name=cells[0], type=cells[1], subtype=cells[2], offset=int(cells[3], 0), size=int(cells[4], 0)))
        except (IndexError, ValueError):
            raise Failure(f'partition table CSV: cannot read the row for {cells[0]!r} (explicit numeric offset and size are required)') from None
    return rows


def parse_partition_table(data):
    """The rows of a binary ESP-IDF partition table, after checking its MD5 row."""
    rows = []
    for start in range(0, len(data) - 31, 32):
        entry = data[start:start + 32]
        if entry[:2] == b'\xeb\xeb':
            if hashlib.md5(data[:start]).digest() != entry[16:32]:
                raise Failure('partition table: MD5 does not match its rows')
            if data[start + 32:].strip(b'\xff'):
                raise Failure('partition table: bytes after the MD5 row')
            return rows
        if entry[:2] != b'\xaa\x50':
            break
        kind = PARTITION_TYPES.get(entry[2], str(entry[2]))
        rows.append(dict(name=entry[12:28].split(b'\0')[0].decode('ascii', 'replace'), type=kind,
                         subtype=PARTITION_SUBTYPES.get(kind, {}).get(entry[3], str(entry[3])),
                         offset=int.from_bytes(entry[4:8], 'little'), size=int.from_bytes(entry[8:12], 'little')))
    raise Failure('partition table: no table with an MD5 row found')


def check_layout(rows, board):
    """The layout rules a release depends on: two equal app slots, 8 KB of OTA metadata, nothing overlapping or outside the flash."""
    by_name = {row['name']: row for row in rows}
    for name in ['nvs', 'otadata', 'ota_0', 'ota_1']:
        if name not in by_name:
            raise Failure(f'partition layout: {name} is missing')
    end = board.table_offset + SECTOR
    for row in sorted(rows, key=lambda row: row['offset']):
        if row['offset'] % (0x10000 if row['type'] == 'app' else SECTOR) or row['size'] % SECTOR or not row['size']:
            raise Failure(f'partition layout: {row["name"]} is not aligned')
        if row['offset'] < end:
            raise Failure(f'partition layout: {row["name"]} overlaps what comes before it')
        end = row['offset'] + row['size']
    if end > board.flash_bytes:
        raise Failure(f'partition layout: the last partition ends at {end:#x}, past the {board.flash_bytes:#x}-byte flash')
    if by_name['otadata']['size'] != 2 * SECTOR or by_name['ota_0']['size'] != by_name['ota_1']['size']:
        raise Failure('partition layout: otadata must be two sectors and ota_0 and ota_1 the same size')
    if any(row['subtype'] == 'factory' for row in rows):
        raise Failure('partition layout: a factory app would change which app a blank otadata boots')


def check_image(data, board, what, limit=None):
    """Checks one ESP image at the start of `data`: header against the board, segments, checksum and appended SHA-256.
    Returns its length. A header written for another flash speed boots at that speed, so the header is judged first."""
    if len(data) < 24 or data[0] != IMAGE_MAGIC:
        raise Failure(f'{what}: no ESP image found (the 0xE9 magic byte is missing)')
    chip, mode, megabytes, speed = int.from_bytes(data[12:14], 'little'), FLASH_MODES.get(data[2]), FLASH_SIZES.get(data[3] >> 4), FLASH_SPEEDS.get(data[3] & 15)
    if chip != board.chip_id:
        raise Failure(f'{what}: built for another chip (chip id {chip}, the board is {board.chip_family})')
    if mode != board.flash_mode:
        raise Failure(f'{what}: header says flash mode {mode}, the project uses {board.flash_mode}')
    if megabytes != board.flash_bytes >> 20:
        raise Failure(f'{what}: header says {megabytes} MB of flash, the board has {board.flash_bytes >> 20} MB')
    if speed != board.flash_frequency:
        raise Failure(f'{what}: header says flash speed {speed}, the project uses {board.flash_frequency}')
    if what == 'app' and (len(data) < 288 or int.from_bytes(data[32:36], 'little') != DESCRIPTOR_MAGIC):
        raise Failure('app: image carries no app descriptor')
    offset, checksum = 24, 0xEF
    for _ in range(data[1]):
        length = int.from_bytes(data[offset + 4:offset + 8], 'little')
        segment = data[offset + 8:offset + 8 + length]
        if offset + 8 > len(data) or len(segment) != length:
            raise Failure(f'{what}: image is cut short')
        checksum = functools.reduce(operator.xor, segment, checksum)
        offset += 8 + length
    end = (offset + 16) & ~15
    total = end + 32
    if limit is not None and total > limit:
        raise Failure(f'{what}: image of {total} bytes exceeds the {limit}-byte space it must fit')
    if total > len(data) or data[23] != 1:
        raise Failure(f'{what}: image is cut short or has no appended SHA-256')
    if data[end - 1] != checksum:
        raise Failure(f'{what}: checksum does not match')
    if hashlib.sha256(data[:end]).digest() != data[end:total]:
        raise Failure(f'{what}: appended SHA-256 does not match')
    return total


def app_description(image):
    d = image[32:32 + 256]
    text = lambda b: b.split(b'\0', 1)[0].decode('utf-8', 'replace')
    return dict(app_version=text(d[16:48]), project=text(d[48:80]), idf_version=text(d[112:144]), elf_sha256=d[144:176].hex())


def inspect_merged(merged, board, partitions):
    """Checks a merged flash image byte by byte against the board and the partition rows (or CSV text): where the
    bootloader, the table and the app are, their headers, and that every other byte is blank. Returns the layout."""
    rows = parse_partition_csv(partitions) if isinstance(partitions, str) else partitions
    check_layout(rows, board)
    by_name = {row['name']: row for row in rows}
    slot = by_name['ota_0']
    bootloader_bytes = check_image(merged[board.bootloader_offset:board.table_offset], board, 'bootloader')
    table = merged[board.table_offset:board.table_offset + TABLE_BYTES]
    if parse_partition_table(table) != rows:
        raise Failure('partition table in the image differs from firmware/partitions.csv')
    if len(merged) <= slot['offset']:
        raise Failure(f'app: no image at {slot["offset"]:#x}, the start of ota_0')
    app = merged[slot['offset']:]
    app_bytes = check_image(app, board, 'app', slot['size'])
    if app_bytes != len(app):
        raise Failure('app: bytes follow the image')
    blank = [('before the bootloader', 0, board.bootloader_offset),
             ('after the bootloader', board.bootloader_offset + bootloader_bytes, board.table_offset),
             ('after the partition table', board.table_offset + TABLE_BYTES, board.table_offset + SECTOR)]
    blank += [(row['name'], row['offset'], row['offset'] + row['size']) for row in rows if row['offset'] < slot['offset']]
    blank.append(('unallocated space before ota_0', max(end for _, _, end in blank), slot['offset']))
    for name, start, end in blank:
        if merged[start:end].strip(b'\xff'):
            raise Failure(f'the image holds bytes in {name} ({start:#x}..{end:#x}), which must be blank')
    return dict(bootloader=dict(offset=board.bootloader_offset, bytes=bootloader_bytes),
                partition_table=dict(offset=board.table_offset, bytes=TABLE_BYTES), partitions=rows,
                app=dict(offset=slot['offset'], bytes=app_bytes, slot_bytes=slot['size'], **app_description(app)),
                flash=dict(mode=board.flash_mode, frequency=board.flash_frequency, size_bytes=board.flash_bytes))


def check_sdkconfig(text, board):
    megabytes = board.flash_bytes >> 20
    for line in [f'CONFIG_ESPTOOLPY_FLASHMODE="{board.flash_mode}"', f'CONFIG_ESPTOOLPY_FLASHFREQ="{board.flash_frequency}"',
                 f'CONFIG_ESPTOOLPY_FLASHSIZE="{megabytes}MB"', 'CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y']:
        if line not in text.splitlines():
            raise Failure(f'generated sdkconfig lacks {line}')


def otadata_state(region):
    """How the pinned bootloader reads an otadata partition (bootloader_utility.c, bootloader_common.c): 'blank' boots
    ota_0 and writes the first record; 'valid' has a record whose CRC matches; 'invalid' is neither, which the
    bootloader reports as an error before it falls back to ota_0 without recording anything."""
    if not region.strip(b'\xff'):
        return 'blank'
    for start in (0, SECTOR):
        sequence = region[start:start + 4]
        if sequence != b'\xff' * 4 and zlib.crc32(sequence, 0xFFFFFFFF) == int.from_bytes(region[start + 28:start + 32], 'little'):
            return 'valid'
    return 'invalid'


def write_ranges(parts):
    """The flash a serial flasher erases and writes for (offset, bytes) parts: whole 4096-byte sectors."""
    return [[offset // SECTOR * SECTOR, -(-(offset + len(data)) // SECTOR) * SECTOR] for offset, data in parts]


def write_parts(flash, parts):
    """Applies parts to a flash image the way a serial flasher does: erase the covering sectors, then write."""
    for (offset, data), (start, end) in zip(parts, write_ranges(parts)):
        if end > len(flash):
            raise Failure(f'a part ends at {end:#x}, past the flash')
        flash[start:end] = b'\xff' * (end - start)
        flash[offset:offset + len(data)] = data


def check_writes(ranges, partitions, keep):
    for index, (start, end) in enumerate(ranges):
        for row in partitions:
            if row['name'] in keep and start < row['offset'] + row['size'] and row['offset'] < end:
                raise Failure(f'a part would write {start:#x}..{end:#x}, inside {row["name"]}, which an install must keep')
        if any(start < other_end and other_start < end for other_start, other_end in ranges[:index]):
            raise Failure(f'two parts both write {start:#x}..{end:#x}')


# --- clean source and build ------------------------------------------------------------------------------------------

def git(repo, *args, binary=False):
    result = subprocess.run(['git', '-C', str(repo), *args], capture_output=True)
    if result.returncode:
        raise Failure(f'git {args[0]} failed in {repo}: {result.stderr.decode(errors="replace").strip()[:200]}')
    return result.stdout if binary else result.stdout.decode()


def bundle_files(bundle, revision):
    """The files inside a source bundle, after checking it is the archive of `revision`."""
    try:
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(bundle))) as archive:
            recorded = archive.pax_headers.get('comment')
            prefix = f'linecast-source-{revision[:12]}/'
            if recorded != revision:
                raise Failure(f'source bundle is the archive of revision {recorded}, not {revision}')
            files = {member.name.removeprefix(prefix): archive.extractfile(member).read() for member in archive.getmembers()
                     if member.isfile() and member.name.startswith(prefix)}
    except (OSError, EOFError, tarfile.TarError):
        raise Failure('source bundle: not a gzip-compressed tar archive') from None
    for name in BUNDLE_FILES:
        if name not in files:
            raise Failure(f'source bundle lacks {name}')
    private = [name for name in files if is_private(name)]
    if private:
        raise Failure(f'source bundle holds private files: {", ".join(private[:3])}')
    return files


def export_source(repo, work):
    """Exports HEAD of a clean repository into work/src, with the committed public config as firmware/cfg.toml.
    Nothing is read from the working tree, so a workstation's private cfg.toml cannot reach the build."""
    repo, work = Path(repo).resolve(), Path(work).resolve()
    existing = next(path for path in [work, *work.parents] if path.is_dir())
    if subprocess.run(['git', '-C', str(existing), 'rev-parse', '--show-toplevel'], capture_output=True).returncode == 0:
        raise Failure(f'the build directory {work} is inside a Git repository; toml-cfg and Git would look upwards from it')
    if work.exists() and any(work.iterdir()):
        raise Failure(f'the build directory {work} is not empty')
    changed = git(repo, 'status', '--porcelain=v1', '--untracked-files=all').splitlines()
    if changed:
        raise Failure(f'the source has uncommitted changes, so HEAD is not what you see: {", ".join(line[3:] for line in changed[:5])}')
    revision = git(repo, 'rev-parse', 'HEAD').strip()
    private = [name for name in git(repo, 'ls-tree', '-r', '--name-only', '-z', 'HEAD').split('\0') if is_private(name)]
    if private:
        raise Failure(f'the revision holds private files that must never be published: {", ".join(private[:3])}')
    prefix = f'linecast-source-{revision[:12]}/'
    archive = git(repo, 'archive', '--format=tar', f'--prefix={prefix}', revision, binary=True)
    bundle = gzip.compress(archive, 9, mtime=0)
    if PUBLIC_CONFIG not in git(repo, 'ls-tree', '-r', '--name-only', '-z', 'HEAD', '--', PUBLIC_CONFIG).split('\0'):
        raise Failure(f'the revision has no {PUBLIC_CONFIG}; a public image is built from that file only')
    files = bundle_files(bundle, revision)
    root = work / 'src'
    root.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(archive)) as source:
        members = []
        for member in source.getmembers():
            if member.name.startswith(prefix) and member.name != prefix:
                member.name = member.name.removeprefix(prefix)
                members.append(member)
        source.extractall(root, members=members, filter='data')
    public = files[PUBLIC_CONFIG].decode()
    config = read_public_config(public, files['firmware/src/config.rs'].decode())
    (root / 'firmware/cfg.toml').write_text(public)
    version = tomllib.loads((root / 'firmware/Cargo.toml').read_text())['package']['version']
    return Export(revision=revision, version=version, root=root, bundle=bundle, public_config=config,
                  files={name: sha256(content) for name, content in files.items()})


def check_export_unchanged(export):
    """After a build: every exported file still has its committed bytes, and cfg.toml is still the public config."""
    for name, digest in export.files.items():
        path = export.root / name
        if not path.is_file() or sha256(path.read_bytes()) != digest:
            raise Failure(f'the build changed {name}; the image no longer matches the source bundle')
    if sha256((export.root / 'firmware/cfg.toml').read_bytes()) != export.public_config['sha256']:
        raise Failure(f'firmware/cfg.toml in the build directory is not {PUBLIC_CONFIG}')


def build_environment(environment, sdk_cache, virtualenv=sys.prefix if sys.prefix != sys.base_prefix else None):
    """The environment of the firmware build: an allowlist, so no token or target directory leaks in from the caller.
    The ESP-IDF tools live in their own cache, never in a checkout's .embuild. Personal Git settings are left out:
    with a url.insteadOf rewrite, embuild sees another remote on the cached ESP-IDF, deletes it and clones it again."""
    kept = {name: environment[name] for name in BUILD_ENVIRONMENT if name in environment}
    if virtualenv and 'PATH' in kept:
        # uv puts this script's virtualenv first on PATH; ESP-IDF's installer refuses to create its own from inside one.
        kept['PATH'] = os.pathsep.join(entry for entry in kept['PATH'].split(os.pathsep) if entry != os.path.join(virtualenv, 'bin'))
    return {**kept,
            'ESP_IDF_TOOLS_INSTALL_DIR': f'custom:{sdk_cache}', 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_CONFIG_NOSYSTEM': '1',
            'GIT_TERMINAL_PROMPT': '0'}


def run(command, cwd, environment, log):
    with open(log, 'ab') as file:
        file.write(f'$ {" ".join(map(str, command))}\n'.encode())
        file.flush()
        try:
            code = subprocess.run(command, cwd=cwd, env=environment, stdout=file, stderr=subprocess.STDOUT).returncode
        except FileNotFoundError:
            raise Failure(f'{command[0]} is not on PATH (run through scripts/package-web-installer, which loads the mise tools)') from None
    if code:
        raise Failure(f'{command[0]} {command[1]} failed with exit {code}; full log: {log}')


def tool_output(command, cwd, environment):
    try:
        result = subprocess.run(command, cwd=cwd, env=environment, capture_output=True, text=True)
    except FileNotFoundError:
        raise Failure(f'{command[0]} is not on PATH (run through scripts/package-web-installer, which loads the mise tools)') from None
    if result.returncode:
        raise Failure(f'{" ".join(command)} failed: {result.stderr.strip()[:200]}')
    return result.stdout


def tool_versions(export, environment):
    """The versions that built the image. espflash must be the one mise.toml pins: it writes both image headers."""
    firmware = export.root / 'firmware'
    pin = re.search(r'"github:esp-rs/espflash"\s*=\s*"([^"]+)"', (export.root / 'mise.toml').read_text())
    espflash = tool_output(['espflash', '--version'], firmware, environment).strip()
    if not pin or espflash != f'espflash {pin.group(1)}':
        raise Failure(f'{espflash} is on PATH, but mise.toml pins {pin.group(1) if pin else "no version"}')
    idf = re.search(r'ESP_IDF_VERSION\s*=\s*"([^"]+)"', (firmware / '.cargo/config.toml').read_text())
    return dict(espflash=espflash, cargo=tool_output(['cargo', '+esp', '--version'], firmware, environment).strip(),
                rustc=tool_output(['rustc', '+esp', '--version'], firmware, environment).strip(), esp_idf=idf.group(1) if idf else 'unknown')


def build_outputs(export, board):
    out = export.root / 'firmware/target' / board.target / 'release'
    sdkconfigs = sorted(out.glob('build/esp-idf-sys-*/out/sdkconfig'))
    outputs = BuildOutputs(elf=out / 'esp-shazam', bootloader=out / 'bootloader.bin', sdkconfig=sdkconfigs[0] if sdkconfigs else out / 'sdkconfig')
    for path in [outputs.elf, outputs.bootloader]:
        if not path.is_file():
            raise Failure(f'the build left no {path.name} at {path}')
    if len(sdkconfigs) != 1:
        raise Failure(f'expected one generated sdkconfig under {out}/build, found {len(sdkconfigs)}')
    return outputs


def make_images(export, board, outputs, work, environment, log):
    """The merged first-install image and the app image, from espflash save-image. --bootloader names the ESP-IDF
    bootloader the build made; --flash-freq must match sdkconfig, because espflash writes it into both headers."""
    megabytes = board.flash_bytes >> 20
    common = ['espflash', 'save-image', '--skip-update-check', '--chip', board.espflash_chip, '--flash-size', f'{megabytes}mb',
              '--flash-freq', f'{board.flash_frequency}hz', '--bootloader', str(outputs.bootloader),
              '--partition-table', str(export.root / 'firmware/partitions.csv')]
    merged, app = work / 'merged.bin', work / 'app.bin'
    run([*common, '--merge', '--skip-padding', str(outputs.elf), str(merged)], export.root / 'firmware', environment, log)
    run([*common, str(outputs.elf), str(app)], export.root / 'firmware', environment, log)
    return merged.read_bytes(), app.read_bytes()


def dependency_inventory(lock_text, metadata):
    """Every package `cargo metadata` resolves for the firmware, with its licence and its checksum from Cargo.lock.
    The lock also holds optional host-only crates (loom and its tree) that the firmware never compiles; they are left out."""
    locked = {(package['name'], package['version']): package for package in tomllib.loads(lock_text)['package']}
    rows = []
    for package in sorted(metadata['packages'], key=lambda package: (package['name'], package['version'])):
        lock = locked.get((package['name'], package['version']))
        if lock is None:
            raise Failure(f'{package["name"]} {package["version"]} is built but not in firmware/Cargo.lock')
        rows.append(dict(name=package['name'], version=package['version'], source=lock.get('source', 'this repository'),
                         checksum=lock.get('checksum'), license=package.get('license')))
    return rows


def build(repo, board_name, out, work, sdk_cache, log=None):
    """Exports HEAD, builds it with the public config, and assembles the candidate. Returns the release record."""
    board, out, work = board_for(board_name), Path(out), Path(work)
    if out.exists():
        raise Failure(f'{out} exists; a candidate is written once, to a new directory')
    export = export_source(repo, work)
    log = Path(log or work / 'build.log')
    environment = build_environment(os.environ, sdk_cache)
    firmware = export.root / 'firmware'
    tools = tool_versions(export, environment)
    run(['cargo', '+esp', 'build', '--release', '--locked'], firmware, environment, log)
    check_export_unchanged(export)
    outputs = build_outputs(export, board)
    merged, app = make_images(export, board, outputs, work, environment, log)
    if app_description(app)['elf_sha256'] != sha256(outputs.elf.read_bytes()):
        raise Failure('the app image does not name the ELF the build produced')
    metadata = json.loads(tool_output(['cargo', '+esp', 'metadata', '--format-version', '1', '--locked'], firmware, environment))
    check_export_unchanged(export)
    assemble(Inputs(board=board.id, version=export.version, revision=export.revision, merged=merged, app_image=app,
                    partitions_csv=(firmware / 'partitions.csv').read_text(), sdkconfig=outputs.sdkconfig.read_text(),
                    public_config=export.public_config, source_bundle=export.bundle,
                    dependencies=dependency_inventory((firmware / 'Cargo.lock').read_text(), metadata),
                    decisions=read_decisions((export.root / DECISIONS).read_text()), tools=tools), out)
    return verify_release(out)


# --- candidate -------------------------------------------------------------------------------------------------------

def machine_paths(image):
    """How many strings in a flash image name a home directory of the machine that built it."""
    return len(re.findall(rb'/(?:home|Users)/[^/\x00-\x20]+/', image))


def distribution(dependencies, decisions, home_paths):
    """Whether the bundle may be distributed: every recorded requirement met, the decisions by a person's entry."""
    unlicensed = [f'{row["name"]} {row["version"]}' for row in dependencies if not row.get('license')]
    decided = {entry['requirement'] for entry in decisions}
    requirements = []
    for name, kind, text, source in REQUIREMENTS:
        met, detail = True, 'checked from the release bytes'
        if name == 'dependency-inventory' and (unlicensed or not dependencies):
            met, detail = False, 'no licence recorded for: ' + (', '.join(unlicensed) or 'any crate; the inventory is empty')
        if kind == 'decision':
            met = name in decided
            detail = f'decided in {DECISIONS}' if met else f'needs a decision recorded in {DECISIONS}'
        if name == 'build-machine-paths':
            met = met or not home_paths
            detail = f'{home_paths} strings in the images name a home directory of the build machine' + ('' if home_paths else '; nothing to decide')
        requirements.append(dict(id=name, kind=kind, text=text, source=source, status='met' if met else 'open', detail=detail))
    return dict(distributable=all(entry['status'] == 'met' for entry in requirements), requirements=requirements, decisions=decisions)


def manifest_for(release):
    """The ESP Web Tools manifest: one build for one chip family, parts by relative path. The name is the firmware
    name the board reports over Improv Serial, which is how the client tells an update from a new installation."""
    return dict(name=release['product'], version=release['version'], new_install_prompt_erase=release['install']['new_install_prompt_erase'],
                builds=[dict(chipFamily=release['chip_family'], parts=release['install']['parts'])])


def assemble(inputs, out):
    """Writes an unpublished candidate directory from checked inputs, then verifies it as a reader would."""
    board, out = board_for(inputs.board), Path(out)
    if out.exists():
        raise Failure(f'{out} exists; a candidate is written once, to a new directory')
    layout = inspect_merged(inputs.merged, board, inputs.partitions_csv)
    check_sdkconfig(inputs.sdkconfig, board)
    by_name = {row['name']: row for row in layout['partitions']}
    app = inputs.merged[layout['app']['offset']:]
    if inputs.app_image != app:
        raise Failure('the app image differs from the app inside the merged image')
    source = bundle_files(inputs.source_bundle, inputs.revision)
    if sha256(source[PUBLIC_CONFIG]) != inputs.public_config['sha256']:
        raise Failure(f'the image was not configured from the {PUBLIC_CONFIG} inside the source bundle')
    stem = f'linecast-{board.id}-{inputs.version}'
    flashed = [('bootloader', f'{stem}-bootloader.bin', layout['bootloader']['offset'],
                inputs.merged[layout['bootloader']['offset']:layout['bootloader']['offset'] + layout['bootloader']['bytes']]),
               ('partition-table', f'{stem}-partitions.bin', layout['partition_table']['offset'],
                inputs.merged[layout['partition_table']['offset']:layout['partition_table']['offset'] + TABLE_BYTES]),
               # Blank OTA metadata: the bootloader then boots ota_0 and writes the first record itself (Kata 71b3).
               ('ota-metadata', f'{stem}-otadata.bin', by_name['otadata']['offset'], b'\xff' * by_name['otadata']['size']),
               ('app', f'{stem}-app.bin', layout['app']['offset'], app)]
    files = {name: (role, data, offset) for role, name, offset, data in flashed}
    files[f'{stem}-full.bin'] = ('full-image', inputs.merged, 0)
    files[f'linecast-{inputs.version}-source.tar.gz'] = ('source', inputs.source_bundle, None)
    for name, (path, role) in LICENSE_FILES.items():
        files[path] = (role, source[name], None)
    files['licenses/third-party.json'] = ('dependency-inventory', json_bytes(inputs.dependencies), None)
    parts = [(offset, data) for _, _, offset, data in flashed]
    release = dict(
        schema='linecast-release/1', product=PRODUCT, version=inputs.version, board=board.id, board_name=board.name,
        chip_family=board.chip_family, source_revision=inputs.revision,
        created=datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
        firmware=dict(project=layout['app']['project'], app_version=layout['app']['app_version'], idf_version=layout['app']['idf_version'],
                      elf_sha256=layout['app']['elf_sha256'], app_bytes=layout['app']['bytes'], slot_bytes=layout['app']['slot_bytes'],
                      slot_used_percent=round(100 * layout['app']['bytes'] / layout['app']['slot_bytes'], 2)),
        flash=layout['flash'], partitions=layout['partitions'],
        install=dict(manifest='manifest.json', new_install_prompt_erase=True,
                     parts=[dict(path=name, offset=offset) for _, name, offset, _ in flashed], writes=write_ranges(parts),
                     preserves=sorted(board.keep), initialises_ota_metadata=True),
        manual_full_image=dict(path=f'{stem}-full.bin', offset=0, writes=write_ranges([(0, inputs.merged)]), erases_saved_settings=True),
        update=dict(path=f'{stem}-app.bin', writes_ota_metadata=False,
                    how='POST the file to /api/ota with the board\'s own update token (scripts/ota-push). The board writes its '
                        'inactive slot and its own metadata; the file holds the app image only.'),
        public_config={key: inputs.public_config[key] for key in ('path', 'sha256', 'values')},
        release_notes=inputs.public_config['release_notes'], tools=inputs.tools,
        distribution=distribution(inputs.dependencies, inputs.decisions, machine_paths(inputs.merged)))
    files['manifest.json'] = ('manifest', json_bytes(manifest_for(release)), None)
    release['artifacts'] = [dict(path=safe_path(name), role=role, bytes=len(data), sha256=sha256(data),
                                 **({} if offset is None else dict(flash_offset=offset)))
                            for name, (role, data, offset) in sorted(files.items())]
    checked(release, 'release', 'release.json')
    out.parent.mkdir(parents=True, exist_ok=True)
    partial = Path(tempfile.mkdtemp(prefix=f'.{out.name}.partial.', dir=out.parent))
    try:
        for name, (_, data, _) in files.items():
            (partial / name).parent.mkdir(parents=True, exist_ok=True)
            (partial / name).write_bytes(data)
        (partial / 'release.json').write_bytes(json_bytes(release))
        verify_release(partial)
        partial.chmod(0o755)
        os.rename(partial, out)
    finally:
        shutil.rmtree(partial, ignore_errors=True)
    return release


def verify_release(directory, published=False):
    """Checks a candidate or published version directory against its own release.json, from the bytes on disk:
    every file listed and hashed, images re-inspected at their offsets, the manifest, the source bundle and the
    distribution status. Returns the release record. A published directory also holds acceptance.json."""
    directory = Path(directory)
    release = checked(read_json(directory / 'release.json', 'release record'), 'release', f'{directory}/release.json')
    board = board_for(release['board'])
    listed = {artifact['path']: artifact for artifact in release['artifacts']}
    present = {str(path.relative_to(directory)) for path in directory.rglob('*') if path.is_file()}
    for name in sorted(set(listed) - present):
        raise Failure(f'{name}: listed in release.json but missing from {directory}')
    if published and 'acceptance.json' not in present:
        raise Failure(f'acceptance.json: a published version holds its acceptance receipt, {directory} does not')
    for name in sorted(present - set(listed) - {'release.json'} - ({'acceptance.json'} if published else set())):
        raise Failure(f'{name}: in {directory} but not listed in release.json')
    content = {}
    for name, artifact in listed.items():
        content[name] = (directory / name).read_bytes()
        if (len(content[name]), sha256(content[name])) != (artifact['bytes'], artifact['sha256']):
            raise Failure(f'{name}: SHA-256 or size does not match release.json (a stale or changed file)')
    by_role = {}
    for artifact in release['artifacts']:
        by_role.setdefault(artifact['role'], []).append(artifact)
    for role in ['bootloader', 'partition-table', 'ota-metadata', 'app', 'full-image', 'manifest', 'source', 'dependency-inventory', 'notice']:
        if len(by_role.get(role, [])) != 1:
            raise Failure(f'release.json: needs exactly one {role} artifact')
    one = lambda role: by_role[role][0]
    full = content[one('full-image')['path']]
    layout = inspect_merged(full, board, release['partitions'])
    by_name = {row['name']: row for row in release['partitions']}
    expected = [('bootloader', layout['bootloader']['offset'], layout['bootloader']['bytes']),
                ('partition-table', layout['partition_table']['offset'], TABLE_BYTES),
                ('ota-metadata', by_name['otadata']['offset'], by_name['otadata']['size']),
                ('app', layout['app']['offset'], layout['app']['bytes'])]
    parts = []
    for role, offset, size in expected:
        artifact = one(role)
        if artifact.get('flash_offset') != offset or content[artifact['path']] != full[offset:offset + size]:
            raise Failure(f'{artifact["path"]}: not the {role} bytes at {offset:#x} of the full image')
        parts.append(dict(path=artifact['path'], offset=offset))
    install = release['install']
    writes = write_ranges([(part['offset'], content[part['path']]) for part in parts])
    if install['parts'] != parts or install['writes'] != writes or sorted(install['preserves']) != sorted(board.keep):
        raise Failure('release.json: install parts, writes or preserved partitions do not match the artifacts')
    check_writes(writes, release['partitions'], board.keep)
    # The claim the record makes, run on a flash where every byte is in use: metadata blank, kept partitions untouched.
    flash = bytearray(b'\xa5' * board.flash_bytes)
    write_parts(flash, [(part['offset'], content[part['path']]) for part in parts])
    metadata = by_name['otadata']
    if otadata_state(flash[metadata['offset']:metadata['offset'] + metadata['size']]) != 'blank':
        raise Failure('a first install would not leave blank OTA metadata')
    for name in board.keep:
        row = by_name[name]
        if flash[row['offset']:row['offset'] + row['size']].strip(b'\xa5'):
            raise Failure(f'a first install would write inside {name}')
    manifest_path = safe_path(install['manifest'])
    try:
        manifest = json.loads(content[manifest_path])
    except (KeyError, ValueError):
        raise Failure(f'{manifest_path}: not a listed JSON manifest') from None
    for build_entry in manifest.get('builds', []) if isinstance(manifest, dict) else []:
        for part in build_entry.get('parts', []):
            safe_path(part.get('path'))
    if manifest != manifest_for(release):
        raise Failure(f'{manifest_path}: does not match release.json (name, version, chip family, erase prompt or parts)')
    firmware = release['firmware']
    facts = dict(layout['app'], app_bytes=layout['app']['bytes'])
    if any(firmware[key] != facts[key] for key in ('project', 'app_version', 'idf_version', 'elf_sha256', 'app_bytes', 'slot_bytes')) \
            or release['flash'] != layout['flash'] or release['update']['path'] != one('app')['path'] \
            or release['manual_full_image']['path'] != one('full-image')['path'] or release['chip_family'] != board.chip_family:
        raise Failure('release.json: firmware, flash or update facts do not match the images')
    source = bundle_files(content[one('source')['path']], release['source_revision'])
    for name, (path, _) in LICENSE_FILES.items():
        if content.get(path) != source[name]:
            raise Failure(f'{path}: missing or not the {name} of the source bundle')
    config = read_public_config(source[PUBLIC_CONFIG].decode(), source['firmware/src/config.rs'].decode())
    if {key: config[key] for key in ('path', 'sha256', 'values')} != release['public_config'] or config['release_notes'] != release['release_notes']:
        raise Failure('release.json: public config or release notes differ from the source bundle')
    try:
        dependencies = json.loads(content[one('dependency-inventory')['path']])
    except ValueError:
        raise Failure('licenses/third-party.json: not JSON') from None
    if distribution(dependencies, release['distribution']['decisions'], machine_paths(full)) != release['distribution']:
        raise Failure('release.json: the distributable status does not follow from its requirements and decisions')
    return release


# --- activation ------------------------------------------------------------------------------------------------------

def read_catalog(path):
    """A catalog whose entries point only into their own version directory and whose release record is on disk."""
    path = Path(path)
    catalog = checked(read_json(path, 'catalog'), 'catalog', f'catalog {path}')
    for board, entry in catalog['boards'].items():
        base = f'{board}/{entry["version"]}/'
        paths = [entry['manifest'], entry['release'], entry['acceptance']['path'], *(artifact['path'] for artifact in entry['artifacts'])]
        if not all(name.startswith(base) for name in paths):
            raise Failure(f'catalog {path}: {board} mixes paths from outside {base}')
        release = path.parent / entry['release']
        if not release.is_file() or sha256(release.read_bytes()) != entry['release_sha256']:
            raise Failure(f'catalog {path}: {entry["release"]} is missing or is not the listed release')
    return catalog


def read_acceptance(path, release, release_bytes):
    """The hardware acceptance receipt for exactly these release bytes, or a Failure saying what it lacks."""
    label = 'acceptance receipt'
    receipt = checked(read_json(path, label), 'acceptance', label)
    facts = dict(board=release['board'], version=release['version'], source_revision=release['source_revision'],
                 release_sha256=sha256(release_bytes), installed_elf_sha256=release['firmware']['elf_sha256'])
    for name, value in facts.items():
        if receipt[name] != value:
            raise Failure(f'{label}: {name} does not match the release')
    if receipt['verdict'] != 'accepted':
        raise Failure(f'{label}: verdict is {receipt["verdict"]}')
    verdicts = {}
    for check in receipt['checks']:
        verdicts.setdefault(check['id'], []).append(check['verdict'])
    for name in ACCEPTANCE_CHECKS:
        if name not in verdicts:
            raise Failure(f'{label}: check {name} is missing')
        if verdicts[name] != ['pass']:
            raise Failure(f'{label}: check {name} did not pass exactly once')
    return receipt


def activate(release_dir, acceptance_path, catalog_path):
    """Publishes a verified, distributable, hardware-accepted release beside the catalog as an immutable version
    directory, then points the catalog at it. The catalog is replaced last and in one step."""
    release_dir, catalog_path = Path(release_dir), Path(catalog_path)
    release = verify_release(release_dir)
    if not release['distribution']['distributable']:
        still_open = [entry['id'] for entry in release['distribution']['requirements'] if entry['status'] != 'met']
        raise Failure(f'the release is not distributable; open requirements: {", ".join(still_open)}')
    release_bytes = (release_dir / 'release.json').read_bytes()
    receipt = read_acceptance(acceptance_path, release, release_bytes)
    receipt_bytes = Path(acceptance_path).read_bytes()
    catalog = read_catalog(catalog_path) if catalog_path.exists() else dict(schema='linecast-catalog/1', product=PRODUCT, boards={})
    board, base = release['board'], f'{release["board"]}/{release["version"]}'
    version_dir = catalog_path.parent / base
    if version_dir.exists():
        verify_release(version_dir, published=True)
        if (version_dir / 'release.json').read_bytes() != release_bytes or (version_dir / 'acceptance.json').read_bytes() != receipt_bytes:
            raise Failure(f'{base} is already published with other bytes; a published version never changes (release a new version)')
    else:
        partial = version_dir.with_name(f'.{version_dir.name}.partial')
        shutil.rmtree(partial, ignore_errors=True)
        try:
            for name in ['release.json', *(artifact['path'] for artifact in release['artifacts'])]:
                (partial / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(release_dir / name, partial / name)
            (partial / 'acceptance.json').write_bytes(receipt_bytes)
            verify_release(partial, published=True)
            os.rename(partial, version_dir)
        except BaseException:
            shutil.rmtree(partial, ignore_errors=True)
            raise
    catalog['boards'][board] = dict(
        status='available', version=release['version'], source_revision=release['source_revision'], chip_family=release['chip_family'],
        manifest=f'{base}/{release["install"]["manifest"]}', release=f'{base}/release.json', release_sha256=sha256(release_bytes),
        artifacts=[dict(artifact, path=f'{base}/{artifact["path"]}') for artifact in release['artifacts']],
        acceptance=dict(path=f'{base}/acceptance.json', sha256=sha256(receipt_bytes), accepted_by=receipt['accepted_by'], date=receipt['date'],
                        evidence=sorted({check['evidence'] for check in receipt['checks']})))
    checked(catalog, 'catalog', 'catalog')
    partial = catalog_path.with_name(f'.{catalog_path.name}.partial')
    with open(partial, 'wb') as file:
        file.write(json_bytes(catalog))
        file.flush()
        os.fsync(file.fileno())
    os.replace(partial, catalog_path)
    read_catalog(catalog_path)
    return catalog


# --- command line ----------------------------------------------------------------------------------------------------

def summary(release, directory):
    status = release['distribution']
    lines = [f'{release["product"]} {release["version"]} for {release["board"]} ({release["chip_family"]}), revision {release["source_revision"]}',
             f'directory: {directory}',
             f'app: {release["firmware"]["app_bytes"]} of {release["firmware"]["slot_bytes"]} bytes ({release["firmware"]["slot_used_percent"]} %), '
             f'ELF {release["firmware"]["elf_sha256"]}',
             'first install writes: ' + ', '.join(f'{start:#x}..{end:#x}' for start, end in release['install']['writes'])
             + f'; keeps {", ".join(release["install"]["preserves"])}',
             f'distributable: {"yes" if status["distributable"] else "NO"}']
    lines += [f'  open: {entry["id"]}: {entry["detail"]}' for entry in status['requirements'] if entry['status'] != 'met']
    return '\n'.join(lines)


def main(arguments=None):
    parser = argparse.ArgumentParser(prog='scripts/package-web-installer', description=(
        'Builds, checks and activates public Linecast releases. Never contacts a board. See docs/web-installer-release.md.'))
    commands = parser.add_subparsers(dest='command', required=True)
    cache = Path.home() / '.cache/esp-release'
    build_command = commands.add_parser('build', help='build HEAD from a clean export with the public config; write an unpublished candidate')
    build_command.add_argument('--board', required=True, choices=sorted(BOARDS))
    build_command.add_argument('--out', required=True, type=Path, help='new candidate directory')
    build_command.add_argument('--source', type=Path, default=REPO, help='clean Git checkout whose HEAD is released (default: this one)')
    build_command.add_argument('--work', type=Path, help=f'new build directory outside any repository (default: a new one under {cache})')
    build_command.add_argument('--sdk-cache', type=Path, default=cache / 'espressif', help='ESP-IDF and its tools (default: %(default)s)')
    verify_command = commands.add_parser('verify', help='check a candidate or published version against its release.json')
    verify_command.add_argument('--release', required=True, type=Path)
    verify_command.add_argument('--published', action='store_true', help='the directory is a published version, with acceptance.json')
    activate_command = commands.add_parser('activate', help='publish an accepted release beside the catalog, then list it')
    activate_command.add_argument('--release', required=True, type=Path, help='candidate directory')
    activate_command.add_argument('--acceptance', required=True, type=Path, help='hardware acceptance receipt (linecast-acceptance/1)')
    activate_command.add_argument('--catalog', required=True, type=Path, help='catalog.json; versions are published beside it')
    options = parser.parse_args(arguments)
    try:
        if options.command == 'build':
            work = options.work
            if work is None:
                cache.mkdir(parents=True, exist_ok=True)
                work = Path(tempfile.mkdtemp(prefix='build.', dir=cache))
            print(f'building in {work} (log: {work}/build.log); this takes several minutes', file=sys.stderr)
            print(summary(build(options.source, options.board, options.out, work, options.sdk_cache), options.out))
        elif options.command == 'verify':
            print(summary(verify_release(options.release, options.published), options.release))
        else:
            catalog = activate(options.release, options.acceptance, options.catalog)
            entry = catalog['boards'][verify_release(options.release)['board']]
            print(f'catalog {options.catalog} now lists {entry["manifest"]}')
    except Failure as error:
        print(f'FAIL  {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
