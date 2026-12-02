# Linecast as a Sendspin source for Music Assistant

**Goal:** Linecast appears in Music Assistant as a Live Input. The person picks a player or group there, and Music Assistant starts it when Linecast reports audio.

**Why this route:** Doctor Biz asked on 2026-11-30 for Music Assistant automation "like sonos: pick a speaker set, play when it detects audio", then pointed at https://www.music-assistant.io/plugins/sendspin-source/. That plugin does both. His server is 192.168.200.162, version 2.10.14.

**State:** Started 2026-11-30. Compactions: 0.

## Now

- **Task 3 started, 2026-12-01 (second board at home, Music Assistant 2.10.14, approved by Doctor Biz):** `feat/sendspin-source` at bce8401 went on over the air, recognition off. Music Assistant found the source and played it to a Sonos group. The session is unpaired: the board shows no pairing token yet (Task 4). The board skipped 142 frames in the first ten minutes and none in the next minute, while Doctor Biz still heard dropouts; the cause is not found. Internal RAM: 30.9 KB idle with Sendspin off, 20.1 KB while streaming, low 13.5 KB. Music Assistant re-encodes to AAC for the Sonos group. The image's version label read `5a94d10-dirty`: a stale build stamp, the source was clean.
- **Doctor Biz's direction, 2026-12-01:** one output at a time (Sonos, Music Assistant or the plain link), chosen by one setting. Not designed yet.
- **The specification carries no metadata from a source to the server** (`client/state` has only `signal`). A recognised song cannot go down the Sendspin connection today.
- **First board run, 2026-12-01 (office board, real aiosendspin 11.0.0 server from the workstation):** all six interop checks pass for 60 s; about 10 KB of internal RAM while on; 3.6 KB of the 8 KB stack free. Evidence: `docs/audit-evidence/2026-12-01/sendspin-source.md`. `scripts/check` passed 28 of 28 on 11c6e84.
- **Seen in practice:** an unknown Sendspin server on the office network took the single session slot within six seconds of switch-on. The slot arbitration in Task 4 matters sooner than planned.
- **Next:** Task 3 on the second board with Doctor Biz and his Music Assistant server.

- **Tasks 1 and 2 are written, built and tested on the host (2026-12-01). No board has run any of it.** Branch `feat/sendspin-source`, not pushed.
- **Next: Task 3**, the first hardware test. It needs Doctor Biz: the second board and his Music Assistant. The steps are under Task 3.
- **Where the code is.** The protocol is its own crate, `sendspin/` (not `core/src/sendspin/` as first planned: see "Flash"). The firmware side is `firmware/src/sendspin.rs` and `sendspin_crypto.rs`. The pages got a "Music Assistant" section each; `GET`/`POST /api/sendspin` drive it; `/api/metrics` has a `sendspin` member.
- **Proof on the host.** `scripts/sendspin-interop` runs aiosendspin 11.0.0's real server against the session over a localhost WebSocket: 11 of 11 checks pass, on a lenient and on a strict server, with no noncompliance flagged. It covers the Sentinel handshake, approval of an unpaired source, clock sync, `source.signal`, start, decoded FLAC audio, stop, Pairing PSK pairing with the in-band re-handshake, reconnect on the stored record, unpair, and Origin refusal. The Noise responder matches the `snow` crate byte for byte; the time filter matches the C++ reference over 400 updates; the JSON reader is held to serde_json input by input.
- **Flash (measured with `espflash save-image`).** 1,690,400 bytes before, 1,760,208 after: **+69,808** of the 70 KB budget; the slot is 2,031,616. The first build cost +111,792: the firmware compiles `esp-shazam-core` at opt-level 3. Its own crate at "z", a hand-written JSON reader, own base64 and mbedTLS's SHA-1 brought it down. mbedTLS itself added about 2.4 KB (ESP-IDF's GCM); X25519, SHA-256 and AES were already linked.
- **RAM (by reading the code, not measured).** One thread: 8 KiB stack in internal RAM, core 1, priority 6. One PSRAM allocation of 20,675 bytes for the receive and send buffers. Internal RAM also carries the session, lwIP's listening socket and one connection, and mbedTLS's bignums during a handshake. The thread and buffers exist only while the switch is on.
- **Decisions (mine).**
  - Unpaired access is on when the feature is first turned on. The pairing token is not shown anywhere yet (Task 4), so it is the only way in, and the same audio is already an open HTTP stream.
  - One server at a time. A second connection gets HTTP 503. connection.md's rules for several servers, and its stored last-playback server, are not implemented.
  - While the encoder produces MP3 (a Sonos Play can select it) there are no FLAC frames: a `start` is declined, and an open stream ends.
  - An inbound message may be at most 4 KiB, whole or fragmented; a longer one closes the connection.
  - Frames older than 1.5 s are skipped; the stream resumes from live capture.
