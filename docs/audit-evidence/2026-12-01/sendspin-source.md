# Sendspin source: first run on a board, 2026-12-01

Board: office A1S, MAC 70:4b:ca:87:1e:48, 192.168.23.154. Image: ELF sha256 `db4e7daedb56552c…`,
1,760,240 bytes, built from `11c6e84` with recognition off. `scripts/check` passed 28 of 28 on `11c6e84`.

The peer was aiosendspin 11.0.0's server, the library Music Assistant 2.10.14 uses, run on the
workstation by `scripts/sendspin-interop --device`. No Music Assistant server took part.
Raw logs are private: `../esp-shazam-evidence/2026-12-01-sendspin/`.

| Step | Command | Result |
| --- | --- | --- |
| Update, feature off | `scripts/ota-push 192.168.23.154 app-sendspin.bin --token-file FILE` | Valid after 60 s. `/api/metrics` `sendspin` is null. Internal RAM 48,979 bytes free. |
| Switch on | `POST /api/sendspin {"enabled":true}` | `state: listening`. The start-up self-test of the mbedTLS primitives passed (no `fault`). |
| Real server library, 60 s | `scripts/sendspin-interop --device 192.168.23.154 --seconds 60` | All six checks pass: connect, approve, signal, stream, stop, close. |
| Stream | same | 704 chunks in 59.96 s (11.725 per second), 48 kHz, 16 bit, 2 channels, 60.08 s decoded. Timestamps 105 to 233 ms behind the server clock, mean 123 ms. No noncompliance logged. |
| Board during the session | `GET /api/metrics` | Internal RAM 38,467 bytes free, largest block 32,768, window low 37,879. Thread stack 3,592 bytes free of 8,192. `skipped_frames: 0`. Capture overflows, restarts and discontinuities flat. |
| Switch off | `POST /api/sendspin {"enabled":false}` | `state: off`; `sendspin` null again. |

The session costs about 10 KB of internal RAM on this board while the feature is on.

## Unexplained

Six seconds after the first switch-on, before the test ran, the board already reported one
session: `connected`, `synced: true`, clock error about 1.2 ms, not approved. The test then got
HTTP 503 because the single session slot was taken. After switching off and on, nothing connected
before the test did, and nothing reconnected in the 20 s after it. No test process was left
running on the workstation. Something on the office network speaks Sendspin and found the board
by mDNS; which host is not known. The feature is off on this board again.

This is the single-slot weakness the security review recorded, seen in practice.

## Not covered

- Music Assistant itself: discovery, approval, the Live Input, playback on a player, autostart.
- Audible audio: the input was silent (peak 240 of 32,767).
- Pairing with a token; Wi-Fi loss; a session longer than a minute; Sonos playing at the same time.
