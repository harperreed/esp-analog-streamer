# ABOUTME: Checks the public release packager on the host: image headers and offsets in real bootloader, partition and app bytes,
# ABOUTME: the first-install flash writes, public config, source bundle, immutable publishing and activation. Never contacts a board.
import gzip
import hashlib
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import unittest.mock
import zlib
from pathlib import Path

import package_web_installer as pwi

SCRIPTS = Path(__file__).resolve().parent
REPO = SCRIPTS.parent
FIXTURES = SCRIPTS / 'fixtures' / 'web-installer'


def write_fixtures(candidate):
    """Refreshes the fixtures from a real candidate: `python3 scripts/test_package_web_installer.py --write-fixtures DIR`."""
    release = json.loads((Path(candidate) / 'release.json').read_text())
    files = {a['role']: (Path(candidate) / a['path']).read_bytes() for a in release['artifacts']}
    parts = {'bootloader.bin': files['bootloader'], 'partitions.bin': files['partition-table'], 'app-head.bin': files['app'][:4096]}
    FIXTURES.mkdir(parents=True, exist_ok=True)
    for name, content in parts.items():
        (FIXTURES / name).write_bytes(content)
    facts = dict(source_revision=release['source_revision'], version=release['version'], elf_sha256=release['firmware']['elf_sha256'],
                 app_bytes=release['firmware']['app_bytes'], espflash=release['tools']['espflash'],
                 public_config_sha256=release['public_config']['sha256'],
                 bootloader_sha256=hashlib.sha256(parts['bootloader.bin']).hexdigest(),
                 partition_table_sha256=hashlib.sha256(parts['partitions.bin']).hexdigest(),
                 app_head_sha256=hashlib.sha256(parts['app-head.bin']).hexdigest())
    (FIXTURES / 'facts.json').write_text(json.dumps(facts, indent=2) + '\n')


if __name__ == '__main__' and sys.argv[1:2] == ['--write-fixtures']:
    write_fixtures(sys.argv[2])
    sys.exit(0)

# Cut from one real public-config build (facts.json names its revision and hashes): the bootloader and the partition
# table exactly as espflash 4.6.0 wrote them into the merged image, and the first 4096 bytes of the app image.
BOOTLOADER = (FIXTURES / 'bootloader.bin').read_bytes()
TABLE = (FIXTURES / 'partitions.bin').read_bytes()
APP_HEAD = (FIXTURES / 'app-head.bin').read_bytes()
FACTS = json.loads((FIXTURES / 'facts.json').read_text())
A1S = pwi.BOARDS['a1s']
CSV = (REPO / 'firmware/partitions.csv').read_text()
PUBLIC_CFG = (REPO / 'firmware/cfg.public.toml').read_text()
CONFIG_RS = (REPO / 'firmware/src/config.rs').read_text()
SDKCONFIG = 'CONFIG_ESPTOOLPY_FLASHMODE="dio"\nCONFIG_ESPTOOLPY_FLASHFREQ="80m"\nCONFIG_ESPTOOLPY_FLASHSIZE="4MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
HUMAN = ['relink-recipient-rebuild', 'license-compatibility', 'sdk-and-dependency-sources', 'source-bundle-contents']
DECIDED = [dict(requirement=name, decision='accepted', decided_by='Test Person', date='2026-11-30', reference='docs/decision.md')
           for name in HUMAN]


def seal(header_and_segments):
    """Adds the checksum byte and the SHA-256 that end an ESP image."""
    body = bytearray(header_and_segments)
    checksum = 0xEF
    offset = 24
    for _ in range(body[1]):
        length = int.from_bytes(body[offset + 4:offset + 8], 'little')
        for byte in body[offset + 8:offset + 8 + length]:
            checksum ^= byte
        offset += 8 + length
    body += bytes(15 - len(body) % 16) + bytes([checksum])
    return bytes(body) + hashlib.sha256(body).digest()


