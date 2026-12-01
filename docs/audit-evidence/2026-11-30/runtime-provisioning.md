# Runtime Wi-Fi provisioning: A1S hardware acceptance, 2026-11-30

Board: Ai-Thinker ESP32-A1S, MAC 70:4b:ca:87:1e:48, on `/dev/ttyUSB0`, address 192.168.23.154.
Image: ELF sha256 `19e61bc548f80f03…`, 1,667,648 bytes (82 % of the slot), built from `ddd2d76`.
The image's embedded version string read `dce6b40`; the build did not refresh it.

Raw logs, the 4 MB flash backup (sha256 `d6b960227b932931…`) and the soak output are private:
`../esp-shazam-evidence/2026-11-30-runtime-provisioning/`.

Doctor Biz approved the flash and Sonos playback on 2026-11-30 ("yes and you can play in the
sonos, nobody is there right now").

## Results

| Step | Command | Result |
| --- | --- | --- |
| Store check, first run | `scripts/flash --example provisioning-store`, `scripts/serial-log 120` | FAIL at the last case only. Its inventory checksum depended on NVS listing order. All 20 cut replacements held. |
| Store check, after `ddd2d76` | same | `RESULT PASS`: write-read, replace, refused-write, reboot, cut-replacement (20 cuts), other-settings-kept. |
| Production flash | `scripts/flash` | No erase. Board came up unprovisioned. |
| State, unprovisioned | `scripts/improv-serial state` | `state=ready` |
| Device information | `scripts/improv-serial info` | `firmware=esp-shazam version=0.1.0 chip=ESP32 name=esp-shazam-704bca871e48` |
| Scan | `scripts/improv-serial scan` | 19 networks, each name once. |
| First setup | `scripts/improv-serial provision --credentials-file FILE` | `provisioned url=http://192.168.23.154` after 3.8 s, no restart. |
| Health | `GET /api/health` | `"mode":"normal"`, `"provisioned":true`, capture ok, encoder healthy. |
| Saved settings | `GET /api/sonos` before and after | Speaker, format, buffer and autoplay unchanged. |
| mDNS name | `GET http://esp-shazam-704bca871e48.local/api/health` | 200 |
| Wrong password, runtime up | `provision` with a wrong password | `FAIL  the board reports: unable to connect` after 21.8 s. Board restarted once (`last_reset: software`, no failure counted) and rejoined the stored network. |
| State, runtime up | `scripts/improv-serial state` | `state=provisioned url=http://192.168.23.154`; the board did not reset. |
| Re-provision, runtime up | `provision` with the right password | `provisioned` after 5.4 s through the RTC carry and one restart. |
| Power-on reset | `scripts/serial-log 40` | `setup: provisioned=true carried_settings=false`; rejoined. The password does not occur in the boot log. |
| Soak | `scripts/stream-soak 192.168.23.154 --seconds 900 --listeners 2 --path /stream.flac` | PASS. Both listeners decoded 900.0 s, no skips or discontinuities. Capture counters flat. |
| Health after soak | `GET /api/health` | `healthy_for_s: 926`, `boot_count: 1`, no failure. |
| Memory after soak | `GET /api/metrics` | Internal RAM low-water 47,363 bytes (48.0 KB before this change). Stack free: listener 1,800, metrics 1,808, encoder 5,472, HTTP 6,560 bytes. |
| Over-the-air update | `scripts/ota-push 192.168.23.154 app-production.bin` | Restarted into `ota_1` in 7.7 s. `pending_verify` at 5 s and 35 s, `valid` at 80 s. |
| Sonos | `POST /api/sonos` discover, play, stop | `playing` on the selected speaker for 60 s with `last_error: null`, then `stopped`. |

`capture.queue_overflows` reads 8 from start-up. The 2026-11-29 soak shows the same 8, so the
new start-up order did not add it.

## Update over the air from earlier firmware

Run after Doctor Biz required updates without USB. The board was first restored to its
pre-migration flash backup with `espflash write-bin 0x0` (health-supervisor firmware, compiled
credentials, the driver's saved copy).

| Step | Command | Result |
| --- | --- | --- |
| Probe image | `cargo +esp build --release --features wifi-import-probe`, `scripts/ota-push` | The image ignored the saved credentials and restarted. The board was back on the earlier image and its network within 90 s; `running: ota_0`, `valid`. |
| Real image, ELF `9de8371dcecdcbe0…` | `scripts/ota-push 192.168.23.154 app-import.bin` | Restarted into the new image in 7.3 s, `"provisioned":true`. `valid` after the 60 s network rule. Sonos settings unchanged. |
| First restart afterwards | `scripts/serial-log 35` | `wifi: removed the driver's stored copy of old credentials`; rejoined from the stored record. The password does not occur in the log. |
| Second restart | `scripts/serial-log 25` | No removal line; rejoined. |

Not covered: saved credentials that are present but no longer connect. That path shares the
restart with the probe case.

## Not covered

- **A stored network that later becomes unreachable.** The board saves only credentials that
  connected, so this state needs an access point to go away. The office network is not ours to
  change.
- **A power cut inside one flash write.** The store check cuts with `esp_restart`, which lands
  between flash operations. A switched supply is needed for the rest.
- **The browser.** ESP Web Tools and its Improv dialog were not used; `scripts/improv-serial`
  stood in for the client. Whether the browser's port open resets the board is not known.
- **Main task stack headroom.** `/api/metrics` does not report it.
- **Audio during a USB scan** with a stream playing.
