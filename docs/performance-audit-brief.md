# Brief for a performance auditor: the whole Linecast project

Written 2026-12-01 for a reader who has seen none of the work.

## Your job

Review the performance of everything built since 3 October 2026: the design choices, the measurements behind them, and what is still slow, tight or unproven. Say where the evidence is weak. You are not asked to change code.

## What Linecast is

Rust firmware for the Ai-Thinker ESP32-A1S Audio Kit: a classic ESP32 with two cores, 4 MB of flash and 4 MB of PSRAM. It captures the 3.5 mm line input at 48 kHz stereo and does three things with it:

- **Streams it** over HTTP as FLAC, or as MP3 for Sonos speakers.
- **Drives Sonos speakers** to play that stream, with a start-up buffer.
- **Recognises the song** with SongRec's fingerprint and Shazam's unofficial API.

A fourth output arrived on 1 December: a Sendspin source, so Music Assistant can pull the audio.

## Size and shape

| Part | Where | Lines of Rust |
|---|---|---|
| Portable logic, tested on the host | `core/` | about 15,900 |
| Board firmware | `firmware/` | about 17,800 |
| Sendspin protocol | `sendspin/` | about 3,600 |
| MP3 encoder (vendored Shine) | `mp3/` | not counted |

There are about 530 commits, 60 plan documents, 9 design specs, 20 dated evidence folders and about 100 scripts.

## Where to start

1. `gotchas.md`. It is long (134 KB). Search by date or topic instead of reading it through.
2. `docs/robustness-performance-audit-2026-11-29.md`. This is the last audit and your baseline. Its findings P1 to P4 and R4 are the performance ones.
3. `docs/sift-audit-2026-10-22.md` and `docs/sift-audit-2026-11-08.md` for the two earlier audits.
4. `docs/superpowers/specs/2026-10-03-esp-shazam-design.md` for the hardware facts and the first decisions.
5. `firmware/sdkconfig.defaults`. Each platform setting carries a comment with its reason and its measurement.
6. `docs/audit-evidence/<date>/` for the raw measurements, and `docs/superpowers/plans/` for the work each one belongs to.

Audit the branch `integration/2026-12-01`. `main` is behind it: nothing from 30 November or 1 December is merged there.

## The performance story so far

- **October, capture and streaming.** Most plans from 8 to 18 October are about not losing audio: capture protection, encoder and listener telemetry, sender timing, recovery after network faults, and a hardware-in-the-loop lab. The telemetry they built is what you measure with.
- **October, formats.** FLAC first, then MP3 and a runtime switch between them, then buffer presets of 1, 4 and 8 seconds for Sonos.
- **22 October, 8 November and 29 November, three audits.** The last found the MP3 encoder near its limit and core 1 oversubscribed "by construction".
- **30 November to 1 December, recognition memory.** A lookup used to take internal RAM to the floor. Its TLS session, its stack and five 4 KB buffers moved to PSRAM. The low during a lookup went from 22 KB to about 40 KB free.
- **1 December, Sendspin.** First run against a real Music Assistant server.

## The two scarce resources

**Core 1.** The stream encoder, the recognizer and the Sendspin sender all live there.

| Task | Core | Priority | Cost |
|---|---|---|---|
| I2S capture | 0 | 24 | small |
| Audio processing | 1 | 11 | small |
| Stream encoder | 1 | 7 | FLAC 20-25% of the core; MP3 88-95% |
| Recognizer | 1 | 5 | a full core for 12-18 s per lookup |
| Sendspin sender | 1 | 6 | not measured |

**Memory.** Internal RAM is about 49 KB free at idle with recognition on. PSRAM is nearly full whichever way the board is configured: recognition needs two 1 MB blocks, and the Sonos start-up buffer takes most of the rest. The firmware allows one or the other.

Malloc keeps allocations up to 4,095 bytes in internal RAM and sends larger ones to PSRAM. The recognizer's stack and its TLS session are in PSRAM.

## Latest measurements (1 December, office board)

- **Lookup low:** 40-42 KB of internal RAM free, falling to about 33 KB once the 20-song history is full. Two soaks over 104 lookups showed that drift stops there. It is not a leak.
- **PSRAM spare during a lookup:** about 63 KB.
- **Sendspin:** about 10 KB of internal RAM. The home board, with recognition off, had 20 KB free while streaming and dipped to 13.5 KB.
- **MP3 beside recognition:** fails on CPU. On the same core a fingerprint took 100-300 s. With the fingerprint on core 0 the encoder reset 72 times in 10 s.
- **A start-up buffer beside recognition:** 1 second fits. 4 seconds does not.

## Questions most worth your time

1. **Is core 1 laid out sensibly?** The last audit said no. A fingerprint can run on core 0 at the main task's priority without harming lookups. Is there a better split?
2. **Why does the MP3 encoder cost a whole core,** and is a cheaper setting acceptable?
3. **Sendspin dropouts.** The board skipped 142 frames in ten minutes at home, then none while dropouts were still audible. Where is the loss?
4. **Why does the home board idle 20 KB lower** in internal RAM than the office board? The cause is unproven.
5. **PSRAM budget.** Should the fingerprint's 2.1 MB be reserved at boot? A failed 1 MB allocation aborts the board today. Could the SongRec tables shrink?
6. **Are the old measurements still true?** Many October figures predate the health supervisor, runtime provisioning, the product rename and the malloc change. Say which need a new measurement.
7. **Platform defaults.** Finding P3 of the last audit (untested ESP-IDF options) is still open.
8. **Stack headroom.** The Sendspin thread has 3.5 KB of 8 KB free. One listener thread showed 1.5 KB.

## How to measure

- `GET /api/metrics` on port 80 gives heap figures, lookup lows, encoder CPU time, capture overflows, and listener and Sendspin counters.
- `GET /api/health` gives the reset reason and the boot count.
- The streams are on port 8000: `/stream.flac` and `/stream.mp3`.
- `scripts/serial-log N` captures the console. `scripts/ota-push` installs an image. `scripts/check` runs all 28 stages.
- The office board's line input is wired to the workstation's front audio jack, so the workstation can play audio into it.

## Traps

- Opening the serial port resets the board. If the running image is not yet marked valid (about 75 seconds), that reset rolls it back.
- Three failed boots put the board in safe mode. An over-the-air push still works there.
- `heap_trace_dump` trips the interrupt watchdog. Diagnostic buffers of a few hundred KB in PSRAM make lookups fail.
- Long work on core 0 above priority 1 starves the main task, and the watchdog restarts the board.
- Host counts of small allocations differ from the 32-bit board. Trust board numbers.
- Private evidence (captures, images, tokens) lives outside the repository. Some claims in the docs point at files that are not in git.

## Limits you must keep

- **Office board:** free to use for tests.
- **Home board:** read-only requests only. Put no firmware on it and change no setting without Doctor Biz's word.
- **Office network:** never capture on it, shape it or reconfigure it.
- **Sonos speakers:** never start or stop playback without asking.
- **Shazam:** the API is unofficial. Respect the listen policy and never loop requests.
- **Never commit** `firmware/cfg.toml` or anything under `test/fixtures/songs/`.
- **Throwaway branches** (`spike/...`) show method only. Do not merge them.

## What is least certain

- Sendspin's CPU cost has never been measured.
- One panic during the MP3 trial was never explained or reproduced.
- The October numbers were taken on firmware that has since changed a great deal.