def reduced_app(data_bytes=0x400, chip=None, flash_byte=None):
    """A complete, valid app image reduced from the real one: its header and the start of its first segment (which
    holds the real app descriptor), with the segment count set to one. A whole real image is 1.3 MB."""
    header = bytearray(APP_HEAD[:24])
    header[1] = 1
    header[23] = 1
    if chip is not None:
        header[12:14] = chip.to_bytes(2, 'little')
    if flash_byte is not None:
        header[3] = flash_byte
    data = (APP_HEAD[32:] * (data_bytes // len(APP_HEAD[32:]) + 1))[:data_bytes]
    return seal(bytes(header) + APP_HEAD[24:28] + len(data).to_bytes(4, 'little') + data)


def merged(app=None, bootloader=BOOTLOADER, table=TABLE, app_offset=0x20000):
    """A merged flash image laid out as espflash save-image --merge --skip-padding lays it out."""
    image = bytearray(b'\xff' * app_offset)
    image[0x1000:0x1000 + len(bootloader)] = bootloader
    image[0x8000:0x8000 + len(table)] = table
    return bytes(image) + (reduced_app() if app is None else app)


def ota_record(sequence, state):
    head = struct.pack('<I', sequence)
    return head + b'\xff' * 20 + struct.pack('<II', state, zlib.crc32(head, 0xFFFFFFFF))


def git(root, *args):
    return subprocess.run(['git', '-C', str(root), *args], check=True, capture_output=True, text=True).stdout


def make_repo(root, extra=None, without=()):
    """A small real Git repository holding the files a release reads, copied from this checkout."""
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(['git', 'init', '-q', str(root)], check=True)
    git(root, 'config', 'user.email', 'test@example.invalid')
    git(root, 'config', 'user.name', 'Packager test')
    files = {name: (REPO / name).read_bytes() for name in [
        'LICENSE', 'mise.toml', 'mp3/vendor/shine/COPYING', 'mp3/vendor/shine/UPSTREAM.md', 'firmware/cfg.public.toml', 'firmware/cfg.toml.example',
        'firmware/src/config.rs', 'firmware/Cargo.toml', 'firmware/Cargo.lock', 'firmware/partitions.csv',
        'firmware/.cargo/config.toml', 'installer/releases/distribution-decisions.json']}
    files['.gitignore'] = b'firmware/cfg.toml\nfirmware/target/\n'
    files.update(extra or {})
    for name, content in files.items():
        if name in without:
            continue
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        git(root, 'add', '-f', name)
    git(root, 'commit', '-qm', 'release')
    return root


class Base(unittest.TestCase):
    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def repo(self, **options):
        root = self.temp / 'repo'
        return root if root.exists() and not options else make_repo(root, **options)

    def inputs(self, repo=None, **changes):
        export = pwi.export_source(repo or self.repo(), self.temp / f'work{len(list(self.temp.iterdir()))}')
        values = dict(board='a1s', version=export.version, revision=export.revision, merged=merged(), app_image=reduced_app(),
                      partitions_csv=CSV, sdkconfig=SDKCONFIG, public_config=export.public_config,
                      source_bundle=export.bundle, dependencies=[dict(name='anyhow', version='1.0.0', license='MIT OR Apache-2.0',
                                                                      source='registry+https://github.com/rust-lang/crates.io-index', checksum='ab' * 32)],
                      decisions=[], tools=dict(espflash='espflash 4.6.0'))
        values.update(changes)
        return pwi.Inputs(**values)

    def candidate(self, name='candidate', **changes):
        out = self.temp / name
        pwi.assemble(self.inputs(**changes), out)
        return out

    def accept(self, release_dir, **changes):
        release = json.loads((release_dir / 'release.json').read_text())
        receipt = dict(schema='linecast-acceptance/1', board=release['board'], version=release['version'],
                       source_revision=release['source_revision'],
                       release_sha256=hashlib.sha256((release_dir / 'release.json').read_bytes()).hexdigest(),
                       installed_elf_sha256=release['firmware']['elf_sha256'], verdict='accepted', accepted_by='Test Person',
                       date='2026-12-01',
                       checks=[dict(id=name, verdict='pass', evidence='docs/audit-evidence/2026-12-01/web-installer/a1s.md')
                               for name in pwi.ACCEPTANCE_CHECKS])
        receipt.update(changes)
        path = self.temp / f'acceptance{len(list(self.temp.iterdir()))}.json'
        path.write_text(json.dumps(receipt))
        return path


class FixtureTests(unittest.TestCase):
    def test_fixtures_are_the_bytes_the_recorded_build_produced(self):
        self.assertEqual(hashlib.sha256(BOOTLOADER).hexdigest(), FACTS['bootloader_sha256'])
        self.assertEqual(hashlib.sha256(TABLE).hexdigest(), FACTS['partition_table_sha256'])
        self.assertEqual(hashlib.sha256(APP_HEAD).hexdigest(), FACTS['app_head_sha256'])
        self.assertEqual(len(FACTS['source_revision']), 40)


class PathTests(unittest.TestCase):
    def test_plain_relative_paths_pass(self):
        for path in ['manifest.json', 'a1s/0.1.0/linecast-a1s-0.1.0-app.bin', 'licenses/shine-COPYING']:
            self.assertEqual(pwi.safe_path(path), path)

    def test_traversal_absolute_and_external_paths_are_refused(self):
        for path in ['../x.bin', 'a/../../x.bin', '/etc/passwd', 'https://example.com/x.bin', '//example.com/x.bin',
                     'a\\b.bin', 'a//b.bin', './x.bin', '.hidden', 'a/.', '', 'x.bin?y', 'a b.bin', 'file:x.bin', 5, None]:
            with self.subTest(path=path), self.assertRaises(pwi.Failure):
                pwi.safe_path(path)


class PublicConfigTests(unittest.TestCase):
    def test_the_committed_public_config_has_no_token_and_states_every_setting(self):
        config = pwi.read_public_config(PUBLIC_CFG, CONFIG_RS)
        self.assertEqual(config['values']['ota_token'], '')
        self.assertIs(config['values']['shazam_enabled'], False)
        self.assertEqual(set(config['values']), {'pga_gain', 'ota_token', 'shazam_enabled', 'quiet_threshold_dbfs', 'search_interval_secs',
                                                 'slow_search_interval_secs', 'recheck_interval_secs', 'clear_after_misses',
                                                 'clear_after_quiet_secs', 'rate_limit_backoff_secs'})
        self.assertIn('Off in this image', config['release_notes']['song_recognition'])
        self.assertEqual(config['sha256'], hashlib.sha256(PUBLIC_CFG.encode()).hexdigest())

    def test_no_build_setting_can_carry_wifi_credentials(self):
        fields = pwi.config_fields(CONFIG_RS)
        self.assertEqual([name for name in fields if 'wifi' in name or 'ssid' in name or 'pass' in name], [])

    def test_a_token_is_refused_and_never_quoted(self):
        with self.assertRaises(pwi.Failure) as caught:
            pwi.read_public_config(PUBLIC_CFG.replace('ota_token = ""', 'ota_token = "hunter2-token"'), CONFIG_RS)
        self.assertIn('ota_token', str(caught.exception))
        self.assertNotIn('hunter2', str(caught.exception))

    def test_unknown_and_missing_settings_are_refused(self):
        # toml-cfg ignores a key it does not know, so a misspelling would silently build the default.
        with self.assertRaisesRegex(pwi.Failure, 'wifi_ssid'):
            pwi.read_public_config(PUBLIC_CFG.replace('pga_gain = 0', 'pga_gain = 0\nwifi_ssid = "x"'), CONFIG_RS)
        with self.assertRaisesRegex(pwi.Failure, 'pga_gain'):
            pwi.read_public_config(PUBLIC_CFG.replace('pga_gain = 0\n', ''), CONFIG_RS)
        with self.assertRaisesRegex(pwi.Failure, 'song_recognition'):
            pwi.read_public_config(PUBLIC_CFG.split('[release-notes]')[0], CONFIG_RS)

    def test_a_value_toml_cfg_cannot_paste_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'quiet_threshold_dbfs'):
            pwi.read_public_config(PUBLIC_CFG.replace('-60.0', '"a\\\\b"'), CONFIG_RS)


class SourceTests(Base):
    def test_a_clean_repository_exports_its_head_with_the_public_config(self):
        repo = self.repo()
        (repo / 'firmware/cfg.toml').write_text('[esp-shazam-firmware]\nota_token = "PRIVATE-CANARY-TOKEN"\n')
        export = pwi.export_source(repo, self.temp / 'work')
        self.assertEqual(export.revision, git(repo, 'rev-parse', 'HEAD').strip())
        self.assertEqual(export.version, '0.1.0')
        self.assertEqual((export.root / 'firmware/cfg.toml').read_text(), PUBLIC_CFG)
        self.assertEqual(export.public_config['values']['ota_token'], '')
        for path in (self.temp / 'work').rglob('*'):
            if path.is_file():
                self.assertNotIn(b'PRIVATE-CANARY', path.read_bytes(), path)
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(export.bundle))) as bundle:
            self.assertEqual(bundle.pax_headers['comment'], export.revision)
            names = bundle.getnames()
        self.assertIn(f'linecast-source-{export.revision[:12]}/firmware/cfg.public.toml', names)
        self.assertNotIn(f'linecast-source-{export.revision[:12]}/firmware/cfg.toml', names)

    def test_the_bundle_is_the_same_bytes_every_time(self):
        repo = self.repo()
        self.assertEqual(pwi.export_source(repo, self.temp / 'one').bundle, pwi.export_source(repo, self.temp / 'two').bundle)

    def test_a_modified_or_untracked_file_is_refused(self):
        repo = self.repo()
        (repo / 'firmware/partitions.csv').write_text('changed\n')
        with self.assertRaisesRegex(pwi.Failure, 'uncommitted'):
            pwi.export_source(repo, self.temp / 'work')
        git(repo, 'checkout', 'firmware/partitions.csv')
        (repo / 'stray.rs').write_text('fn main() {}\n')
        with self.assertRaisesRegex(pwi.Failure, 'uncommitted'):
            pwi.export_source(repo, self.temp / 'work2')

    def test_a_committed_private_file_is_refused(self):
        for name in ['firmware/cfg.toml', 'test/fixtures/songs/a.wav', 'backups/stock.bin']:
            with self.subTest(name=name):
                repo = make_repo(self.temp / name.replace('/', '-'), extra={name: b'x'})
                with self.assertRaisesRegex(pwi.Failure, 'private'):
                    pwi.export_source(repo, self.temp / ('work-' + name.replace('/', '-')))

    def test_a_build_directory_inside_a_repository_or_in_use_is_refused(self):
        repo = self.repo()
        with self.assertRaisesRegex(pwi.Failure, 'inside a Git repository'):
            pwi.export_source(repo, repo / 'firmware/target/release-build')
        (self.temp / 'used').mkdir()
        (self.temp / 'used/file').write_text('x')
        with self.assertRaisesRegex(pwi.Failure, 'not empty'):
            pwi.export_source(repo, self.temp / 'used')

    def test_a_revision_without_a_public_config_is_refused(self):
        repo = self.repo(without=('firmware/cfg.public.toml',))
        with self.assertRaisesRegex(pwi.Failure, 'cfg.public.toml'):
            pwi.export_source(repo, self.temp / 'work')

    def test_a_build_that_changes_its_sources_or_config_is_caught(self):
        export = pwi.export_source(self.repo(), self.temp / 'work')
        pwi.check_export_unchanged(export)
        (export.root / 'firmware/cfg.toml').write_text(PUBLIC_CFG.replace('ota_token = ""', 'ota_token = "x"'))
        with self.assertRaisesRegex(pwi.Failure, 'firmware/cfg.toml'):
            pwi.check_export_unchanged(export)
        (export.root / 'firmware/cfg.toml').write_text(PUBLIC_CFG)
        (export.root / 'firmware/Cargo.lock').write_text('changed\n')
        with self.assertRaisesRegex(pwi.Failure, 'firmware/Cargo.lock'):
            pwi.check_export_unchanged(export)

    def test_build_outputs_must_all_exist(self):
        export = pwi.export_source(self.repo(), self.temp / 'work')
        out = export.root / 'firmware/target/xtensa-esp32-espidf/release'
        (out / 'build/esp-idf-sys-0123/out').mkdir(parents=True)
        (out / 'esp-shazam').write_bytes(b'\x7fELF')
        (out / 'build/esp-idf-sys-0123/out/sdkconfig').write_text(SDKCONFIG)
        with self.assertRaisesRegex(pwi.Failure, 'bootloader.bin'):
            pwi.build_outputs(export, A1S)
        (out / 'bootloader.bin').write_bytes(BOOTLOADER)
        self.assertEqual(pwi.build_outputs(export, A1S).bootloader, out / 'bootloader.bin')
        (out / 'build/esp-idf-sys-4567/out').mkdir(parents=True)
        (out / 'build/esp-idf-sys-4567/out/sdkconfig').write_text(SDKCONFIG)
        with self.assertRaisesRegex(pwi.Failure, 'sdkconfig'):
            pwi.build_outputs(export, A1S)

    def test_the_build_environment_is_an_allowlist(self):
        environment = pwi.build_environment({'PATH': '/bin', 'HOME': '/home/x', 'OTA_TOKEN': 'secret', 'RUSTUP_TOOLCHAIN': '1.93.0', 'SSH_AUTH_SOCK': '/agent',
                                             'CARGO_TARGET_DIR': '/elsewhere', 'LIBCLANG_PATH': '/clang'}, Path('/cache/sdk'))
        # A personal url.insteadOf makes embuild see another remote, delete the cached ESP-IDF and clone it again.
        self.assertEqual(environment, {'PATH': '/bin', 'HOME': '/home/x', 'LIBCLANG_PATH': '/clang',
                                       'ESP_IDF_TOOLS_INSTALL_DIR': 'custom:/cache/sdk', 'GIT_CONFIG_GLOBAL': '/dev/null',
                                       'GIT_CONFIG_NOSYSTEM': '1', 'GIT_TERMINAL_PROMPT': '0'})

    def test_the_build_does_not_run_inside_the_harness_virtualenv(self):
        # uv puts its virtualenv first on PATH; ESP-IDF's installer refuses to make its Python environment from one.
        environment = pwi.build_environment({'PATH': '/repo/.venv/bin:/tools:/bin'}, Path('/cache/sdk'), virtualenv='/repo/.venv')
        self.assertEqual(environment['PATH'], '/tools:/bin')
        self.assertNotIn(sys.prefix + '/bin', pwi.build_environment(dict(os.environ), Path('/cache/sdk'))['PATH'].split(os.pathsep))

    def test_dependencies_are_the_build_graph_with_lock_checksums(self):
        lock = (REPO / 'firmware/Cargo.lock').read_text()
        version = lambda name: lock.split(f'name = "{name}"\nversion = "')[1].split('"')[0]
        self.assertIn('name = "loom"', lock, 'a host-only optional crate that the lock holds and the firmware never compiles')
        metadata = dict(packages=[dict(name='anyhow', version=version('anyhow'), license='MIT OR Apache-2.0'),
                                  dict(name='esp-idf-sys', version=version('esp-idf-sys'), license=None),
                                  dict(name='esp-shazam-firmware', version='0.1.0', license='GPL-3.0-or-later')])
        rows = pwi.dependency_inventory(lock, metadata)
        self.assertEqual([row['name'] for row in rows], ['anyhow', 'esp-idf-sys', 'esp-shazam-firmware'])
        self.assertEqual(rows[0]['license'], 'MIT OR Apache-2.0')
        self.assertRegex(rows[0]['checksum'], '^[0-9a-f]{64}$')
        self.assertTrue(rows[0]['source'].startswith('registry+'))
        self.assertIsNone(rows[1]['license'], 'no licence is guessed')
        self.assertEqual((rows[2]['source'], rows[2]['checksum']), ('this repository', None))
        with self.assertRaisesRegex(pwi.Failure, 'not-locked'):
            pwi.dependency_inventory(lock, dict(packages=[dict(name='not-locked', version='1.0.0', license='MIT')]))


