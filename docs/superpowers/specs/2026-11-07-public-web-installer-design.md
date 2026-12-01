# Public browser installer

Status: approved by Doctor Biz on 2026-11-07, including the public OTA default.
Implementation plan awaits review; no implementation or publication yet.

## Goal and agreed scope

Anyone with supported hardware can install esp-shazam from an HTTPS webpage,
configure their own Wi-Fi over USB, and open the board's dashboard without a
Rust toolchain. Doctor Biz selected a public installer supporting both boards:

- Ai-Thinker ESP32-A1S Audio Kit, using the implemented ES8388 v1 wiring.
- ESP32-S3-DevKitC-1-N16R8 with the PCBArtists ES8388 module.

The second target requires the port tracked by Kata p6s9. Its wiring, codec
address and input coupling still need confirmation. An ESP32 chip match cannot
identify an Audio Kit revision or the external codec wiring. The page must ask
people to check their board against the documented hardware before installing.

## Recommended approach

Use a static installer page with ESP Web Tools and firmware implementing Improv
Serial. Bundle a pinned client dependency with the site. Host firmware and its
manifest on the same origin. No account, server-side firmware compilation or
credential collection is needed.

A custom Web Serial flasher would add flash and provisioning code we would need
to maintain. Building a firmware image for each person's credentials would add
a server handling passwords. Neither is needed for this flow.

## Installation flow

1. Choose A1S or S3. Show the exact supported hardware, wiring or connector
   guidance, a data-capable USB cable, adequate power, and boot-mode instructions.
   Explain that installation replaces firmware; show an explicit erase choice
   with its effect on saved settings.
2. Show the release version and supported-browser check. An unsupported browser
   gets instructions rather than an install button that cannot work.
3. Connect and install through ESP Web Tools. Restrict the selected manifest to
   the selected chip family. Do not claim this validates the codec or board wiring.
4. After boot, use Improv Serial to supply Wi-Fi credentials. Report connection
   failure and allow correction without reflashing. The board saves the new
   credentials only after a successful connection; a failed replacement must not
   discard the last working configuration.
5. Return the board's reachable local URL through Improv and offer to open it.
   Keep the USB route available to repair Wi-Fi settings later.

Wi-Fi setup supports the existing station's open-network and WPA2-Personal
scope on 2.4 GHz. Enterprise authentication is outside this first version.

## Configuration boundary

Wi-Fi credentials move from compile-time config to one persisted device record.
Remove the compile-time credential path rather than retaining two sources.
Existing installations update over the air without a USB step (changed by Doctor
Biz on 2026-11-30: updates must not need USB access). The first boot imports the
credentials the earlier firmware's Wi-Fi driver saved, once, and saves them only
if they connect; otherwise the pending image rolls back. This is a one-time
import, not a second credential source. Preserving other NVS settings is
separate from Wi-Fi migration.

Give each device a stable hostname with a device-specific suffix so multiple
public installs do not all claim esp-shazam.local. Report the actual IP URL for
setup so success does not depend on mDNS on the host computer.

The existing device settings page remains the place for output format, buffer,
input gain and autoplay. Keep experimental MP3 limits visible. Recognition and
policy timings remain release build choices in this first version; the installer
must document their effective defaults rather than imply they are configurable.

