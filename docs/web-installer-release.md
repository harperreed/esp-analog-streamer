# Public release bundles for the web installer

`scripts/package-web-installer` builds, checks and activates public Linecast releases.
It supports the A1S board only. It never contacts a board and never uploads anything.

Use it when you prepare firmware for the public installer page.
Do not use it for workstation builds. Use `scripts/flash` for those.

## Commands

```sh
scripts/package-web-installer build --board a1s --out ~/.cache/esp-release/candidates/a1s-0.1.0
scripts/package-web-installer verify --release ~/.cache/esp-release/candidates/a1s-0.1.0
scripts/package-web-installer activate --release DIR --acceptance receipt.json --catalog installer/releases/catalog.json
```

- `build` exports HEAD, builds it and writes an unpublished candidate directory. It takes about five minutes.
- `verify` checks a candidate against its own `release.json`. Add `--published` for a published version directory.
- `activate` publishes an accepted release beside the catalog and then lists it in the catalog.

Each command prints one `FAIL  ...` line and exits 1 when it refuses.

## What `build` does

1. It refuses a checkout with uncommitted or untracked files. It refuses a revision that holds `firmware/cfg.toml`, song fixtures or `backups/`.
2. It exports HEAD with `git archive` into a new directory outside any repository. The default is a new directory under `~/.cache/esp-release/`.
3. It copies the committed `firmware/cfg.public.toml` to `firmware/cfg.toml` inside the export.
4. It builds with `cargo +esp build --release --locked` in the export. The export's own `firmware/target` receives the output.
5. It checks that the build changed no exported file and that `cfg.toml` is still the public configuration.
6. It runs `espflash save-image` twice: once with `--merge --skip-padding`, once for the app image alone.
7. It parses the merged image and cuts the published parts from it.
8. It writes the candidate and verifies it from the bytes on disk.

The firmware build receives an allowlisted environment: `PATH`, `HOME`, `LIBCLANG_PATH`, `RUSTUP_HOME`, `CARGO_HOME`, `TMPDIR`, `LANG` and `LC_ALL`.
It also receives `GIT_CONFIG_GLOBAL=/dev/null`, so a personal `url.insteadOf` cannot make embuild delete and clone ESP-IDF again.
ESP-IDF and its tools live in `--sdk-cache` (default `~/.cache/esp-release/espressif`), never in a checkout's `.embuild`.
An empty cache makes the first build download ESP-IDF v5.5.5 and its tools.
The launcher loads the mise tools as `scripts/flash` does. `espflash` must be the version `mise.toml` pins.

### Why the private configuration cannot reach the image

toml-cfg reads `cfg.toml` beside the nearest directory named `target` above rustc's output directory.
The build runs in the export, so that file is the export's `firmware/cfg.toml`.
The packager wrote that file from the committed public configuration.
The packager never opens a working tree's `firmware/cfg.toml`. The file is ignored by Git, so `git archive` cannot contain it.
A test puts a canary token in a working tree's `cfg.toml` and finds it nowhere in the export.

`firmware/cfg.public.toml` must state every setting of `firmware/src/config.rs` and no other.
`ota_token` must be empty. The Wi-Fi settings are not build settings: `config.rs` has no field for them.
This proof rests on the build inputs. No test scans the image for a secret, because the packager must not read one.

## Candidate layout

For version 0.1.0:

| File | Role | Flash offset |
| --- | --- | --- |
| `release.json` | The record: revision, hashes, offsets, public settings, distribution status | |
| `manifest.json` | ESP Web Tools manifest for one chip family | |
| `linecast-a1s-0.1.0-bootloader.bin` | ESP-IDF 5.5.5 bootloader from the same build | 0x1000 |
| `linecast-a1s-0.1.0-partitions.bin` | Partition table from `firmware/partitions.csv` | 0x8000 |
| `linecast-a1s-0.1.0-otadata.bin` | 8192 bytes of 0xFF: blank OTA metadata | 0x10000 |
| `linecast-a1s-0.1.0-app.bin` | App image. Also the over-the-air update image | 0x20000 |
| `linecast-a1s-0.1.0-full.bin` | Merged image for esptool or espflash by hand | 0x0 |
| `linecast-0.1.0-source.tar.gz` | `git archive` of the release revision | |
| `licenses/LICENSE` | GPL-3.0 text | |
| `licenses/shine-COPYING` | Shine's GNU Library GPL version 2 | |
| `licenses/shine-UPSTREAM.md` | Shine's pin and local change notices | |
| `licenses/third-party.json` | Every crate `cargo metadata` resolves for the firmware, with checksum and licence | |

