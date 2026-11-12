# A1S installation and fresh-layout initialization

Doctor Biz confirmed the attached A1S Audio Kit and authorized replacement of
its factory firmware and partition layout on November 11. This records initial
commissioning, not Sonos playback or power-loss recovery acceptance.

## Candidate and checks

- Checkout: fc081d6, branch wip/sonos-power-recovery; no production source edit.
- Approved/running ELF SHA-256:
  dddd602b5da619ec00e088fcd64b6a6ea26c1d7cd7bc1a5d8399fe8750050819.
- App image: 1,602,816 bytes in a 2,031,616-byte OTA slot; ESP-IDF 5.5.5
  bootloader, project partition table, 4 MB flash and 80 MHz header.
- All 28 canonical stages passed in target/check-logs/run.Erv5qFvz:
  run.status=complete, exit-code=0. Existing HTTP-fixture BrokenPipeError
  tracebacks remain in harnesses.log; that fixture's tests passed.
- The image's nominal app version is 67221f0-dirty. That metadata is not used
  as a current Git revision attestation; device identity matches the exact ELF.
- Private build config is unchanged: hostname analog-streamer, recognition
  off, default input gain 0 dB, existing Wi-Fi and OTA credentials. The saved
  Wi-Fi appeared on 2.4 GHz/channel 6 in the workstation's existing scan cache.
  Credentials, factory flash and raw UART remain private and uncommitted.

## Recovery backup and identification

ESPFlash identified /dev/ttyUSB0 as classic ESP32 revision 3.1 with 4 MB flash.
The full 4,194,304-byte factory backup matched the device's MD5 and was separately
hashed locally:

- SHA-256: 9bf7d88933f91eae99175f07314d28dc957097e4d27f566ff2dd7547a2eeacf6.
- MD5: eae9457d6278a66fcd2b787aa34b02fe.

The pinned SDK partition parser confirmed the old layout: NVS at 0x9000,
PHY at 0xf000, and one 1 MB factory app at 0x10000. The verified backup is
target/kata-hardening/nov11-board-setup-xxo6w_3o/factory-flash.bin.

## Initial install result and correction

The frozen candidate was flashed with the project's normal bootloader/partition/
frequency parameters and default flash verification. Native startup found 8 MB
PSRAM (4 MB mapped), configured and read back the ES8388, joined Wi-Fi at
192.168.23.154, and reported the approved ELF hash. No panic was observed in
the 75-second startup capture.

The first boot also failed OTA metadata validation: the new otadata region
0x10000..0x12000 still held old factory-app bytes. The bootloader fell back to
ota_0 and the API reported running_state=unknown, validated=false. Keep that
failed initialization receipt; successful audio transport does not erase it.

Pinned ESP-IDF bootloader_utility.c:387-464 and set_actual_ota_seq:489-507
establish the empty-metadata initialization behavior. After checking the image,
idle local state and frozen partition table, only the new 8 KB otadata partition
was erased. No NVS or app partition was erased. On the next boot the bootloader
wrote ota_seq=1 and VALID; the invalid-metadata error disappeared and saved
Sonos config was unchanged. Final /api/ota reports ota_0, valid, validated=true.
The reusable install-path fix remains open as Kata 71b3. This one-time factory
migration is not a procedure for ordinary updates with active rollback history.

Remaining native messages: expected 4-of-8-MB PSRAM mapping, legacy I2C-driver
notice, and initial RF full-calibration fallback. ESPFlash also warned that
monitor options were ignored; startup was captured separately. No device panic
was observed in either retained capture. These observations are not a soak test.

## Final bounded transport check

Both the initial and corrected boots passed separate five-second FLAC decodes.
Each produced exactly 240,000 stereo 16-bit sample frames, with an empty decoder
error log and no increases in queue overflows, dropped frames, read errors,
restarts, discontinuities or health-restart requests during that interval.

Final boot: 3efc0b349871a65c631fc7fd68b4b58d. Listener slots returned to idle.
Capture reports eight startup queue overflows; that nonzero startup count is
retained, not described as a clean-startup pass. Quiet-input transport/decode
checks do not establish music fidelity, source continuity or Sonos acceptance.

## Sonos and remaining baseline

Sonos was initially disabled with no selected player. Initial setup enabled
control (autoplay remains off) and discovered one coordinator, Positive Youth + 4.
Read-only observations found STOPPED/OK on another source. No source change,
speaker Play/Stop, volume or grouping command was sent. No destination is saved.

Input readings remain quiet. Playback testing needs the intended audio source
and confirmation of the speaker target. The actual power-removal/recovery
baseline and 73qa's automatic recovery implementation remain unrun/unimplemented.

Private receipts and raw evidence: target/kata-hardening/nov11-board-setup-xxo6w_3o/,
including backup.json, candidate.json, flash.json, startup.json, postflash-api.json,
initial-sonos-discovery.json, speaker-readonly.json, ota-initialize.json,
initialized-flac-smoke.json and final-api.json. Original failed initialization
and corrected boot are separate artifacts.
