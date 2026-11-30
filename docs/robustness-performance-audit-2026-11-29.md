# Robustness and performance audit

**Date:** 2026-11-29. **Revision:** `db5c353` (main). **Mode:** read-only; no code changed.
**Basis:** source, `sdkconfig.defaults`, the generated sdkconfig archived at
`docs/audit-evidence/2026-10-13/mp3-relink-probe/baseline/sdkconfig`, the pinned crate
sources, and measurements recorded in `docs/audit-evidence/` and `gotchas.md`.
Neither board answered on the network during the audit, so nothing here is a new
measurement. Claims I could not verify are marked ⚠️.

Earlier audits looked at structure (SIFT, 2026-10-22) and state machines (2026-11-08).
This one asks two different questions: what happens when something goes wrong with
nobody watching, and where does the CPU and RAM actually go.

## Summary

The audio path's concurrency design is sound and well tested. I would not touch the
capture publisher, the raw ring, the network lease or the live-radio skip semantics.

The weaknesses are one level up and one level down:

- **Up: the board is not yet an appliance.** Each subsystem has its own recovery
  ladder, and several ladders end in "stay broken until a person intervenes". No
  hardware watchdog backs any of them. A failure leaves no record.
- **Down: the platform was never tuned.** The MP3 encoder uses 82 to 88 percent of a
  core, and its 95 KB of working state sits in the slowest memory on the board. The
  build options that govern lwIP, flash and scheduling are all defaults.