`installer/releases/schema.json` defines `release.json`, the catalog, the acceptance receipt and the decision file.
The version is the `version` of `firmware/Cargo.toml`. The board reports the same value over Improv Serial.

## What a first install writes

The manifest lists four parts. A serial flasher erases and writes whole 4096-byte sectors.

| Part | Sectors written | Partition |
| --- | --- | --- |
| Bootloader | 0x1000 to 0x8000 (the image ends at 0x7630 in the first candidate) | none |
| Partition table | 0x8000 to 0x9000 | none |
| Blank OTA metadata | 0x10000 to 0x12000 | `otadata` |
| App | 0x20000 to the end of the app, rounded up | `ota_0` |

A first install does not write `nvs` (0x9000 to 0xF000), `phy_init` (0xF000 to 0x10000) or `ota_1`.
Saved Wi-Fi, the update choice and the other settings survive a reinstall.
`release.json` records the ranges in `install.writes`. `verify` recomputes them from the part sizes.
`verify` also applies the parts to a flash image in which every byte is in use, then checks those partitions byte for byte.

The manifest sets `new_install_prompt_erase` to `true`. ESP Web Tools then asks the person whether to erase the whole flash.
A person who says yes loses every saved setting. A person who says no keeps `nvs`.
A board that keeps the `nvs` of other firmware may hold that firmware's Wi-Fi credentials.
Linecast's first boot imports credentials an earlier Wi-Fi driver saved, so it may join that network. This case is not tested on hardware.

`linecast-a1s-<version>-full.bin` is different. It starts at offset 0 and holds 0xFF from 0x9000 to 0x20000.
Writing it erases `nvs`. `release.json` says so in `manual_full_image.erases_saved_settings`. The manifest never names it.

### OTA metadata (Kata 71b3)

A factory A1S has a 1 MB app at 0x10000. That address is the new `otadata` partition.
On 2026-11-11, flashing the bootloader, the table and the app left factory bytes there.
The bootloader reported invalid OTA data and ran `ota_0` unvalidated (`docs/audit-evidence/2026-11-11/a1s-install.md`).

The blank metadata part fixes this. The pinned bootloader reads blank metadata as "boot `ota_0`" and writes the first record itself.
Every USB install writes the app to `ota_0`, so every USB install must reset the metadata.
An over-the-air update is the app image alone. The board writes its inactive slot and its own metadata.
The update never carries or erases metadata, so the selection and the rollback history stay.

## Distribution status

`release.json` holds `distribution.distributable`. `activate` refuses a release where it is `false`.
Three requirements are checked from the bytes: the source bundle, the licence texts and the dependency inventory.
Five need a person's decision. Record a decision in `installer/releases/distribution-decisions.json`, commit it and build again.

| Requirement | Open question |
| --- | --- |
| `relink-recipient-rebuild` | Can a recipient rebuild the firmware with a modified Shine library from what we ship? The 2026-10-13 probe was local and used external tools. |
| `license-compatibility` | Which terms cover the whole image? The firmware is GPL-3.0-or-later. Shine is Library GPL v2 with no "or later" grant found. |
| `sdk-and-dependency-sources` | How do the sources and notices of ESP-IDF, its components and the crates reach recipients? The bundle holds this repository only. |
| `source-bundle-contents` | The bundle is the whole tracked tree: 1110 files at 770e3a6, 500 of them under `docs/audit-evidence/`. Plans and evidence name local addresses, devices, rooms and people. May all of it be public? |
| `build-machine-paths` | The first real app image holds 136 strings that start with the builder's home directory (Rust panic locations). Accept them, or remap paths in the build. Met without a decision when an image holds none. |