class ImageTests(unittest.TestCase):
    def test_the_real_bootloader_and_table_are_where_the_project_puts_them(self):
        layout = pwi.inspect_merged(merged(), A1S, CSV)
        self.assertEqual(layout['bootloader']['offset'], 0x1000)
        self.assertEqual(layout['bootloader']['bytes'], len(BOOTLOADER))
        self.assertEqual(layout['partition_table']['offset'], 0x8000)
        self.assertEqual([(p['name'], p['offset'], p['size']) for p in layout['partitions']],
                         [('nvs', 0x9000, 0x6000), ('phy_init', 0xF000, 0x1000), ('otadata', 0x10000, 0x2000),
                          ('ota_0', 0x20000, 0x1F0000), ('ota_1', 0x210000, 0x1F0000)])
        self.assertEqual(layout['app']['offset'], 0x20000)
        self.assertEqual(layout['app']['slot_bytes'], 2_031_616)
        self.assertEqual(layout['app']['idf_version'], 'v5.5.5')
        self.assertEqual(layout['app']['elf_sha256'], FACTS['elf_sha256'])
        self.assertEqual(layout['flash'], dict(mode='dio', frequency='80m', size_bytes=4 * 1024 * 1024))

    def test_real_headers_say_esp32_dio_4mb_80mhz(self):
        for name, image in [('bootloader', BOOTLOADER), ('app', APP_HEAD)]:
            with self.subTest(name=name):
                self.assertEqual(image[0], 0xE9)
                self.assertEqual(image[2], 0x02)
                self.assertEqual(image[3], 0x2F)
                self.assertEqual(int.from_bytes(image[12:14], 'little'), 0)

    def test_an_image_for_another_chip_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'app.*chip'):
            pwi.inspect_merged(merged(app=reduced_app(chip=9)), A1S, CSV)
        other = bytearray(BOOTLOADER)
        other[12] = 9
        with self.assertRaisesRegex(pwi.Failure, 'bootloader.*chip'):
            pwi.inspect_merged(merged(bootloader=bytes(other)), A1S, CSV)

    def test_a_40_mhz_or_wrong_size_header_is_refused(self):
        # espflash writes 40 MHz into both headers unless told otherwise (gotchas.md).
        with self.assertRaisesRegex(pwi.Failure, 'app.*80m'):
            pwi.inspect_merged(merged(app=reduced_app(flash_byte=0x20)), A1S, CSV)
        with self.assertRaisesRegex(pwi.Failure, 'app.*4 MB'):
            pwi.inspect_merged(merged(app=reduced_app(flash_byte=0x3F)), A1S, CSV)
        slow = bytearray(BOOTLOADER)
        slow[3] = 0x20
        with self.assertRaisesRegex(pwi.Failure, 'bootloader.*80m'):
            pwi.inspect_merged(merged(bootloader=bytes(slow)), A1S, CSV)

    def test_a_damaged_image_is_refused(self):
        damaged = bytearray(BOOTLOADER)
        damaged[len(damaged) // 2] ^= 1
        with self.assertRaisesRegex(pwi.Failure, 'bootloader.*checksum|bootloader.*SHA-256'):
            pwi.inspect_merged(merged(bootloader=bytes(damaged)), A1S, CSV)
        with self.assertRaisesRegex(pwi.Failure, 'app'):
            pwi.inspect_merged(merged(app=reduced_app()[:-40]), A1S, CSV)
        with self.assertRaisesRegex(pwi.Failure, 'app.*descriptor'):
            app = bytearray(reduced_app())
            app[32] ^= 0xFF
            pwi.inspect_merged(merged(app=bytes(app)), A1S, CSV)

    def test_a_missing_bootloader_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'bootloader'):
            pwi.inspect_merged(merged(bootloader=b''), A1S, CSV)

    def test_an_app_at_the_generic_offset_is_refused(self):
        # 0x10000 is where generic installer examples put the app; here it is the OTA metadata.
        with self.assertRaisesRegex(pwi.Failure, 'app'):
            pwi.inspect_merged(merged(app_offset=0x10000), A1S, CSV)

    def test_bytes_in_the_settings_or_metadata_regions_are_refused(self):
        image = bytearray(merged())
        image[0x9000] = 0
        with self.assertRaisesRegex(pwi.Failure, 'nvs'):
            pwi.inspect_merged(bytes(image), A1S, CSV)
        image = bytearray(merged())
        image[0x10000:0x10020] = ota_record(1, 2)
        with self.assertRaisesRegex(pwi.Failure, 'otadata'):
            pwi.inspect_merged(bytes(image), A1S, CSV)

    def test_an_app_larger_than_its_slot_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'exceeds the 2031616-byte'):
            pwi.inspect_merged(merged(app=reduced_app(data_bytes=0x1F0000)), A1S, CSV)

    def test_a_table_that_differs_from_the_committed_csv_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'partition table'):
            pwi.inspect_merged(merged(), A1S, CSV.replace('phy_init', 'phy_data'))
        broken = bytearray(TABLE)
        broken[4] ^= 1
        with self.assertRaisesRegex(pwi.Failure, 'partition table.*MD5'):
            pwi.inspect_merged(merged(table=bytes(broken)), A1S, CSV)

    def test_layouts_that_overlap_or_leave_the_flash_are_refused(self):
        rows = pwi.parse_partition_csv(CSV)
        pwi.check_layout(rows, A1S)
        for change in [dict(name='ota_1', offset=0x200000), dict(name='ota_1', size=0x200000), dict(name='otadata', size=0x1000),
                       dict(name='ota_0', offset=0x20800), dict(name='nvs', offset=0x8000)]:
            with self.subTest(change=change), self.assertRaises(pwi.Failure):
                pwi.check_layout([dict(row, **change) if row['name'] == change['name'] else row for row in rows], A1S)
        with self.assertRaisesRegex(pwi.Failure, 'ota_1'):
            pwi.check_layout([row for row in rows if row['name'] != 'ota_1'], A1S)

    def test_sdkconfig_must_agree_with_the_board(self):
        pwi.check_sdkconfig(SDKCONFIG, A1S)
        with self.assertRaisesRegex(pwi.Failure, 'FLASHFREQ'):
            pwi.check_sdkconfig(SDKCONFIG.replace('"80m"', '"40m"'), A1S)
        with self.assertRaisesRegex(pwi.Failure, 'ROLLBACK'):
            pwi.check_sdkconfig(SDKCONFIG.replace('CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n', ''), A1S)