The single highest-value item for robustness is R2 (one supervisor, backed by a real
watchdog). For performance it is P1 (measure, then move the encoder's hot tables).

## Robustness findings

### R1. Private evidence lived in a build directory, and is gone (high, process)

`target/kata-hardening/` held raw UART captures, soak directories, private cfg files
and the factory flash backup. `target/` and `firmware/target/` were removed some time
between 2026-11-12 and 2026-11-29. No project script deletes them; the cause is
unknown. 149 references in `docs/` and `gotchas.md` now point at nothing. The written
summaries survive; the raw data does not.

**Recommendation.** Keep private evidence outside any build directory and outside the
reach of `git clean -x`: a directory beside the repo, named in `gotchas.md`. Keep the
factory flash backup in two places. Recorded as a gotcha on this branch.

### R2. No recovery ladder is backed by hardware, and several stop short (high)

Evidence:

- The task watchdog only prints. `CONFIG_ESP_TASK_WDT_PANIC` is not set, core 1's idle
  task is not watched, and no application task subscribes
  (generated sdkconfig; no `esp_task_wdt` call in `firmware/src`).
- The three reboot sites call `esp_restart()` (`audio_in.rs:172`, `:478`,
  `stream.rs:226`). The code's own comment says that call "can still wait on
  Wi-Fi/locks" and "is not a hard reboot-time guarantee".
- **Encoder:** a 2 s stall requests a reset; 2 s without output latches `Terminal`
  (`core/src/encoder_health.rs:20-80`). Only an operator format change clears it
  (`stream_health.rs:196`, `stream_pipeline.rs:136`). A failed `encoder.reset()`
  ends the encoder thread for good (`stream.rs` `EncoderStep::Stopped`). The web
  page stays up while the stream answers 503 forever.
- **Boot:** any `?` in `run_inner` after capture starts (`lib.rs:113-139`: stream,
  Sonos, web server, mDNS) returns `Err` from `main`. `esp-idf-sys` `app_main` then
  just returns (`start.rs`), so the board keeps running half-started. A pending OTA
  image in that state never marks itself valid and never resets, so rollback waits
  for someone to pull the plug.
- **Wi-Fi:** `net::supervise` retries a connect every 5 s for ever
  (`net.rs:157-193`). There is no step to restart the driver or the board after a
  long outage.
- **Capture** is the one complete ladder: stall, restart I2S, then reboot.

**Recommendation.** One supervisor owns "is this appliance doing its job": capture
advancing, encoder publishing, network up, boot completed. It feeds a hardware
watchdog (task watchdog with panic enabled, or the RTC watchdog) only while those
hold or a bounded recovery is in progress. Encoder `Terminal`, a failed boot and a
long network outage each end in a reboot. Arm the RTC watchdog before every
deliberate `esp_restart()`.

### R3. A failure leaves no trace, and nothing limits a reboot loop (high)

- `esp_reset_reason` is never read. There is no boot counter, no persisted last
  error, and core dumps are disabled (`CONFIG_ESP_COREDUMP_ENABLE_TO_NONE`). When the
  home board dies overnight, only a UART that happened to be attached can say why.
- A persistent hardware fault (dead codec clock, bad cable) makes capture health
  reboot the board about every 6 to 10 s (`STALL_MS` 3,000 + `RECOVERY_MS` 3,000).
  An OTA upload takes about 60 s on the office hop, so a looping board cannot be
  updated or even inspected over the network.

**Recommendation.** Keep a small record in RTC no-init memory or NVS: reset reason,
consecutive-failure count, last health verdict. Show it on `/system` and in
`/api/metrics`. After N consecutive health reboots, stay up in a degraded mode with
the web server and OTA alive. A core dump partition does not fit the 4 MB layout
without shrinking the app slots (image 1.60 MB of 1.94 MB); it fits easily on the S3.

### R4. Internal RAM is spent on things that do not need it (high; extends g5x6)

Measured: 48 KB free idle, 24 KB with Sonos on MP3, a 23 B low-water mark on FLAC
with Sonos (2026-10-21). Rust aborts on allocation failure, so the low-water mark is
a reboot risk, not a slowdown.

Static commitments that look reclaimable:

| Item | Internal RAM | Note |
| --- | --- | --- |
| Main task stack | 16 KB | Parked for ever in `net::supervise`, a 1 Hz poll loop. Spawn a small supervisor and let `main` return; IDF frees the stack. |
| Sonos worker stack | 16 KB | Lowest free seen while playing: 8,576 B. 12 KB leaves the same margin other tasks run with. |
| Idle task stacks | 2 × 4 KB | IDF default is 1,536 B. The comment says "Rust needs more"; no measurement is recorded. ⚠️ |
| I2S DMA | 19.2 KB | See P4: 16-bit slots would halve it. |
| Recognizer stack | 32 KB | Only when Shazam is on; g5x6 already proposes PSRAM stacks for flash-free tasks. |

**Recommendation.** Read every task's stack high-water mark once
(`uxTaskGetSystemState`), then right-size. The main-task change alone returns about a
third of today's idle headroom.

### R5. Flash operations and capture share a 50 ms margin (medium, unmeasured ⚠️)

DMA holds 10 buffers of 5 ms (`i2s_capture.rs:87-88`). The ISR is IRAM-safe, but the
capture task's code runs from flash and cannot run while the cache is disabled. A
sector erase is typically tens of milliseconds and can be several hundred. The
recorded test covered 120 NVS writes, not an NVS page erase and not an OTA upload,
which erases about 400 sectors. I expect audible gaps during an OTA push and
occasionally during NVS garbage collection. Measure the capture counters across both
before deciding whether it matters.

### R6. Security posture, before the public installer ships (medium, needs a decision)

- Wi-Fi password and OTA token are compiled into the image (`config.rs`), so every OTA
  upload sends both across the LAN in clear text. The installer plan's move to
  provisioned credentials fixes the password; say so explicitly for the token.
- The OTA token travels in a plain HTTP header and images are unsigned. Anyone who
  can sniff one update can install firmware.
- `POST /api/sonos` and `/api/input` have no authentication and no `Host` check, so a
  DNS-rebinding page can drive them.

These are normal for a LAN gadget and wrong for something strangers install. Decide
the threat model once, in the installer spec.

### R7. The web server is one task (low)

An OTA upload holds the only HTTP task for the whole transfer; the page and
`/api/metrics` go silent for about a minute. Acceptable, but the page should say
"updating" instead of showing stale data.

## Performance findings

### P1. The MP3 encoder has about 15 percent headroom, and its data is in PSRAM (high)

Measured: `stream-encode` task runtime 8.18 to 8.27 s per 10.0 s window at 320 kbps,
48 kHz stereo (office board, 2026-10-23); 87 to 88 percent in the 2026-10-09
benchmark. Every skip under stress, and ticket b814, sits on top of that margin.

The code was moved to IRAM on 2026-10-10 and that took the encoder from 0.725× to
real time. The data was not looked at. `stream_codec.rs:139` allocates Shine's whole
state with `MALLOC_CAP_SPIRAM`. That struct (`mp3/vendor/shine/types.h`) is about
95 KB and includes the tables the inner loops read constantly:

- `subband.fl[32][64]`, the 8 KB polyphase matrix, and `subband.x[2][512]`;
- `mdct.cos_l[18][36]`;
- `l3loop.int2idx[10000]`, a 40 KB table indexed by sample magnitude, so effectively
  at random.

The ESP32 reads PSRAM and flash through one 32 KB cache per core (`gotchas.md:692`).
A 40 KB random-access table cannot fit, and it evicts the flash-resident code around
it.

**Experiment, using the existing `encoder-probe` harness.** Patch the vendored
allocator split so the filter matrix, filter state, MDCT table and step tables
(about 16 KB) come from internal RAM, and measure task runtime. Then try replacing
`int2idx` with a smaller table or a computed value. R4 frees the RAM to pay for it.
I can't predict the gain; the code move was worth 38 percent, which is why this is
first.

### P2. Core 1 is oversubscribed by construction (high)

On core 1: the encoder (priority 8 for MP3, 7 for FLAC), two listener workers, two
admission workers and the reaper (7), the capture supervisor (11), metrics (3), the
recognizer (5). Unpinned, so landing wherever: lwIP's `tcpip` task (18) and the HTTP
server (5). With MP3 the encoder outranks the listeners, which then run only in its
gaps and during a forced one-tick delay every 8 frames (`finish_encoder_turn`). That
is the source of the 300 ms write-latency spikes and it is why a busy peer costs the
survivor skips.

There is no per-task CPU table anywhere in the evidence. Take one first
(`uxTaskGetSystemState` deltas over 10 s, both idle tasks included). Then test:
`tcpip` pinned to core 0, listeners and admission on core 0, core 1 left to the
encoder. Listener workers cost about 3.8 percent of a core each, so core 0 can carry
them.

### P3. Platform options are all defaults, none A/B tested (medium)

From the generated sdkconfig:

| Option | Now | Worth testing |
| --- | --- | --- |
| IDF compiler optimization | `-Os` | `PERF` (`-O2`) for lwIP, Wi-Fi glue and drivers; costs flash. |
| `LWIP_TCPIP_CORE_LOCKING` | off | On: a send stops being a mailbox round trip (`gotchas.md` already notes the cost). |
| `LWIP_IRAM_OPTIMIZATION` | off | On: lwIP's hot path leaves the shared cache; costs about 10 KB of IRAM. ⚠️ IRAM headroom unknown. |
| Flash mode | DIO, 80 MHz | QIO halves cache-miss fill time if the module's flash supports it. ⚠️ |
| `FREERTOS_HZ` | 100 | 1000: every "caught up" sleep and forced yield is quantised to 10 ms today. |
| Stream sockets | Nagle on, one 960 B send per frame | `TCP_NODELAY` and two or three frames per send. |
| UART console | 115,200 baud, synchronous | Several KB of telemetry every 10 s; measure the time tasks spend blocked in it. ⚠️ |

One soak per option with the existing harness, reading encoder runtime, skips and
write-latency maxima.

### P4. The product is 16-bit; capture is 24-in-32 (medium, design option)

MP3 and FLAC both ship 16-bit. Only the diagnostic WAV uses the extra bits. Capturing
16-bit slots would halve the DMA memory (or double the 50 ms margin of R5), halve the
768 KB raw ring and its cache traffic on both cores, and delete the quantisation
policy question. It costs the 24-bit WAV and some level-meter precision. Worth a
decision, not an experiment.

## What this means for the S3 port

The S3 board removes the RAM ceiling (R4), gives room for a core dump partition (R3)
and lets all encoder state live in internal RAM (P1). It does not by itself fix R2,
R3's missing record, or P2. Do R2 and R3 on the current board; they carry over
unchanged. Do the P1 measurement on the current board too, because it tells you what
to expect from the S3.

## Suggested order

1. R1 convention (done on this branch), then R2 and R3 together: one supervisor,
   one watchdog, one persisted record.
2. Two measurements that need a board: the per-task CPU and stack table (P2, R4), and
   capture counters across an OTA and an NVS erase (R5).
3. R4's main-task and Sonos stack changes.
4. P1 experiment, then P2 pinning, then P3 one option at a time.
5. Decisions for Doctor Biz: P4 (16-bit capture) and R6 (threat model).

## Limits of this audit

No board was reachable, the raw October captures are gone, and no build was run. The
generated sdkconfig is from 2026-10-13; `sdkconfig.defaults` has not changed the
options cited since then. I did not re-audit the Sonos control state machine, the web
UI or the host harnesses, which the two earlier audits cover.
