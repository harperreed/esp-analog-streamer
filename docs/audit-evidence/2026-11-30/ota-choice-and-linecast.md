# Update choice, the Linecast name and the new pages: hardware acceptance, 2026-11-30

Image: ELF sha256 `d7bae23020fa9346…`, 1,690,480 bytes, built from `c09a6a5`.
`scripts/check` passed 28 of 28 stages on `c09a6a5`.

Boards:
- **Office A1S**, MAC 70:4b:ca:87:1e:48, 192.168.23.154, on `/dev/ttyUSB0`.
- **Second board**, 192.168.200.235, another site, reached over Tailscale. Doctor Biz asked for the
  push and was next to the board ("i am nearby that one"), so it went ahead of the office run.

Raw logs are private: `../esp-shazam-evidence/2026-11-30-ota-choice/` and
`../esp-shazam-evidence/2026-11-30-remote-board-update/linecast/`. The office board's new update
token is in the first folder, mode 600.

## Second board (192.168.200.235)

| Step | Command | Result |
| --- | --- | --- |
| Update with the compiled token | `scripts/ota-push 192.168.200.235 app.bin` | Restarted into the image in 9.2 s. `valid` after the 60 s network rule. |
| Token carried over | `GET /api/ota` | `"setting":"on"`, `"enabled":true` |
| Second update, same token | `scripts/ota-push` again | Accepted; restarted in 7.1 s. |
| Settings | `GET /api/sonos` before and after | Speaker, autoplay, buffer and format unchanged. |
| Pages | `GET /` | Title and bar read Linecast. |
| Memory | `GET /api/metrics` | Internal RAM 27,563 bytes free, window low 27,331, with MP3 selected. It was 31,607 free after the morning update. |

## Office board

| Step | Command | Result |
| --- | --- | --- |
| Update with the compiled token, twice | `scripts/ota-push 192.168.23.154 app.bin` | Both accepted. `"setting":"on"` after the first. |
| Name over USB | `scripts/improv-serial info` | `firmware=Linecast version=0.1.0 chip=ESP32 name=linecast-704bca871e48` |
| Read the setting | `scripts/improv-serial updates show` | `updates=on` |
| Turn updates off | `scripts/improv-serial updates off` | `updates=off`; `GET /api/ota` shows `"setting":"off"`, `"enabled":false`. |
| Push while off | `scripts/ota-push` | Refused before the upload, with the instruction to turn updates on over USB. A bare `POST /api/ota` answers 403. |
| Turn updates on | `scripts/improv-serial updates on --token-file FILE` | `updates=on`; the file is mode 600, 33 bytes. |
| Push with the old token | `scripts/ota-push` | Refused. The tool reports `Connection reset by peer` instead of the board's 401. |
| Push with the new token | `scripts/ota-push --token-file FILE` | Accepted; restarted in 7.3 s. |
| Tokens in the log | `scripts/serial-log 75` across a boot and an update | Neither the new nor the old token occurs in 425 lines. |
| Soak | `scripts/stream-soak 192.168.23.154 --seconds 900 --listeners 2 --path /stream.flac` | PASS. Both listeners decoded 900.0 s with no skips or discontinuities; capture counters flat; internal RAM window low 46,295 bytes. |

## Not covered

- **The pages on a real phone without the web face.** Doctor Biz has the second board's page to look at.
- **A raw UART capture during `updates on`.** The reply carries the token on the wire by design.
- **Power loss during the token write.** It uses the Wi-Fi record's write path, tested for that record only.
- **The browser installer.** The choice was made with `scripts/improv-serial`.

## Follow-up

- `scripts/ota-push` should report a wrong token as such. The board closes the connection while the
  client is still sending, so the 401 is lost.