A decision entry looks like this:

```json
{"requirement": "license-compatibility", "decision": "accepted", "decided_by": "NAME", "date": "2026-12-01", "reference": "docs/PATH.md"}
```

The file holds no decision today. Every candidate is therefore marked not distributable.

## Activation and the catalog

`activate` needs a hardware acceptance receipt for the exact bytes of `release.json`.
Task 7's `scripts/web-install-check` will write it. The schema is `acceptance` in `installer/releases/schema.json`.

The receipt names the board, version, revision, the SHA-256 of `release.json` and the ELF SHA-256 the installed board reported.
Its verdict must be `accepted`. Each of these checks must appear once with verdict `pass` and an evidence path in the repository:
`browser_install`, `ota_metadata_initialised`, `wifi_provisioned`, `wrong_password_recoverable`, `power_cycle_rejoin`, `settings_preserved`, `audio_stream`.

`activate` works in this order:

1. Verify the candidate, its distribution status and the receipt. Read the existing catalog and refuse a damaged one.
2. Copy the candidate and the receipt to `<catalog directory>/a1s/.<version>.partial`.
3. Verify the copy, then rename it to `a1s/<version>`.
4. Write the catalog to a temporary file and rename it over `catalog.json`.

A failure before step 4 leaves the previous catalog in use. A published version directory never changes.
If `a1s/<version>` exists with other bytes, `activate` refuses. Raise the version in `firmware/Cargo.toml` instead.
Earlier version directories stay, so a cached page still finds a complete set.
Catalog paths are relative. Every path of a board's entry is inside that board's version directory.
A board that is absent from the catalog has no installable release.

When you upload by hand, upload the version directory first and `catalog.json` last.

## ESP Web Tools manifest

Checked against https://esphome.github.io/esp-web-tools/ and its `manifest.schema.json` on 2026-11-30.

- `name` and `version` are required. The client compares `name` with the firmware name the board reports over Improv Serial.
  The board reports `Linecast`, so the manifest says `Linecast`.
- `builds` holds one build with `chipFamily` `ESP32` and `parts`. Each part has a `path` and a byte `offset`.
- A relative `path` resolves against the manifest's location. The packager refuses URLs and `..`.
- A new installation erases all data unless `new_install_prompt_erase` is `true`. Then the person chooses.
- The client cannot change flash mode, size or speed. The published images already carry DIO, 4 MB and 80 MHz.

## Tests

```sh
uv run --locked python -m unittest discover -s scripts -p 'test_package_web_installer.py'
```

`scripts/check-harnesses` runs these tests. They use real bytes from one real build in `scripts/fixtures/web-installer/`:
the bootloader, the partition table and the first 4096 bytes of the app image. `facts.json` names that build.
Tests that need a complete app image reduce the real one to its first segment and seal it again.

The real clean build is one opt-in test class, because it takes about five minutes:

```sh
eval "$(mise env -s bash)"
LINECAST_RELEASE_BUILD=1 uv run --locked python -m unittest discover -s scripts -p 'test_package_web_installer.py' -k RealBuild
```

It builds HEAD under `~/.cache/esp-release/real-build.*` and prints the candidate's path.
Refresh the fixtures from a real candidate with `uv run --locked python3 scripts/test_package_web_installer.py --write-fixtures DIR`.

## Not verified

- No board has been flashed with a candidate. The acceptance receipt belongs to Task 7.
- The erase behaviour of the pinned ESP Web Tools client is read from its documentation. Task 6 pins the client.
  Confirm on hardware that it writes only the sectors of the four parts when the person declines the erase.
- The app descriptor's version field reads `1`, because the export has no Git history. The ELF SHA-256 identifies the image.
- Two builds of one revision do not give identical bytes: the bootloader's SHA-256 differed between two build directories.
- `licenses/third-party.json` lists Cargo crates only. It includes build-time crates. ESP-IDF components and the Rust standard library are not listed.