- **Security review (one independent read-only pass, 2026-12-01).** No critical or high finding. Fixed: a settings change that could be missed for one connection; a rejected activation after a re-handshake that kept the stream; fragmented JSON dropped; a ping between fragments refused; writes with no overall deadline; a re-handshake stretching the provisional wait; secret copies left unwiped. Found sound: the Noise handshake and nonces, PSK selection, the activation table, the parsers, and every FFI call against the pinned C source.
- **Known weakness, accepted for now (medium).** Any host on the network can complete the Sentinel handshake, activate nothing, answer pings and hold the one session slot; Music Assistant then gets 503 until that host leaves. It gets no audio that way, and the HTTP stream and Sonos are unaffected. The specification's answer is to admit a second connection and let a paired or playing server displace an idle one. Decide before shipping beyond the home network: Task 4.
- **Where the peer and the specification differ.** The specification's `client/state` has a `client` object for client-level commands; aiosendspin 11.0.0 has none and this client sends none (it accepts no such command). aiosendspin still parses a `source@v1_support` object in `client/hello` (`features.line_sense`), which the specification no longer defines; this client omits it, and Music Assistant 2.10.14 then treats the source as reporting signal (`_supports_line_sense`).
- **Unverified without a board or the real server:** everything in `firmware/src/sendspin_crypto.rs` at run time (a start-up self-test checks each primitive against published answers and reports `fault` if one is wrong), the 8 KiB stack's headroom, internal RAM while a session runs, mDNS discovery by Music Assistant, the audio's timing and sound through Music Assistant's bridge, autostart, and behaviour over Wi-Fi loss.
- **Limits.** The second board (192.168.200.235) is the only one on the Music Assistant network. Put no firmware on it without Doctor Biz. Read-only requests to his server at most.

## Sources

- Spec: https://github.com/Sendspin/spec at 05a5142 (`roles/source/v1.md`, `connection.md`, `messaging.md`, `pairing.md`). The spec is a release candidate and still changes.
- Server behaviour: Music Assistant 2.10.14, `music_assistant/providers/sendspin_source`, aiosendspin 11.0.0.
- Time filter reference: https://github.com/Sendspin-Protocol/time-filter.
- Local copies from the spike: `~/.cache/esp-sendspin/`.

## Tasks

### Task 1: Protocol core, host-tested

**Files:** `sendspin/src/` (noise, websocket framing, messages, time filter, pairing, chunk framing, session), `sendspin/tests/`, `scripts/sendspin-interop`, `fuzz/fuzz_targets/sendspin_*.rs`.

