# Public Browser Installer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (Doctor Biz's standing preference) to implement this plan task-by-task. Use executing-plans only if Doctor Biz selects inline execution. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Install and configure esp-shazam from a public HTTPS page on both supported boards, without exposing credentials or requiring a local toolchain.

**Architecture:** A static ESP Web Tools page installs separate A1S and S3 images. Improv Serial and one Wi-Fi owner handle setup; validated credentials persist on the device. Hardware evidence controls whether a board's release is installable.

**Tech Stack:** Existing Rust workspace and pinned ESP-IDF 5.5.5 bindings; Improv Serial v1; ESP Web Tools; static HTML/CSS/JavaScript; existing Node test runner and uv-managed Python tooling.

**Spec:** `docs/superpowers/specs/2026-11-07-public-web-installer-design.md` (approved November 7).

**State:** Implementation started 2026-11-30. Compactions: 0.

## Now

- **Overnight state, 2026-12-01.** `integration/2026-12-01` (064ebe2 plus this note) merges three finished branches on top of main: `feat/release-packaging` (Task 5, A1S), `feat/recognition-ram` and `feat/sendspin-source` (plan: `2026-11-30-sendspin-source.md`). `scripts/check` passed 28 of 28 on 064ebe2. Image: 1,761,840 bytes with recognition off, 1,990,192 with it on (98 % of the slot). Nothing here is merged to main.
- **Boards.** The office board runs the integration build with recognition on and Sendspin off (ELF 4a8aea35), idle. The second board runs main's build (ELF d7bae230) and was not touched overnight.
- **Waiting for Doctor Biz.** (1) Music into a board to prove a recognition lookup with a listener: the fix is estimated, not measured. (2) His say-so to put the integration build on the second board and try Sendspin against Music Assistant 2.10.14. (3) The release decisions listed in `docs/web-installer-release.md` (Shine licence and relinking, source bundle contents, build-machine paths, dependency sources, hosting, version numbers). (4) Whether to accept that any host on the LAN can hold the single Sendspin session slot for the home test.

