# Linecast as a Sendspin source for Music Assistant

**Goal:** Linecast appears in Music Assistant as a Live Input. The person picks a player or group there, and Music Assistant starts it when Linecast reports audio.

**Why this route:** Doctor Biz asked on 2026-11-30 for Music Assistant automation "like sonos: pick a speaker set, play when it detects audio", then pointed at https://www.music-assistant.io/plugins/sendspin-source/. That plugin does both. His server is 192.168.200.162, version 2.10.14.

**State:** Started 2026-11-30. Compactions: 0.

## Now

- **Spike result (branch `spike/sendspin-source`, commit 57507a8, throwaway).** Espressif's `sendspin-cpp` builds but the image is 2,288 bytes over the OTA slot. The `snow` and `tungstenite` crates cost 247 KB. A hand-written source on mbedTLS primitives is estimated at 35 to 60 KB of flash and 8 to 12 KB of internal RAM. Music Assistant 2.10.14 ships the source plugin (alpha) on aiosendspin 11.0.0, which speaks the Noise `KKpsk2` release-candidate protocol. No beta server is needed.
- **Decision (mine):** write the source in Rust, server-initiated, the `25519_AESGCM_SHA256` suite, Pairing PSK plus unpaired access, sending the existing FLAC frames. It coexists with the HTTP stream and Sonos.
- **Current task.** Tasks 1 and 2 on `feat/sendspin-source` (`.worktrees/sendspin`).
- **Limits.** The second board (192.168.200.235) is the only one on the Music Assistant network. Put no firmware on it without Doctor Biz. Read-only requests to his server at most.
- **Estimates, not measurements:** every flash and RAM figure above except the two measured image sizes.

## Sources

- Spec: https://github.com/Sendspin/spec at 05a5142 (`roles/source/v1.md`, `connection.md`, `messaging.md`, `pairing.md`). The spec is a release candidate and still changes.
- Server behaviour: Music Assistant 2.10.14, `music_assistant/providers/sendspin_source`, aiosendspin 11.0.0.
- Time filter reference: https://github.com/Sendspin-Protocol/time-filter.
- Local copies from the spike: `~/.cache/esp-sendspin/`.

## Tasks

### Task 1: Protocol core, host-tested

**Files:** `core/src/sendspin/` (noise, websocket framing, messages, time filter, pairing, chunk framing), `core/tests/sendspin_*.rs`.

- [ ] Noise `KKpsk2` responder with `25519_AESGCM_SHA256`, behind a small crypto trait so the host tests and the firmware supply primitives. Test against the spec's vectors and against the `snow` crate as an oracle (host dev-dependency only).
- [ ] WebSocket server side: upgrade (reject a request carrying `Origin`), framing, masking, ping and pong, close. Fuzz the frame decoder.
- [ ] Messages: `client/hello`, `server/hello`, `client/time`, `server/time`, `client/state` with `source.signal`, `server/command` source `start` and `stop`, `client-stream/start` with the FLAC `codec_header`, `client-stream/end`, `client/goodbye`. Unknown fields and messages are ignored, never fatal.
- [ ] Time filter and burst schedule, tested against the reference implementation's behaviour.
- [ ] Pairing PSK: token format, at least five stored records, the unpaired-access flag. No code-based pairing.
- [ ] Binary audio chunk: type 12, big-endian server-clock microseconds, one FLAC frame.
- [ ] A session state machine that is pure: events in, actions out, like `core::provisioning`.

### Task 2: Firmware source thread

**Files:** `firmware/src/sendspin.rs`, `net.rs` (mDNS `_sendspin._tcp`, port 8928, TXT `path=/sendspin`), `lib.rs`, settings and page, NVS records through `StringRecord`.

- [ ] One thread, one listening socket, one session. State the stack size and where it lives.
- [ ] mbedTLS primitives for X25519, AES-GCM, SHA-256 and HKDF through `esp-idf-sys`; prove each is linked in the recognition-off image.
- [ ] Audio from one more `FlacRing` cursor; capture time mapped to the server clock.
- [ ] `source.signal` from the existing audio-present decision.
- [ ] A Settings switch (off by default) and the pairing state on the System page. `/api/metrics` reports session state and counters.
- [ ] Health rules hold: one restart path, nothing blocks the main task, the audio path is not slowed.

### Task 3: First hardware test (needs Doctor Biz)

- [ ] On the second board: unpaired access on, approved in Music Assistant as a Live Input, played on one player for ten minutes. No connection closes; internal RAM low above 10 KB; autostart on `signal: present`.

### Task 4: Pairing token on the page, soak beside Sonos, docs