- [x] Noise `KKpsk2` responder with `25519_AESGCM_SHA256`, behind a small crypto trait so the host tests and the firmware supply primitives. Tested against the `snow` crate as an oracle (host dev-dependency only) and the spec's published Sentinel constants; the spec has no handshake vectors.
- [x] WebSocket server side: upgrade (reject a request carrying `Origin`), framing, masking, ping and pong, close. Fuzz the frame decoder.
- [x] Messages: `client/hello`, `server/hello`, `client/time`, `server/time`, `client/state` with `source.signal`, `server/command` source `start` and `stop`, `client-stream/start` with the FLAC `codec_header`, `client-stream/end`, `client/goodbye`. Unknown fields and messages are ignored, never fatal.
- [x] Time filter and burst schedule, tested against the reference implementation's behaviour.
- [x] Pairing PSK: token format, at least five stored records, the unpaired-access flag. No code-based pairing.
- [x] Binary audio chunk: type 12, big-endian server-clock microseconds, one FLAC frame.
- [x] A session state machine that is pure: events in, actions out, like `core::provisioning`.

### Task 2: Firmware source thread

**Files:** `firmware/src/sendspin.rs`, `net.rs` (mDNS `_sendspin._tcp`, port 8928, TXT `path=/sendspin`), `lib.rs`, settings and page, NVS records through `StringRecord`.

- [x] One thread, one listening socket, one session. State the stack size and where it lives.
- [x] mbedTLS primitives for X25519, AES-GCM, SHA-256 and HKDF through `esp-idf-sys`; prove each is linked in the recognition-off image.
- [x] Audio from one more `FlacRing` cursor; capture time mapped to the server clock.
- [x] `source.signal` from the existing audio-present decision.
- [x] A Settings switch (off by default) and the pairing state on the System page. `/api/metrics` reports session state and counters.
- [ ] Measure on a board: internal RAM while a session runs, and the thread's stack headroom (`sendspin.stack_free_bytes`). Moved to Task 3.
- [x] Health rules hold: the thread never restarts the board and the main task never waits on it. The audio path is not slowed by construction (priority below the encoder's, the ring's lock held only to copy one frame); that is not measured yet.

### Task 3: First hardware test (needs Doctor Biz)

- [ ] Flash the second board (`scripts/flash` or `scripts/ota-push`). Check `/api/metrics`: `sendspin` is `null` and the internal RAM figures match the previous firmware's.
- [ ] Settings, "Offer LINE IN to Music Assistant" on. `/api/sendspin` reads `listening`, not `fault`. A `fault` names the primitive whose self-test failed.
- [ ] Music Assistant 2.10.14 finds "Linecast xxxx" (mDNS `_sendspin._tcp`). The Settings line reads "connected, not yet approved in Music Assistant".
- [ ] Approve the unpaired device and its audio input in Music Assistant. The line reads "connected, waiting for Music Assistant to start it"; the board is listed under Live Inputs.
- [ ] Play the Live Input on one player for ten minutes. `/api/metrics` `sendspin`: `state` `streaming`, `chunks` rising by about 11.7 a second, `skipped_frames` 0, `sessions` 1, `clock_error_us` under about 2,000, `stack_free_bytes` over 1,500. `capture.internal_free` low above 10 KB. The HTTP stream on port 8000 still plays.
- [ ] Autostart: choose a target under the device's settings in Music Assistant. Stop the record for over a minute, then start it. Music Assistant starts the player about 2 s after the board reports `present`. The first report after a connect never starts anything; that is Music Assistant's rule.
- [ ] Switch off: the service disappears from Music Assistant, `/api/metrics` `sendspin` is `null`, and internal RAM returns to its earlier figure.

### Task 4: Pairing token on the page, soak beside Sonos, docs

- [ ] Show the pairing token (`Store::token`) behind a deliberate step, not on an open page load: it is a permanent credential for every host that can read it. Until then, turning unpaired access off leaves the source unusable.
- [ ] A way to remove a pairing record on the device; today only `server/unpair` or erasing NVS does it.
- [ ] Admit a second connection and arbitrate (connection.md, "Multiple servers"), or accept the slot-holding weakness in writing.
- [ ] Soak beside Sonos and the HTTP stream; README section; `scripts/fuzz-host`'s 2,400 s supervisor now holds seven targets and cannot run them at `--seconds 600`.