- **Approval.** On 2026-11-30 Doctor Biz chose "runtime provisioning and browser installer" as the next item and said "yep. let's do that". Scope: start this plan.
- **Order.** Tasks 1 to 3 give runtime provisioning on the A1S and come first. Task 4 (the S3 port) is a separate P1 item on Doctor Biz's list; Tasks 5 to 7 follow.
- **Worktree.** Work happens in `.worktrees/provisioning` on `feat/runtime-provisioning`. This replaces the "Use this branch" constraint below.
- **Done.** Task 1 and the core half of Task 2 (`core/src/improv.rs`, `provisioning.rs`, `wifi_config.rs`). `scripts/check` passed every stage on dce6b40. The Improv fuzz target ran 656,796 inputs in 60 s with no crash, using the pinned nightly directly; `scripts/fuzz-host` itself was not run because it uses `mise exec`.
- **Done and accepted on the A1S (2026-11-30).** Task 2's firmware store and Task 3. `scripts/check` passed 28 of 28 stages on 05690ed. Hardware results are in `docs/audit-evidence/2026-11-30/runtime-provisioning.md`: store check, first setup, wrong password, re-provisioning a running board, power-on rejoin, a 15-minute two-listener soak, an over-the-air round trip and Sonos playback. Read `docs/usb-setup.md` for the behaviour.
- **Approval.** On 2026-11-30 Doctor Biz approved flashing the A1S over USB and playing to the office Sonos for this acceptance run ("yes and you can play in the sonos, nobody is there right now"). The Sonos approval covers that run only.
- **Merged.** `feat/runtime-provisioning` (03b8a6f) and `feat/wifi-import` (9e5a729) are on main.
- **Second board.** On 2026-11-30 Doctor Biz asked to flash the board at 192.168.200.235 (another site, reached over Tailscale, Sonos speaker "Deck", autoplay on). It took ELF 9de8371d over the air from compiled-credentials firmware: Wi-Fi imported, `valid`, settings kept. Its internal RAM low-water is about 26 KB against 47 KB at the office; it was 28.9 KB free before the update, so the update did not cause it. Evidence: `../esp-shazam-evidence/2026-11-30-remote-board-update/`.
- **Decision from Doctor Biz (2026-11-30): the person chooses over-the-air updates at the first install.** See the spec's "Configuration boundary". This replaces "public OTA starts disabled" in the constraints and tasks below.
- **Done and accepted on hardware (2026-11-30).** Task 3b (update choice, per-board token), the page redesign ("On Air", `DESIGN.md`) and the Linecast name, together on `feat/web-redesign` at c09a6a5. Evidence: `docs/audit-evidence/2026-11-30/ota-choice-and-linecast.md`. Both boards run ELF d7bae230.
- **The office board has its own update token now.** It is in `../esp-shazam-evidence/2026-11-30-ota-choice/office-board-704bca871e48.token`; push to that board with `scripts/ota-push --token-file`. The second board still uses the token from the private `cfg.toml`.
- **Merged 2026-11-30.** `feat/web-redesign` is on main as 5f4beda. Doctor Biz answered "ok cool. let's continue" to a list that ended "Merge, then release packaging".
- **Overnight instruction (2026-11-30).** "i am going to bed. keep working." No one can recover the second board (192.168.200.235) overnight: put no test firmware on it until he is back. The office board is on USB and may be flashed. Do not play to any Sonos.
- **In flight on other branches.** `feat/recognition-ram`: internal RAM for song recognition (first round measured on boards: idle fine, a lookup with a listener leaves 23 bytes; second round moves the lookup's TLS memory to PSRAM). `spike/sendspin-source`: can Linecast be a Sendspin source for Music Assistant (his server: 192.168.200.162, version 2.10.14). Neither is merged.
- **Task 5, software done for the A1S (2026-11-30).** `scripts/package-web-installer build|verify|activate` on `feat/release-packaging`; read `docs/web-installer-release.md`. The packager runs its own clean build from a `git archive` of HEAD with `firmware/cfg.public.toml`, because Task 4's build runner does not exist. Open: five distribution decisions (every candidate is marked not distributable until they are recorded), the pinned client's erase behaviour, a hardware install, and `scripts/check`.
- **Decision: the web manifest lists four parts, not one merged image.** A merged image written at offset 0 blanks `nvs`. The parts are bootloader, table, blank otadata and app; `nvs`, `phy_init` and `ota_1` are not written. The merged file ships for manual tools and is recorded as erasing settings.
- **Decision: the release version is the `version` of `firmware/Cargo.toml`.** The board reports that value over Improv Serial, and ESP Web Tools compares it. A published version directory never changes, so each public release needs a version bump. The scheme itself is Doctor Biz's to confirm.
- **Earlier note on this task.** Task 5 on `feat/release-packaging` (`.worktrees/release-packaging`), A1S only: Task 4's two-board build runner does not exist, so the packager takes the existing A1S build. Next was: Merge `feat/web-redesign` to main on Doctor Biz's word. Then Task 5 (release packaging), Task 6 (installer page, which asks the update question) and Task 7 (browser install on real hardware, hosting choice). Task 4 (S3 port) is a separate item.
- **Follow-ups.** `scripts/ota-push` reports a wrong token as a connection reset. The second board's internal RAM low-water is about 27 KB. Eight harness scripts still default to `esp-shazam.local`.
- **Task 3b, software done (2026-11-30).** The commands are `0xE0` (read) and `0xE1` (set) on the Improv Serial link. `firmware/src/ota_auth.rs` holds the setting; `docs/usb-setup.md` section "Over-the-air updates" has the behaviour and the four hardware checks (7 to 10) still to run. Image: 1,670,288 bytes before, 1,676,832 after.
- **Decision: an adopted build token may be any text.** Earlier firmware accepted any non-empty `ota_token`. The seed rule adopts up to 1024 bytes without control characters other than a tab, so no working token is turned away; only tokens the board makes are 32 hexadecimal characters.
- **Decision: the build token is adopted only when nothing is stored.** A stored value this firmware cannot read stays `undecided` and needs USB: it may be an `off` written by a later record layout and read after a rollback. Boards from compiled-token firmware have nothing stored, so they are unaffected. This narrows the task's "Undecided adopts" wording; the independent review asked for it.
- **Not covered on hardware.** A stored network that becomes unreachable; a power cut inside one flash write; the real ESP Web Tools browser client; audio during a USB scan.
- **Decision: the record is an NVS string, not a blob.** ESP-IDF 5.5.5 replaces a string new-item-first, and its start-up repair then keeps the old or the new item. A blob replacement has a window in which that repair can drop both versions (`firmware/src/wifi_config.rs` cites the lines). The string holds the record as hexadecimal text. This reading of the source has not been run under power loss.
- **Decision: Wi-Fi starts before audio, in one serial setup phase.** `provisioning::run` serves Improv on the main task, under the task watchdog, with the boot deadline cancelled. It ends when a trial is saved, or for a provisioned board when the station has an address or 15 s have passed. The boot deadline is armed again for the rest of the boot.
- **Decision: one station owner at a time.** `provisioning::run` holds the station until the runtime starts; `net::LinkSupervisor` holds it afterwards and is the only retry loop for stored credentials. The Improv service borrows the station from the holder, on the main task.
- **Decision: log lines end in `\n`.** A binary-safe console needs the VFS line-ending translation off in both directions. Harness fixtures captured with `\r\n` are not rechecked against a board.
- **Decision from Doctor Biz (2026-11-30): the product is Linecast.** Asked "A2STREAM everywhere, or only on the pages?" he answered "everywhere i think", then chose "linecast" from a shortlist. Renamed: the pages, the network name (`linecast-<station MAC>`), the Improv device name, the mDNS instance and the stream name. Not renamed: the repository, crates, ELF and NVS namespaces. A web search found no audio product of that name; no trademark or domain check was made.
- **Open: scripts that default to `esp-shazam.local`.** The name is now `linecast-<station MAC>`. `retention-check`, `http-probe`, `stream-churn`, `fault-check`, `stream_check.py`, `stream_soak.py`, `encoder_fault_check.py` and `fault_check.py` still default to the old name and need HOST given.
- **Decision: credentials ride the restart in RTC memory.** A running board that receives new credentials replies "provisioning", keeps them in RTC no-init memory with a CRC, and restarts into setup mode through `health::restart(Reason::Planned)`. Setup mode tries them once and wipes the RTC copy. The person types the password once. This replaces Task 3's "store only the marker; the client resends" step. Nothing unvalidated reaches flash.
- **Hardware.** The A1S at 192.168.23.154 (MAC 70:4b:ca:87:1e:48) runs this firmware, ELF 19e61bc5, provisioned over USB. Any other board with compiled-in credentials updates over the air (`docs/usb-setup.md`).
- **Requirement from Doctor Biz (2026-11-30).** "we need to be able to update firmware without having access to usb". Done on `feat/wifi-import`: the first boot imports the old driver's saved credentials, and a pending image that cannot connect rolls back. Accepted on the A1S from its restored pre-migration flash; see the evidence file's "Update over the air from earlier firmware" section.

## Fit with the health supervisor (merged 2026-11-30, `docs/superpowers/plans/2026-11-29-health-supervisor.md`)

The plan predates the supervisor. Tasks 1 to 3 must keep these rules.

- **Waiting for setup is healthy.** An unconfigured board cancels the 120-second boot deadline and keeps feeding the task watchdog. It does not count a failed boot and never enters safe mode for lack of credentials.
- **One restart path.** The restart into setup mode calls `health::restart(Reason::Planned)`. No other code restarts the board.
- **Setup before safe mode.** Safe mode needs Wi-Fi. A board with no stored record enters setup, whatever the boot record says.
- **Stored credentials that stop working.** The supervisor restarts the board after ten minutes without an address and does not count it. Improv Serial must answer during that wait and after each restart, so USB repair always works.
- **Status.** `/api/health` and Improv "current state" must agree about whether the board is provisioned.

## Global Constraints

- Support Ai-Thinker ESP32-A1S Audio Kit with ES8388 v1 wiring and ESP32-S3-DevKitC-1-N16R8 with the PCBArtists ES8388 module.
- Public images contain no private credentials; public OTA starts disabled with no shared update token.
- One persisted Wi-Fi record replaces compile-time credentials; no fallback credential path.
- Preserve unrelated saved settings and the A1S partition layout. Explicit erase consent is separate from installation consent.
- Credentials travel over USB only, without server requests, browser persistence or logs.
- No workstation private config swaps, office AP changes, or unapproved hardware flash/erase actions.
- Use scripts/check, TDD, existing style and ABOUTME comments. Keep all failed evidence.
- No new framework, backend, account system, custom flasher or per-person firmware compilation.
- Match versioned artifacts to source, licenses, chip, flash settings and partitions before publication.
- Use this branch; ordinary work does not use worktrees. Delegate sequential tasks with clean contexts and explicit file ownership. Parent reviews, integrates and owns hardware actions.

## Review Focus

1. Serial data can contain log-like bytes, embedded newlines and fragmented frames: neither framing nor credentials may be corrupted or exposed (Tasks 1 and 3).
2. Power loss during replacement must leave the old or fully committed new record, never a torn or absent configuration; rejected writes preserve the old record and unrelated settings (Tasks 2 and 7).
3. A saved password may stop working after installation: USB repair must remain available without an audio startup or reconnect deadlock (Tasks 3 and 7).
4. Selecting S3 with an A1S attached, or vice versa, must not offer a successful installation; a matching chip alone must not claim correct codec wiring (Tasks 4–6).
5. Cached manifests and partially published releases must never mix image versions or make an unvalidated board installable (Tasks 5 and 6).

## Source map and dependencies

Read the approved spec and gotchas.md before each task. Tasks 1 and 2 are host-testable foundations; Task 3 consumes both. Task 4 supplies two board builds. Tasks 5 and 6 use their release identities. Task 7 gates actual installation and publication.

Existing contracts needing coordinated edits:

- `firmware/src/lib.rs`, `net.rs`, `config.rs`: Wi-Fi starts after capture, using compile-time credentials; the main thread supervises reconnects.
- `firmware/examples/wifi-throughput.rs` and `scripts/setup-linux`: also read or validate the old credential keys.
- `firmware/.cargo/config.toml`, `sdkconfig.defaults`, `partitions.csv`, `mise.toml`: classic-chip build assumptions.
- `mp3/build.rs`: asserts classic target and selects its C compiler.
- `core/src/ota_image.rs`: `inspect` accepts only the classic chip; `firmware/src/ota.rs` calls it.
- `scripts/i2s_iram.py`, `scripts/check`: classic target validation and one firmware build receipt.

All new commands below are implementation deliverables, not commands already available.

### Task 1: Bounded Improv protocol and provisioning state

**Files:** Create `core/src/improv.rs`, `core/src/provisioning.rs`, `core/tests/improv.rs`, `core/tests/provisioning.rs`; modify `core/src/lib.rs`; extend the existing fuzz harness with Improv seeds and a target.

**Interfaces:** `improv::Decoder::push(&mut self, byte: u8) -> Option<Result<Command, DecodeError>>`; `improv::encode(response: &Response) -> Result<Vec<u8>, EncodeError>`. `provisioning::Credentials::new(ssid: &str, password: &str) -> Result<Credentials, CredentialError>` owns private strings and exposes redacted Debug. `provisioning::Controller::handle(&mut self, event: Event) -> Vec<Action>` is pure logic. Firmware supplies transport, connection, persistence and time events; the controller produces replies and actions rather than accessing peripherals.

- [x] Write failing tests: split every legal packet at every byte; feed log noise, oversized/invalid packets, a bad checksum and a later valid packet. Assert recovery, bounded memory, exact checksum and response bytes. Test byte values 0x00, 0x0A and 0x0D without text conversion.
- [x] Write state tests: initial setup, already configured, invalid UTF-8/NUL, SSID over 32 bytes, password over 64 bytes, timeout, failed replacement, persistence failure, repeated requests and unknown command. Assert Debug and every error omit credentials. Do not derive Debug for command variants containing passwords.
- [x] Run `cargo test -p esp-shazam-core --test improv --test provisioning`; retain the expected missing-module RED result.
- [x] Implement protocol v1 from the official serial specification. Bound frames to the one-byte payload limit and abandon an incomplete frame after one second of inactivity. Support Wi-Fi settings, current state, device information and network scan requests; unknown optional commands get the standard unknown-command error. Bound scan results to 32 entries and terminate the response list. Limit a connection trial to 30 seconds; report failure without a committed configuration change.
- [x] Run the tests GREEN, then `scripts/fuzz-host` with the new target included. Review action ordering: success cannot precede connection and persistence; callbacks for a superseded trial cannot commit credentials.
- [x] Review and commit this unit with named files only.

### Task 2: Persist configuration without erasing working credentials

**Files:** Create `core/src/wifi_config.rs`, `core/tests/wifi_config.rs`, `firmware/src/wifi_config.rs`, `firmware/examples/provisioning-store.rs`; modify `core/src/lib.rs` and firmware module declarations.

**Interfaces:** Core `wifi_config::encode(&Credentials) -> Vec<u8>` and `decode(&[u8]) -> Result<Credentials, ConfigError>` define one versioned, bounded record. Firmware `wifi_config::Store::open(EspDefaultNvsPartition) -> anyhow::Result<Store>`, `load(&self) -> anyhow::Result<Option<Credentials>>`, `commit(&mut self, credentials: &Credentials) -> anyhow::Result<()>`. Use namespace `wifi_setup`, key `config`. Other modules receive credentials through this store, never through another fallback.

- [x] Write failing tests for round-trip byte limits, truncated records, invalid version, excess data and redacted errors. Run `cargo test -p esp-shazam-core --test wifi_config` and record RED.
- [x] Implement the record and store. Inspect the pinned NVS implementation before choosing calls: esp-idf-svc 0.53.0 `EspNvs::set_blob` explicitly erases the old key before setting it. Avoid that erase-first path. Use a narrowly wrapped, documented NVS write/commit operation: a rejected replacement preserves the old record; interrupted writes leave either the old or fully committed new record. Verify the guarantee against pinned IDF source/docs before accepting the implementation.
- [x] Add the on-device store example: write test-only configuration in an isolated namespace, read through the real adapter, replace, reboot and verify. Exercise allocation/write failure and interrupted replacement with real storage; never write test credentials to `wifi_setup` or erase all NVS. Preserve input and Sonos settings. (Written and compiled for the A1S; not run. The refused write uses a read-only handle; it does not fill the partition.)
- [ ] Run core tests GREEN and compile the example for both targets once Task 4 is available. Physical store tests remain an explicit Task 7 gate, never a mocked substitute. (Core GREEN and the A1S compile are done; the S3 compile waits for Task 4.)
- [x] Review and commit this unit.

### Task 3: Serial setup and the Wi-Fi lifecycle

**Files:** Create `firmware/src/provisioning.rs`, `firmware/src/serial.rs`, `docs/usb-setup.md`; modify `firmware/src/lib.rs`, `net.rs`, `config.rs`, `cfg.toml.example`, `web.rs`, `app.js`, `firmware/examples/wifi-throughput.rs`, `scripts/setup-linux` and their existing tests.

**Interfaces:** `serial::Transport` owns serial input and writes complete protocol frames under the same stdout lock used by firmware logging. `provisioning::run(modem: impl WifiModemPeripheral + 'static, sysloop: EspSystemEventLoop, nvs: EspDefaultNvsPartition) -> anyhow::Result<ConfiguredNetwork>` owns the initial Wi-Fi driver and Task 1 controller; `ConfiguredNetwork { station: net::WifiStation, hostname: String }` returns the configured connection. Keep ordinary runtime startup in lib.rs and start its current capture, web, Sonos and recognizer services after configuration. Only one owner may hold/change the station driver.

- [x] Add failing integration tests using real pseudo-terminals for fragmented binary traffic mixed with logs, including newline bytes and cancelled clients. Test a bounded transport adapter shared with firmware; retain actual UART byte verification for Task 7. Run through the existing uv harness runner and record RED. (The adapter's tests are Rust, in `core/tests/improv_transport.rs`; the host tool's are in the uv runner.)
- [x] Add controller regressions for offline boot, failed stored credentials and recovery after the client disconnects. Ensure setup remains available before starting audio or recognition. Define the reset boundary before coding live reconfiguration: use a controlled restart into setup mode and an explicit browser reconnect, rather than attempting to tear down unowned permanent threads. Store only the setup-mode marker before restart; the client resends credentials after reconnect. Explain this extra reconnect in the page. Never reboot merely on a read-only state or information query.
- [x] Implement serial transport with binary-safe line endings and complete-frame writes; inspect the pinned ESP-IDF VFS/stdout locking path. Do not install a second competing UART driver. Keep the protocol available online for information and the documented reconfiguration entry path. Clear the setup marker only after a successful committed setup; interruption stays recoverable.
- [x] Move Wi-Fi startup ahead of audio and load Task 2 credentials. Before applying credentials, set the driver to `WIFI_STORAGE_RAM` using pinned IDF's `esp_wifi_set_storage`; its default is `WIFI_STORAGE_FLASH`. The Task 2 record is the sole application credential source, with no driver-owned shadow copy. On success, reuse that station in the ordinary runtime; reconnect supervision retains its existing ownership. Generate `esp-shazam-` plus the six-byte station MAC in lowercase hex as hostname. Return the actual assigned IP URL through Improv. Report provisioning success as network success; keep audio startup errors distinct in logs and dashboard availability.
- [x] Remove compile-time Wi-Fi credentials and hostname as an alternate source. Update the throughput example and Linux setup workflow to provision over serial. Keep other build settings and private files untouched. Public release config uses an empty OTA token; existing token support remains for deliberately configured non-public builds. Replace the dashboard's build-file-centric OTA wording with the actual enabled/disabled state.
- [ ] Test rollback startup when Wi-Fi is absent: preserve pending-image rollback and the existing 60-second network-health requirement. Do not mark an image valid merely because serial setup responds. (The code keeps both: `ota::mark_valid_when_healthy` is unchanged and starts only in the runtime. The test needs a board.)
- [ ] Run targeted tests GREEN and `scripts/check --host`; compile A1S. Review, document the one-time Wi-Fi migration and commit. (All done except `scripts/check --host`, which the parent runs on a frozen tree.)

### Task 3b: Per-board update token and the install-time choice

**Files:** Create `core/src/ota_auth.rs`, `core/tests/ota_auth.rs`, `firmware/src/ota_auth.rs`; modify `core/src/improv.rs`, `core/src/provisioning.rs`, `firmware/src/provisioning.rs`, `firmware/src/ota.rs`, `web.rs`, `config.rs`, `system.html`, `app.js`, `scripts/improv_serial.py`, `scripts/ota-push`, `docs/usb-setup.md` and their tests.

**Interfaces:** `ota_auth::Setting` is `Undecided`, `Off` or `On(Token)`. `Token` is 32 lowercase hex characters from 16 random bytes, with redacted Debug and a constant-time comparison. The stored record is one NVS string in namespace `ota_setup`, written by the Wi-Fi record's no-erase path. Two vendor RPC commands on the Improv Serial link, numbered outside the standard's range: read the setting, and set it on or off. Setting it on returns the token once, over USB only. `POST /api/ota` checks the stored token. `scripts/improv-serial updates show|on|off` and `scripts/ota-push --token-file`.

- [x] Core, test-first: token format and comparison, record encode and decode, the setting's transitions, the build seed rule (a non-empty build `ota_token` is adopted once when the setting is `Undecided`), redaction.
- [x] Firmware: random token from the hardware generator, the store, the vendor commands, and the upload check reading the stored setting. `Undecided` and `Off` both refuse uploads. (Built for the A1S, release image and examples; no board has run it.)
- [x] Dashboard: show on or off and how to change it; never the token.
- [x] Host tool and `scripts/ota-push`: the token comes from a file, never from argv and never from logs. (`--token` is removed. `OTA_TOKEN` and `ota_token` in `cfg.toml` remain, so `scripts/ota-push HOST IMAGE` still works for workstation boards.)
- [x] Hardware: an update from the current firmware keeps working with the old token and no USB; turning updates off over USB makes a push fail; turning them on returns a new token that a push then needs.

### Task 4: Two board profiles and the S3 port

**Files:** Create `firmware/src/board.rs`, `firmware/sdkconfig.a1s.defaults`, `firmware/sdkconfig.s3.defaults`, `firmware/partitions-s3.csv`, `scripts/build-firmware`, `scripts/build_firmware.py`, `scripts/test_build_firmware.py`, `docs/hardware/esp32-s3-es8388.md`; modify `firmware/src/lib.rs`, `codec.rs`, `.cargo/config.toml`, `sdkconfig.defaults`, `Cargo.toml`, `build.rs`, `mp3/build.rs`, `core/src/ota_image.rs`, its callers/tests, `scripts/flash`, `scripts/i2s_iram.py`, `scripts/test_i2s_iram.py`, `scripts/check`, `mise.toml` and `.github/workflows/check.yml`.

**Interfaces:** `scripts/build-firmware --board a1s|s3` selects one profile and emits a JSON receipt naming its actual ELF, bootloader, generated sdkconfig, partition table, chip and flash parameters. `board` supplies compile-time peripheral construction, codec address and image chip identity. Change `ota_image::inspect` to require an explicit expected chip; update all callers without a legacy wrapper. Board identity comes from the build, never the uploaded image.

- [ ] Write failing profile tests: reject unknown/missing selections and contradictory MCU/target/config; keep outputs isolated by target/profile; validate partition alignment, non-overlap, slot bounds and unchanged A1S layout. Extend image tests to accept the matching chip and reject the opposite chip. Search every inspect caller and error variant reference before renaming.
- [ ] Record RED with `uv run python -m unittest discover -s scripts -p 'test_build_firmware.py'` and the focused Rust image tests.
- [ ] Confirm the S3 module's I2C address, LINE IN coupling, pin availability and USB/UART bridge from authoritative board/module documents and the physical assembly. Record an exact wiring table in the hardware guide. This is a physical prerequisite, not permission to guess a pin map; other tasks can proceed while it is unresolved.
- [ ] Implement one explicit board selection. Keep shared SDK settings; move classic-only settings into the A1S profile. For S3 use the pinned Kconfig's `CONFIG_ESPTOOLPY_FLASHSIZE_16MB=y` and `CONFIG_SPIRAM_MODE_OCT=y`; derive the remaining settings from pinned source and effective output. Retain fat LTO initially. Derive two equal OTA slots from the actual 16 MB capacity with the required NVS/PHY/OTA metadata regions; validate generated output rather than hard-code unreviewed offsets in this plan.
- [ ] Extend the pinned toolchain installation to both chips after checking espup's actual help. Select the C compiler matching each target in mp3/build.rs; verify the executable from IDF build metadata, not an invented tool name. Extend IRAM checks using actual S3 symbols and sections; do not disable the check on S3 or weaken A1S expectations. Retain linked MP3 placement checks.
- [ ] Make scripts/flash consume the build receipt for either board. Preserve the existing A1S default and public script behavior where it remains meaningful; hardware profile selection is not automatic codec detection. Examples using A1S-only fixture pins must reject S3 explicitly instead of compiling misleading tests.
- [ ] Run profile/image tests GREEN, build both ordinary images, and extend scripts/check --firmware and hosted CI to collect independent receipts for both builds. Run the canonical checks; no S3 hardware claim follows from compiling. Review and commit.

### Task 5: Public flash bundles and release manifest

**Files:** Create `scripts/package-web-installer`, `scripts/package_web_installer.py`, `scripts/test_package_web_installer.py`, `docs/web-installer-release.md`, `installer/releases/schema.json`; extend `scripts/check-harnesses` and canonical receipt inventory for installer inputs.

**Adapted 2026-11-30: A1S only.** Task 4 has not run, so there is no S3 profile and no build receipt. `--board` accepts `a1s` only. `build` takes no `--build-receipt`: it exports HEAD, builds it with `firmware/cfg.public.toml` and reads the outputs of that build. A `verify` command checks a candidate. Steps below are ticked for the A1S only; "both" and "two" read as "the A1S".

**Interfaces:** `scripts/package-web-installer build --board a1s|s3 --build-receipt PATH --out DIRECTORY` validates the build receipt and emits an unpublished candidate: merged flash binary, one-chip ESP Web Tools manifest, source/license bundle and `release.json`. `scripts/package-web-installer activate --release PATH --acceptance PATH --catalog PATH` validates software and hardware receipts for those exact bytes before updating the public catalog. The catalog contains version, revision, board, hashes, URL paths and acceptance-evidence references. Candidate creation never requires acceptance of hardware that has not yet been flashed; public activation does.

- [x] Write failing build tests rejecting a private or dirty build input, mismatched chip, oversized app, bad offset/header, missing bootloader, missing source/license artifact and stale hashes. Activation tests reject missing hardware acceptance while candidate creation works without it. Test that both public configurations have empty credentials and OTA token, without ever reading the workstation's private cfg.toml.
- [x] Record RED with `uv run python -m unittest discover -s scripts -p 'test_package_web_installer.py'`.
- [x] Add a factory-migration regression from Kata 71b3: old nonblank app bytes occupy the future otadata region. A first-install bundle initializes that metadata; an ordinary update preserves active selection and rollback history. Test artifact offsets and actual bytes, not just manifest names; use the November 11 installation receipts as the real failing/corrected case. (Done on a flash model built from the receipts' layout and offsets. The private factory backup was not read.)
- [x] Implement a clean source export and build path using an explicit public config in a separate temporary build directory, without modifying the checkout or private config. Reuse the Task 4 build runner. Verify the installed espflash/esptool command help before choosing conversion/merge flags. Inspect generated headers and partitions, including boot/OTA selection on erased flash; use the project's actual IDF bootloader and flash settings.
- [ ] Publish version directories as immutable sets. Build manifest paths from validated relative artifact paths; reject traversal and external URLs. Hash every public artifact; a catalog update is the final publish operation. A partial upload leaves the prior catalog usable. Set `new_install_prompt_erase` explicitly and test the pinned client's actual erase behavior; never describe a merged image as settings-preserving without proving which sectors it writes. (Open: no client is pinned until Task 6, so its erase behaviour is untested. Everything else in this step is done; `docs/web-installer-release.md` proves the written sectors from offsets.)
- [ ] Resolve the retained MP3 distribution-source/relinking requirements before marking a bundle distributable. Include the exact matching source and notices; retain a failed or missing acceptance as unavailable rather than making a placeholder image installable. (Open: the source bundle, notices and hashes are mechanical and done. Five requirements need Doctor Biz's decision; until then `release.json` says `distributable: false` and `activate` refuses.)
- [ ] Run tests GREEN, inspect two real public-config bundles and run scripts/check --host. Review and commit. (Open: tests are green and one real A1S bundle was built and inspected. `scripts/check` is the parent's to run.)

### Task 6: Public installer page

**Files:** Create `installer/index.html`, `installer/style.css`, `installer/app.js`, `installer/package.json`, `installer/package-lock.json`, `installer/README.md`, `test/web-installer.test.cjs`, `test/web-installer.browser.spec.js`; modify `scripts/check` to run installer checks. Use a small dependency bundling step; no application framework.

**Interfaces:** `loadCatalog(url)` validates Task 5's catalog; `selectBoard(boardId)` selects its one-chip manifest; `renderRelease(release)` offers installation only for an available validated release. ESP Web Tools owns flashing and the standard Improv Wi-Fi UI. The page owns hardware guidance, state/error copy and the reset/reconnect instructions from Task 3.

- [ ] Pin the current verified ESP Web Tools release and a browser-test runner in the lockfile, checking official docs before writing integration code. Bundle the client locally so third-party scripts cannot observe provisioning credentials at runtime.
- [ ] Write failing Node/browser tests for both choices, chip-specific manifests, unsupported/HTTP contexts, failed catalog loads, malformed paths, stale hashes/version references, unavailable S3, user-cancelled connection and the erase disclosure. Test a mixed/partial release catalog fails closed. Use a local real HTTP server and real release fixtures; do not simulate a successful flash with fake serial hardware.
- [ ] Record RED with `node --test test/web-installer.test.cjs` and the browser runner selected above.
- [ ] Implement a plain responsive page: board selection and hardware checklist, version, Install/Connect controls, Wi-Fi setup guidance, dashboard handoff and repair help. State 2.4 GHz scope, effective build defaults, experimental MP3 limits and the public OTA policy. Explain a data-capable cable, adequate supply and the validated USB connector/boot controls for each board. Do not publish unconfirmed S3 wiring.
- [ ] Keep all release metadata as text, never executable HTML. No analytics, credential fields outside the provisioning client, browser secret storage or upload endpoints. Do not invent product screenshots or advertise unimplemented support. Follow Sites source/publication guidance only when hosting is selected; keep the source in this repo.
- [ ] Run tests GREEN, preview with real browser QA and accessibility checks, then scripts/check. Browser serial permissions and physical flash results belong to Task 7. Review and commit.

### Task 7: Hardware acceptance and public publication

**Files:** Create `scripts/web-install-check`, `scripts/web_install_check.py`, tests for receipt validation, and `docs/audit-evidence/2026-11-07/web-installer/` acceptance records (use the actual execution date if later). Update `installer/releases/`, `README.md`, the hardware guide, plan state and Kata p6s9 with measured evidence.

**Interfaces:** `scripts/web-install-check --board a1s|s3 --release PATH --out DIRECTORY` checks artifact identities and records separate manual browser checkpoints, UART observations, device state and verdicts. It must reject incomplete evidence; it does not assert a browser action occurred because a person opened a URL.

- [ ] Write failing receipt tests for wrong image/chip/board, missing manual checkpoints, wrong password marked successful, absent persistence verification, missing audio evidence and incomplete cleanup. Run RED, implement validation and run GREEN.
- [ ] Parent identifies the physical boards and ports, retains current settings/recovery images, and presents the exact proposed flash/erase scope for hardware authorization. Existing approval of a design does not authorize erasing an unidentified attached device. Do not erase office credentials or reset a speaker's unrelated session.
- [ ] Serve the real candidate page over HTTPS and manually install on each board through a supported browser. Retain installed image identity, port/transport and the user's actual erase choice. Provision, power-cycle, reconnect, open the dashboard and compare saved unrelated settings. Capture password-failure, interrupted-setup, stopped-working-network repair and replacement-power-loss results. Verify raw serial packet bytes under ordinary logging.
- [ ] Measure both boards with the existing real stream and Sonos checks: input levels, decode counts, stack/heap headroom and clean shutdown. S3 must meet p6s9's feature, at-least-100-KB-free-internal-RAM-under-Sonos and OTA round-trip/rollback gates using a separately authorized private test configuration; restore the exact public image afterward. Public OTA remains disabled. Keep partial passes and original failures separate.
- [ ] Run scripts/check for the final candidate, review all changes independently and verify public source/license/relinking artifacts. Never close p6s9 or declare this scope complete with an unvalidated S3 image.
- [ ] Select the public HTTPS host with Doctor Biz, then publish immutable artifacts and page before activating the accepted releases with Task 5's packager. Public audience is authorized; actual hosting choice remains open. If Sites is selected, use its native publication workflow and request public audience explicitly. Verify the deployed page, asset hashes, manifests, download paths and real browser install from the public URL.
- [ ] Commit final evidence and documentation, report the actual deployed URL and both board verdicts, and leave any unpassed gate explicit.

## Handoff

Plan self-review must check every approved spec section against these tasks, all cross-task names, each Review Focus test, and the unchanged scope. The implementation method already supplied is sequential clean-context subagent work; no competing implementations are needed. Parent owns integration, canonical verification and all hardware/publication actions.

Next step: Doctor Biz reviews this plan. After approval, begin Task 1 and preserve this checklist in commits. Pause only dependent hardware work if a physical prerequisite is missing; continue independent host/page work without claiming the hardware gates passed.