class OtaMetadataTests(Base):
    """Kata 71b3. On 2026-11-11 an A1S came from the factory with a 1 MB app at 0x10000. Flashing the bootloader, the
    table and the app left that app's bytes in the new otadata partition (0x10000..0x12000): the bootloader reported
    invalid OTA data and ran ota_0 unvalidated, until that one region was erased (docs/audit-evidence/2026-11-11/a1s-install.md)."""

    def factory_flash(self):
        flash = bytearray(b'\xff' * A1S.flash_bytes)
        flash[0x1000:0x1000 + 0x6000] = b'\xe9old-bootloader!' * 0x600
        flash[0x9000:0xF000] = b'factory-nvs-page' * 0x600
        flash[0xF000:0x10000] = b'factory-phy-data' * 0x100
        old_app = reduced_app()
        flash[0x10000:0x110000] = (old_app * (0x100000 // len(old_app) + 1))[:0x100000]
        return flash

    def release_parts(self, out):
        release = json.loads((out / 'release.json').read_text())
        manifest = json.loads((out / 'manifest.json').read_text())
        self.assertEqual(release['install']['parts'], manifest['builds'][0]['parts'])
        return release, [(part['offset'], (out / part['path']).read_bytes()) for part in manifest['builds'][0]['parts']]

    def test_the_record_states_match_the_bootloader_rules(self):
        self.assertEqual(zlib.crc32(b'\x01\0\0\0', 0xFFFFFFFF), 0x4743989A)
        self.assertEqual(pwi.otadata_state(b'\xff' * 0x2000), 'blank')
        self.assertEqual(pwi.otadata_state(ota_record(1, 2) + b'\xff' * (0x2000 - 32)), 'valid')
        self.assertEqual(pwi.otadata_state(b'\xff' * 0x1000 + ota_record(2, 1) + b'\xff' * (0x1000 - 32)), 'valid')
        self.assertEqual(pwi.otadata_state(reduced_app()[:0x2000].ljust(0x2000, b'\0')), 'invalid')
        torn = bytearray(ota_record(1, 2))
        torn[28] ^= 1
        self.assertEqual(pwi.otadata_state(bytes(torn) + b'\xff' * (0x2000 - 32)), 'invalid')

    def test_what_was_flashed_on_november_11_leaves_factory_bytes_as_metadata(self):
        flash = self.factory_flash()
        pwi.write_parts(flash, [(0x1000, BOOTLOADER), (0x8000, TABLE), (0x20000, reduced_app())])
        self.assertEqual(flash[0x10000], 0xE9)
        self.assertEqual(pwi.otadata_state(flash[0x10000:0x12000]), 'invalid')

    def test_a_first_install_blanks_the_metadata_and_keeps_the_settings(self):
        out = self.candidate()
        release, parts = self.release_parts(out)
        flash = self.factory_flash()
        before = bytes(flash)
        pwi.write_parts(flash, parts)
        self.assertEqual(pwi.otadata_state(flash[0x10000:0x12000]), 'blank')
        self.assertEqual(flash[0x10000:0x12000], b'\xff' * 0x2000)
        self.assertEqual(flash[0x9000:0x10000], before[0x9000:0x10000], 'nvs and phy_init are not written')
        self.assertEqual(flash[0x1000:0x1000 + len(BOOTLOADER)], BOOTLOADER)
        self.assertEqual(flash[0x8000:0x8000 + len(TABLE)], TABLE)
        self.assertEqual(flash[0x20000:0x20000 + len(reduced_app())], reduced_app())
        self.assertEqual(flash[0x110000 - 16:0x110000], before[0x110000 - 16:0x110000], 'nothing past the app is written')
        self.assertTrue(release['install']['initialises_ota_metadata'])
        self.assertEqual(sorted(release['install']['preserves']), ['nvs', 'ota_1', 'phy_init'])

    def test_the_recorded_write_ranges_are_whole_sectors_clear_of_the_settings(self):
        out = self.candidate()
        release, parts = self.release_parts(out)
        self.assertEqual([part[0] for part in parts], [0x1000, 0x8000, 0x10000, 0x20000])
        app_end = 0x20000 + len(reduced_app())
        self.assertEqual(release['install']['writes'], [[0x1000, 0x1000 + -(-len(BOOTLOADER) // 0x1000) * 0x1000], [0x8000, 0x9000],
                                                        [0x10000, 0x12000], [0x20000, -(-app_end // 0x1000) * 0x1000]])
        for start, end in release['install']['writes']:
            self.assertTrue(end <= 0x9000 or start >= 0x10000, (start, end))

    def test_the_full_image_is_recorded_as_erasing_settings(self):
        out = self.candidate()
        release = json.loads((out / 'release.json').read_text())
        full = next(a for a in release['artifacts'] if a['role'] == 'full-image')
        self.assertEqual(full['flash_offset'], 0)
        self.assertIs(release['manual_full_image']['erases_saved_settings'], True)
        self.assertNotIn(full['path'], [part['path'] for part in release['install']['parts']])
        flash = self.factory_flash()
        pwi.write_parts(flash, [(0, (out / full['path']).read_bytes())])
        self.assertEqual(flash[0x9000:0xF000], b'\xff' * 0x6000)

    def test_an_ordinary_update_leaves_selection_and_rollback_history_alone(self):
        out = self.candidate()
        release, parts = self.release_parts(out)
        flash = self.factory_flash()
        pwi.write_parts(flash, parts)
        # What the bootloader then records for a first boot, and the app once it is healthy: slot 0, state VALID.
        flash[0x10000:0x10020] = ota_record(1, 2)
        metadata = bytes(flash[0x10000:0x12000])
        update = (out / release['update']['path']).read_bytes()
        self.assertEqual(update, reduced_app(), 'the update is the app image alone')
        self.assertNotIn('offset', release['update'])
        slot = next(p for p in release['partitions'] if p['name'] == 'ota_1')
        self.assertLessEqual(len(update), slot['size'])
        pwi.write_parts(flash, [(slot['offset'], update)])
        self.assertEqual(flash[0x10000:0x12000], metadata)
        self.assertEqual(pwi.otadata_state(flash[0x10000:0x12000]), 'valid')
        self.assertIs(release['update']['writes_ota_metadata'], False)

    def test_parts_that_would_touch_settings_cannot_be_assembled(self):
        long_bootloader = BOOTLOADER + b'\xff' * (0x8001 - len(BOOTLOADER))
        with self.assertRaisesRegex(pwi.Failure, 'nvs'):
            pwi.check_writes(pwi.write_ranges([(0x1000, long_bootloader)]), pwi.parse_partition_csv(CSV), keep=['nvs', 'phy_init'])
        with self.assertRaisesRegex(pwi.Failure, 'nvs'):
            pwi.check_writes(pwi.write_ranges([(0x8000, TABLE + b'\0' * 0x401)]), pwi.parse_partition_csv(CSV), keep=['nvs', 'phy_init'])


class CandidateTests(Base):
    def test_a_candidate_holds_the_named_files_and_no_others(self):
        out = self.candidate()
        release = pwi.verify_release(out)
        names = sorted(str(path.relative_to(out)) for path in out.rglob('*') if path.is_file())
        self.assertEqual(names, sorted([
            'release.json', 'manifest.json', 'linecast-a1s-0.1.0-bootloader.bin', 'linecast-a1s-0.1.0-partitions.bin',
            'linecast-a1s-0.1.0-otadata.bin', 'linecast-a1s-0.1.0-app.bin', 'linecast-a1s-0.1.0-full.bin',
            'linecast-0.1.0-source.tar.gz', 'licenses/LICENSE', 'licenses/shine-COPYING', 'licenses/shine-UPSTREAM.md',
            'licenses/third-party.json']))
        self.assertEqual(sorted(a['path'] for a in release['artifacts']), sorted(set(names) - {'release.json'}))
        for artifact in release['artifacts']:
            content = (out / artifact['path']).read_bytes()
            self.assertEqual((artifact['bytes'], artifact['sha256']), (len(content), hashlib.sha256(content).hexdigest()))
        self.assertEqual((release['product'], release['board'], release['chip_family'], release['version']), ('Linecast', 'a1s', 'ESP32', '0.1.0'))
        self.assertEqual(release['firmware']['elf_sha256'], FACTS['elf_sha256'])
        self.assertEqual(release['public_config']['values']['ota_token'], '')
        self.assertIs(release['public_config']['values']['shazam_enabled'], False)
        self.assertIn('song_recognition', release['release_notes'])
        self.assertEqual(release['flash'], dict(mode='dio', frequency='80m', size_bytes=4194304))

    def test_the_manifest_is_one_esp32_build_with_relative_parts(self):
        out = self.candidate()
        manifest = json.loads((out / 'manifest.json').read_text())
        self.assertEqual(set(manifest), {'name', 'version', 'new_install_prompt_erase', 'builds'})
        # ESP Web Tools compares the name with the one the board reports over Improv Serial.
        self.assertEqual((manifest['name'], manifest['version']), ('Linecast', '0.1.0'))
        self.assertIs(manifest['new_install_prompt_erase'], True)
        self.assertEqual(len(manifest['builds']), 1)
        self.assertEqual(set(manifest['builds'][0]), {'chipFamily', 'parts'})
        self.assertEqual(manifest['builds'][0]['chipFamily'], 'ESP32')
        self.assertEqual(manifest['builds'][0]['parts'], [
            dict(path='linecast-a1s-0.1.0-bootloader.bin', offset=0x1000), dict(path='linecast-a1s-0.1.0-partitions.bin', offset=0x8000),
            dict(path='linecast-a1s-0.1.0-otadata.bin', offset=0x10000), dict(path='linecast-a1s-0.1.0-app.bin', offset=0x20000)])

    def test_only_the_a1s_board_exists(self):
        self.assertEqual(list(pwi.BOARDS), ['a1s'])
        with self.assertRaisesRegex(pwi.Failure, 's3'):
            self.candidate(board='s3')

    def test_an_app_image_that_differs_from_the_merged_image_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'app image'):
            self.candidate(app_image=reduced_app(data_bytes=0x800))

    def test_an_existing_output_directory_is_refused(self):
        out = self.candidate()
        with self.assertRaisesRegex(pwi.Failure, 'exists'):
            pwi.assemble(self.inputs(), out)

    def test_a_bundle_for_another_revision_or_without_a_licence_is_refused(self):
        with self.assertRaisesRegex(pwi.Failure, 'revision'):
            self.candidate(revision='0' * 40)
        for missing in ['LICENSE', 'mp3/vendor/shine/COPYING', 'mp3/vendor/shine/UPSTREAM.md']:
            with self.subTest(missing=missing):
                repo = make_repo(self.temp / ('repo-' + missing.replace('/', '-')), without=(missing,))
                with self.assertRaisesRegex(pwi.Failure, missing):
                    self.candidate(name='out-' + missing.replace('/', '-'), repo=repo)

    def test_a_candidate_is_not_distributable_until_every_requirement_is_decided(self):
        release = pwi.verify_release(self.candidate())
        self.assertIs(release['distribution']['distributable'], False)
        status = {r['id']: r['status'] for r in release['distribution']['requirements']}
        self.assertEqual(status, {'source-bundle': 'met', 'license-texts': 'met', 'dependency-inventory': 'met',
                                  'relink-recipient-rebuild': 'open', 'license-compatibility': 'open',
                                  'sdk-and-dependency-sources': 'open', 'source-bundle-contents': 'open',
                                  'build-machine-paths': 'met'})
        self.assertEqual([r['id'] for r in release['distribution']['requirements'] if r['kind'] == 'decision'],
                         [*HUMAN, 'build-machine-paths'])
        decided = pwi.verify_release(self.candidate(name='decided', decisions=DECIDED))
        self.assertIs(decided['distribution']['distributable'], True)
        partly = pwi.verify_release(self.candidate(name='partly', decisions=DECIDED[:2]))
        self.assertIs(partly['distribution']['distributable'], False)

    def test_images_that_name_the_build_machine_need_a_decision(self):
        # Rust panic locations carry absolute source paths: a real image names the builder's home directory.
        named = reduced_app()
        marked = bytearray(APP_HEAD)
        marked[0x200:0x200 + 44] = b'/home/somebody/.cargo/registry/src/x/lib.rs\0'
        with unittest.mock.patch.dict(globals(), APP_HEAD=bytes(marked)):
            named = reduced_app()
        release = pwi.verify_release(self.candidate(decisions=DECIDED, merged=merged(app=named), app_image=named))
        entry = next(r for r in release['distribution']['requirements'] if r['id'] == 'build-machine-paths')
        self.assertEqual(entry['status'], 'open')
        self.assertTrue(entry['detail'].startswith('1 strings'), entry['detail'])
        self.assertNotIn('somebody', json.dumps(release))
        self.assertIs(release['distribution']['distributable'], False)
        accepted = [*DECIDED, dict(DECIDED[0], requirement='build-machine-paths')]
        release = pwi.verify_release(self.candidate(name='accepted', decisions=accepted, merged=merged(app=named), app_image=named))
        self.assertIs(release['distribution']['distributable'], True)

    def test_a_dependency_without_a_licence_keeps_the_candidate_undistributable(self):
        release = pwi.verify_release(self.candidate(decisions=DECIDED, dependencies=[
            dict(name='mystery', version='0.1.0', license=None, source='registry+x', checksum=None)]))
        self.assertIs(release['distribution']['distributable'], False)
        self.assertEqual({r['id']: r['status'] for r in release['distribution']['requirements']}['dependency-inventory'], 'open')

    def test_the_committed_decision_file_decides_nothing_yet(self):
        decisions = pwi.read_decisions((REPO / 'installer/releases/distribution-decisions.json').read_text())
        self.assertEqual(decisions, [])
        with self.assertRaisesRegex(pwi.Failure, 'requirement'):
            pwi.read_decisions(json.dumps(dict(schema='linecast-distribution-decisions/1', decisions=[dict(DECIDED[0], requirement='made-up')])))
        with self.assertRaisesRegex(pwi.Failure, 'decided_by'):
            pwi.read_decisions(json.dumps(dict(schema='linecast-distribution-decisions/1', decisions=[
                {k: v for k, v in DECIDED[0].items() if k != 'decided_by'}])))


class VerifyTests(Base):
    def test_a_changed_artifact_is_a_stale_hash(self):
        out = self.candidate()
        path = out / 'linecast-a1s-0.1.0-app.bin'
        content = bytearray(path.read_bytes())
        content[40] ^= 1
        path.write_bytes(content)
        with self.assertRaisesRegex(pwi.Failure, 'linecast-a1s-0.1.0-app.bin.*SHA-256'):
            pwi.verify_release(out)

    def test_a_missing_source_or_licence_artifact_is_refused(self):
        for name in ['linecast-0.1.0-source.tar.gz', 'licenses/shine-COPYING', 'licenses/LICENSE', 'manifest.json']:
            with self.subTest(name=name):
                out = self.candidate(name='out-' + name.replace('/', '-'))
                (out / name).unlink()
                with self.assertRaisesRegex(pwi.Failure, name):
                    pwi.verify_release(out)

    def test_an_extra_file_is_refused(self):
        out = self.candidate()
        (out / 'notes.txt').write_text('x')
        with self.assertRaisesRegex(pwi.Failure, 'notes.txt'):
            pwi.verify_release(out)

    def rewrite(self, out, change, name='release.json'):
        document = json.loads((out / name).read_text())
        change(document)
        (out / name).write_text(json.dumps(document))

    def test_a_manifest_that_points_outside_the_release_is_refused(self):
        for path in ['../0.0.9/linecast-a1s-0.0.9-app.bin', 'https://example.com/app.bin', '/app.bin']:
            with self.subTest(path=path):
                out = self.candidate(name='out' + str(abs(hash(path))))

                def change(manifest):
                    manifest['builds'][0]['parts'][3]['path'] = path
                self.rewrite(out, change, 'manifest.json')

                def refresh(release):
                    entry = next(a for a in release['artifacts'] if a['path'] == 'manifest.json')
                    content = (out / 'manifest.json').read_bytes()
                    entry.update(bytes=len(content), sha256=hashlib.sha256(content).hexdigest())
                self.rewrite(out, refresh)
                with self.assertRaises(pwi.Failure):
                    pwi.verify_release(out)

    def test_a_release_record_that_breaks_the_schema_is_refused(self):
        for label, change in [('missing', lambda r: r.pop('source_revision')), ('revision', lambda r: r.update(source_revision='abc')),
                              ('board', lambda r: r.update(board='s3')), ('extra', lambda r: r.update(surprise=1)),
                              ('path', lambda r: r['artifacts'][0].update(path='../x')),
                              ('prompt', lambda r: r['install'].update(new_install_prompt_erase='yes'))]:
            with self.subTest(label=label):
                out = self.candidate(name='out-' + label)
                self.rewrite(out, change)
                with self.assertRaisesRegex(pwi.Failure, 'release.json'):
                    pwi.verify_release(out)

    def test_a_record_that_claims_distributable_against_its_requirements_is_refused(self):
        out = self.candidate()
        self.rewrite(out, lambda r: r['distribution'].update(distributable=True))
        with self.assertRaisesRegex(pwi.Failure, 'distributable'):
            pwi.verify_release(out)

    def test_parts_swapped_between_offsets_are_refused(self):
        out = self.candidate()

        def change(manifest):
            parts = manifest['builds'][0]['parts']
            parts[2]['offset'], parts[3]['offset'] = parts[3]['offset'], parts[2]['offset']
        self.rewrite(out, change, 'manifest.json')
        with self.assertRaises(pwi.Failure):
            pwi.verify_release(out)


class ActivateTests(Base):
    def setUp(self):
        super().setUp()
        self.catalog = self.temp / 'site/releases/catalog.json'

    def distributable(self, name='candidate', **changes):
        return self.candidate(name=name, decisions=DECIDED, **changes)

    def test_an_accepted_distributable_release_is_published_then_listed(self):
        out = self.distributable()
        pwi.activate(out, self.accept(out), self.catalog)
        catalog = json.loads(self.catalog.read_text())
        entry = catalog['boards']['a1s']
        self.assertEqual((catalog['schema'], entry['status'], entry['version']), ('linecast-catalog/1', 'available', '0.1.0'))
        self.assertEqual(entry['manifest'], 'a1s/0.1.0/manifest.json')
        root = self.catalog.parent
        self.assertEqual(hashlib.sha256((root / entry['release']).read_bytes()).hexdigest(), entry['release_sha256'])
        for artifact in entry['artifacts']:
            self.assertEqual(hashlib.sha256((root / artifact['path']).read_bytes()).hexdigest(), artifact['sha256'])
            self.assertTrue(artifact['path'].startswith('a1s/0.1.0/'))
        self.assertEqual(entry['acceptance']['evidence'], ['docs/audit-evidence/2026-12-01/web-installer/a1s.md'])
        self.assertEqual(hashlib.sha256((root / entry['acceptance']['path']).read_bytes()).hexdigest(), entry['acceptance']['sha256'])
        pwi.verify_release(root / 'a1s/0.1.0', published=True)
        pwi.read_catalog(self.catalog)
        with self.assertRaisesRegex(pwi.Failure, 'acceptance.json'):
            pwi.verify_release(root / 'a1s/0.1.0')
        with self.assertRaisesRegex(pwi.Failure, 'acceptance.json'):
            pwi.verify_release(out, published=True)

    def test_activation_without_a_valid_acceptance_is_refused(self):
        out = self.distributable()
        missing = self.temp / 'absent.json'
        cases = [('missing file', missing, 'acceptance'),
                 ('rejected', self.accept(out, verdict='rejected'), 'verdict'),
                 ('other bytes', self.accept(out, release_sha256='0' * 64), 'release_sha256'),
                 ('other board', self.accept(out, board='s3'), 'board'),
                 ('other version', self.accept(out, version='0.2.0'), 'version'),
                 ('other revision', self.accept(out, source_revision='1' * 40), 'source_revision'),
                 ('other image', self.accept(out, installed_elf_sha256='2' * 64), 'installed_elf_sha256'),
                 ('no checks', self.accept(out, checks=[]), 'browser_install'),
                 ('failed check', self.accept(out, checks=[dict(id=name, verdict='fail' if name == 'audio_stream' else 'pass', evidence='docs/e.md')
                                                           for name in pwi.ACCEPTANCE_CHECKS]), 'audio_stream'),
                 ('missing check', self.accept(out, checks=[dict(id=name, verdict='pass', evidence='docs/e.md')
                                                            for name in pwi.ACCEPTANCE_CHECKS[:-1]]), pwi.ACCEPTANCE_CHECKS[-1]),
                 ('external evidence', self.accept(out, checks=[dict(id=name, verdict='pass', evidence='https://example.com/e')
                                                                for name in pwi.ACCEPTANCE_CHECKS]), 'evidence'),
                 ('no person', self.accept(out, accepted_by=''), 'accepted_by')]
        for label, path, reason in cases:
            with self.subTest(label=label):
                with self.assertRaisesRegex(pwi.Failure, reason):
                    pwi.activate(out, path, self.catalog)
                self.assertFalse(self.catalog.exists())
                self.assertFalse((self.catalog.parent / 'a1s').exists())

    def test_a_candidate_with_open_requirements_cannot_be_activated(self):
        out = self.candidate()
        with self.assertRaisesRegex(pwi.Failure, 'not distributable.*relink-recipient-rebuild'):
            pwi.activate(out, self.accept(out), self.catalog)
        self.assertFalse(self.catalog.exists())

    def test_a_stale_candidate_cannot_be_activated(self):
        out = self.distributable()
        receipt = self.accept(out)
        path = out / 'linecast-a1s-0.1.0-bootloader.bin'
        path.write_bytes(b'\0' + path.read_bytes()[1:])
        with self.assertRaisesRegex(pwi.Failure, 'SHA-256'):
            pwi.activate(out, receipt, self.catalog)

    def test_a_published_version_is_immutable(self):
        out = self.distributable()
        pwi.activate(out, self.accept(out), self.catalog)
        before = self.catalog.read_bytes()
        pwi.activate(out, self.accept(out), self.catalog)
        self.assertEqual(self.catalog.read_bytes(), before, 'repeating the same activation changes nothing')
        other = self.distributable(name='other', app_image=reduced_app(data_bytes=0x800), merged=merged(app=reduced_app(data_bytes=0x800)))
        with self.assertRaisesRegex(pwi.Failure, 'already published'):
            pwi.activate(other, self.accept(other), self.catalog)
        self.assertEqual(self.catalog.read_bytes(), before)
        pwi.verify_release(self.catalog.parent / 'a1s/0.1.0', published=True)

    def test_an_interrupted_publish_leaves_the_previous_catalog_in_use(self):
        first = self.distributable()
        pwi.activate(first, self.accept(first), self.catalog)
        before = self.catalog.read_bytes()
        repo = make_repo(self.temp / 'repo2', extra={
            'firmware/Cargo.toml': (REPO / 'firmware/Cargo.toml').read_bytes().replace(b'version = "0.1.0"', b'version = "0.2.0"', 1)})
        second = self.distributable(name='second', repo=repo)
        copies, named = [], []
        real = shutil.copyfile

        def failing(source, target):
            copies.append(target)
            named.append((self.catalog.parent / 'a1s/0.2.0').exists())
            if len(copies) == 3:
                raise OSError(28, 'No space left on device')
            return real(source, target)
        with unittest.mock.patch.object(pwi.shutil, 'copyfile', failing), self.assertRaises(OSError):
            pwi.activate(second, self.accept(second), self.catalog)
        self.assertEqual(self.catalog.read_bytes(), before)
        self.assertEqual(named, [False, False, False], 'files are copied under another name')
        self.assertFalse((self.catalog.parent / 'a1s/0.2.0').exists(), 'a partial set never takes the version name')
        pwi.read_catalog(self.catalog)
        pwi.verify_release(self.catalog.parent / 'a1s/0.1.0', published=True)
        pwi.activate(second, self.accept(second), self.catalog)
        entry = json.loads(self.catalog.read_text())['boards']['a1s']
        self.assertEqual((entry['version'], entry['manifest']), ('0.2.0', 'a1s/0.2.0/manifest.json'))
        self.assertTrue((self.catalog.parent / 'a1s/0.1.0/manifest.json').exists(), 'the earlier version stays for cached pages')

    def test_a_damaged_catalog_is_not_overwritten(self):
        out = self.distributable()
        self.catalog.parent.mkdir(parents=True)
        self.catalog.write_text('{"schema": "linecast-catalog/1", "boards": {"a1s": {"manifest": "https://example.com/m.json"}}}')
        before = self.catalog.read_bytes()
        with self.assertRaisesRegex(pwi.Failure, 'catalog'):
            pwi.activate(out, self.accept(out), self.catalog)
        self.assertEqual(self.catalog.read_bytes(), before)


class SchemaTests(unittest.TestCase):
    def test_the_schema_file_names_the_documents_and_their_shared_parts(self):
        schema = json.loads((REPO / 'installer/releases/schema.json').read_text())
        self.assertEqual(sorted(schema['$defs']), ['acceptance', 'artifact', 'catalog', 'decision', 'decisions', 'path', 'release', 'sha256'])

    def test_the_validator_reports_where_a_document_is_wrong(self):
        schema = dict(type='object', required=['a'], additionalProperties=False,
                      properties=dict(a=dict(type='array', minItems=1, items=dict(type='integer', minimum=0)), b=dict(enum=['x']),
                                      c=dict(type='string', pattern='^[a-z]+$'), d=dict(const=True)))
        self.assertEqual(pwi.schema_errors(dict(a=[1], b='x', c='ok', d=True), schema, schema), [])
        for document, where in [(dict(), 'a'), (dict(a=[]), 'a'), (dict(a=[-1]), 'a/0'), (dict(a=[True]), 'a/0'), (dict(a=[1], b='y'), 'b'),
                                (dict(a=[1], c='NO'), 'c'), (dict(a=[1], d=1), 'd'), (dict(a=[1], e=1), 'e'), ([], '')]:
            with self.subTest(document=document):
                errors = pwi.schema_errors(document, schema, schema)
                self.assertEqual(len(errors), 1, errors)
                self.assertTrue(errors[0].startswith(f'/{where}:' if where else '/:'), errors)


class CommandTests(Base):
    def run_launcher(self, *args):
        return subprocess.run([str(SCRIPTS / 'package-web-installer'), *args], capture_output=True, text=True)

    def test_help_lists_the_three_commands_without_tools_or_hardware(self):
        result = self.run_launcher('--help')
        self.assertEqual(result.returncode, 0, result.stderr)
        for word in ['build', 'verify', 'activate']:
            self.assertIn(word, result.stdout)

    def test_a_failure_is_one_line_and_exit_1(self):
        result = self.run_launcher('verify', '--release', str(self.temp / 'absent'))
        self.assertEqual(result.returncode, 1)
        self.assertRegex(result.stderr, r'^FAIL  .*release\.json[^\n]*\n$')

    def test_only_a1s_is_a_board(self):
        result = self.run_launcher('build', '--board', 's3', '--out', str(self.temp / 'out'))
        self.assertEqual(result.returncode, 2)
        self.assertIn('a1s', result.stderr)

    def test_verify_and_activate_work_from_the_command_line(self):
        out = self.candidate(decisions=DECIDED)
        result = self.run_launcher('verify', '--release', str(out))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('distributable', result.stdout)
        catalog = self.temp / 'site/catalog.json'
        result = self.run_launcher('activate', '--release', str(out), '--acceptance', str(self.accept(out)), '--catalog', str(catalog))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(catalog.read_text())['boards']['a1s']['version'], '0.1.0')


@unittest.skipUnless(os.environ.get('LINECAST_RELEASE_BUILD') == '1',
                     'the real clean firmware build takes minutes; set LINECAST_RELEASE_BUILD=1 and run through mise env (docs/web-installer-release.md)')
class RealBuildTests(unittest.TestCase):
    """Builds this checkout's HEAD from a clean export with the public config and checks the real candidate."""

    @classmethod
    def setUpClass(cls):
        root = Path.home() / '.cache/esp-release'
        root.mkdir(parents=True, exist_ok=True)
        cls.work = Path(tempfile.mkdtemp(prefix='real-build.', dir=root))
        cls.out = cls.work / 'candidate'
        cls.build = cls.work / 'build'
        pwi.build(REPO, 'a1s', cls.out, cls.build, root / 'espressif', log=cls.work / 'build.log')
        cls.release = pwi.verify_release(cls.out)
        print(f'real candidate: {cls.out}', file=sys.stderr)

    def artifact(self, role):
        return next(a for a in self.release['artifacts'] if a['role'] == role)

    def test_the_candidate_is_this_head_built_from_the_public_config(self):
        self.assertEqual(self.release['source_revision'], git(REPO, 'rev-parse', 'HEAD').strip())
        self.assertEqual(self.release['public_config']['sha256'], hashlib.sha256(PUBLIC_CFG.encode()).hexdigest())
        self.assertEqual((self.build / 'src/firmware/cfg.toml').read_text(), PUBLIC_CFG)
        self.assertEqual(self.release['public_config']['values']['ota_token'], '')

    def test_the_merged_image_holds_each_part_at_its_offset(self):
        full = (self.out / self.artifact('full-image')['path']).read_bytes()
        layout = pwi.inspect_merged(full, A1S, CSV)
        for role, offset in [('bootloader', 0x1000), ('partition-table', 0x8000), ('app', 0x20000)]:
            part = (self.out / self.artifact(role)['path']).read_bytes()
            self.assertEqual(full[offset:offset + len(part)], part, role)
        self.assertEqual(full[:0x1000], b'\xff' * 0x1000)
        self.assertEqual(full[0x9000:0x20000], b'\xff' * 0x17000)
        self.assertEqual((self.out / self.artifact('ota-metadata')['path']).read_bytes(), b'\xff' * 0x2000)
        self.assertEqual(layout['app']['elf_sha256'], self.release['firmware']['elf_sha256'])
        elf = self.build / 'src/firmware/target/xtensa-esp32-espidf/release/esp-shazam'
        self.assertEqual(hashlib.sha256(elf.read_bytes()).hexdigest(), self.release['firmware']['elf_sha256'])

    def test_real_headers_and_slot_headroom(self):
        for role in ['bootloader', 'app']:
            image = (self.out / self.artifact(role)['path']).read_bytes()
            self.assertEqual((image[0], image[2], image[3], image[12], image[13]), (0xE9, 0x02, 0x2F, 0, 0), role)
        self.assertLess(self.release['firmware']['app_bytes'], 2_031_616)
        self.assertEqual(self.release['firmware']['idf_version'], 'v5.5.5')

    def test_a_first_install_on_the_factory_layout_starts_with_blank_metadata(self):
        manifest = json.loads((self.out / 'manifest.json').read_text())
        flash = bytearray(b'\xa5' * A1S.flash_bytes)
        pwi.write_parts(flash, [(p['offset'], (self.out / p['path']).read_bytes()) for p in manifest['builds'][0]['parts']])
        self.assertEqual(pwi.otadata_state(flash[0x10000:0x12000]), 'blank')
        self.assertEqual(flash[0x9000:0x10000], b'\xa5' * 0x7000)

    def test_the_source_bundle_is_the_revision_and_the_fixtures_still_match(self):
        bundle = (self.out / self.artifact('source')['path']).read_bytes()
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(bundle))) as archive:
            self.assertEqual(archive.pax_headers['comment'], self.release['source_revision'])
        self.assertEqual((self.out / self.artifact('partition-table')['path']).read_bytes(), TABLE)


if __name__ == '__main__':
    unittest.main()