Public-release OTA policy (changed by Doctor Biz on 2026-11-30: "we want to be
able to update over the air" and "the initial flash, the user can choose"): the
person chooses at the first install whether the board accepts updates over the
air. No shared token is in the image.

- Yes: the board generates its own random update token, stores it next to the
  Wi-Fi record and returns it over USB. Updates need that token.
- No: the board stores "off" and refuses updates over the network.
- The choice changes later over USB only. Holding the cable is the authority.
- The dashboard shows whether updates are on. It never shows the token.
- A build made with a private `ota_token` adopts it as the stored token on its
  first boot, so boards built at the workstation stay updatable without USB.
  After that the stored record is the only authority.

The token still travels over plain HTTP on the local network. Transport
security belongs to the OTA validation and management security work.

Credentials travel from the browser to the attached board over serial. Do not
send them to hosting, analytics, URLs, browser storage or logs. Treat access to
the board's physical USB port as authority to change its Wi-Fi configuration.
This is not a claim that ordinary NVS is encrypted at rest.

## Firmware lifecycle

Add a bounded Improv parser with host-testable packet and state logic. Share the
existing Wi-Fi owner; do not let a provisioning thread and reconnect supervisor
change the station independently. Serialize protocol replies with UART logging
so log bytes cannot split protocol packets. Never log credentials.

An unconfigured board stays available for serial setup without starting audio,
recognition or Sonos work. After configuration, enter the ordinary runtime.
Reconfiguration needs a defined stop/restart boundary that releases streams and
resources before changing the network. Limit parser buffers, command handling
and connection attempts; malformed input must not reset or wedge the device.

Keep successful connection, persisted configuration and operational startup as
separate outcomes. Provisioning success must not conceal an audio startup failure.
Check first-install and OTA rollback behavior against time spent unconfigured.

## Two firmware targets and release packaging

Select board pins, chip identity, PSRAM setup and flash partitions at build time.
Share application code and provisioning logic. Preserve the A1S partition layout;
define the S3 layout against its 16 MB flash and verify its 8 MB octal PSRAM.
Use the selected chip identity for OTA validation even though public OTA starts
disabled. Confirm the S3 serial transport and boot controls on actual hardware.

Generate each installer manifest and flash bundle from the same build. Use the
project's ESP-IDF bootloader and effective flash parameters, including the A1S
80 MHz setting. Do not copy the offsets or 40 MHz defaults from a generic web
installer example. Inspect image headers and partition bounds before publishing.

First installs must initialize OTA metadata even when a previous factory app
occupied that region. A November 11 A1S install left old factory bytes at
0x10000, requiring a one-time otadata reset before the bootloader created a
valid slot record (Kata 71b3). Routine updates must respect existing selection
and rollback state without an unconditional metadata erase; see
docs/audit-evidence/2026-11-11/a1s-install.md.

Public artifacts must come from a clean build with explicit public configuration,
never from the workstation's private cfg.toml or a device flash dump. Include
version, source revision, artifact hashes, matching source and dependency/license
notices. Existing MP3 distribution requirements remain release prerequisites.

The page can represent both targets during development, but it must not offer an
S3 install until the S3 image passes its gates. Both working targets are required
to call the requested scope complete. Hosting destination remains undecided;
the static page must not depend on a particular hosting provider.

## Verification and acceptance

Use TDD for provisioning, persistence and packaging changes. Unit tests cover
packet boundaries, checksums, invalid lengths, byte-based Wi-Fi limits, state
transitions, retries and redaction. Integration tests exercise real persistence
and the serial transport; no mocked end-to-end success paths.

Browser checks cover hardware selection, correct manifests, unsupported contexts,
cancelled port access, install failures and erase disclosure. Run scripts/check
with the appropriate checks extended for both firmware targets.

On each physical board, use the actual HTTPS page and browser to install from
USB, provision Wi-Fi, open the dashboard, power-cycle and reconnect. Test a wrong
password, interrupted setup and network replacement. Verify input capture,
streaming, Sonos, and stack/RAM headroom after adding provisioning. Retain failures
and exact image identities. The S3 port also keeps p6s9's OTA rollback and memory
acceptance requirements; USB install alone does not close that ticket.

No connected board is flashed or erased during design work. Physical validation
and public artifact publication are separate from writing the page.

## References

- ESP Web Tools: https://esphome.github.io/esp-web-tools/
- Improv Serial protocol: https://www.improv-wifi.com/serial/
- Current firmware: firmware/src/lib.rs, config.rs, net.rs and input_gain.rs.
- Flash contract: scripts/flash and firmware/partitions.csv.
- S3 hardware and acceptance: Kata p6s9, including its October 21 ES8388 decision.
