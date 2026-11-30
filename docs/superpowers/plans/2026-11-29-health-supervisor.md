# Appliance health supervisor (audit R2 and R3)

## Now
- Step: implement tasks 1 to 5 on the host and device build (no board needed)
- Next: task 6, hardware acceptance on the office board when Doctor Biz plugs it in
- Open: none
- Approved: "Health supervisor (Recommended)", "Stay up, degraded (Recommended)", "Plan, then build (Recommended)" (2026-11-29, question tool). Scope: design, host-tested implementation, canonical check; stop before hardware.
- Compactions: 0

## Why

`docs/robustness-performance-audit-2026-11-29.md` R2 and R3: no recovery ladder is
backed by hardware, three ladders stop short (encoder `Terminal`, a failed boot, a long
Wi-Fi outage), a failure leaves no record, and nothing limits a reboot loop.

## Design

One authority decides whether the appliance is doing its job. It runs on the **main
task**, which today sits in `net::supervise` polling the link once a second on a 16 KB
stack. No new thread and no new RAM.

### Pure logic: `core/src/appliance_health.rs` (host-tested)

- `BootRecord`: a small `repr(C)` value kept in RTC no-init memory. Fields: magic,
  checksum, boot count, consecutive failures, the pending restart reason written just
  before a deliberate restart, the last failure reason, and the previous boot's IDF
  reset reason.
- `classify_boot(record_bytes, reset_reason) -> (BootRecord, Mode)`:
  - Invalid magic or checksum, or a power-on or external reset: a fresh record.
  - Pending reason `Planned` (an OTA restart): not a failure.
  - Pending reason `Health(x)`: a failure, already counted when it was requested.
  - No pending reason and a panic, watchdog or brownout reset: a failure, counted now.
  - Any other software reset with no pending reason: not a failure.
  - `consecutive_failures >= 3` selects `Mode::Safe`; otherwise `Mode::Normal`.
- `Supervisor::tick(now, Inputs) -> Verdict`, called once a second. `Inputs`: boot
  complete, capture state, encoder state, network up. `Verdict` is `Feed`, or
  `Restart(Reason)`.
  - Capture: the existing `CaptureHealth` ladder keeps its timing; its reboot request
    becomes `Reason::CaptureStalled`.
  - Encoder: `Terminal` or a stopped encoder thread for 5 s gives
    `Reason::EncoderTerminal`.
  - Network: no address for 10 minutes gives `Reason::NetworkLost`.
  - Healthy for 5 continuous minutes clears `consecutive_failures`.
  - In `Mode::Safe` the verdict is always `Feed` for 30 minutes, then
    `Restart(Reason::SafeModeRetry)`, which boots normally with the counter set to
    one below the limit: one more failure returns to safe mode.
- `Reason` is a `u8` enum with stable codes and a text form: `boot_failed`,
  `boot_timeout`, `capture_stalled`, `encoder_terminal`, `network_lost`,
  `socket_close_failed`, `publication_exhausted`, `safe_mode_retry`, `planned`.

### Device glue: `firmware/src/health.rs`

- The record lives in a `#[link_section = ".rtc_noinit"]` static (the section exists
  in the pinned IDF's `sections.ld.in:99`). Verify at implementation that the Rust
  static lands there (map file or `nm`).
- `health::restart(reason) -> !` is the **only** restart path. It stores the reason in
  the record, sets a flag that stops watchdog feeding, then calls `esp_restart()`. If
  that call hangs, the watchdog resets the board. The four existing sites
  (`audio_in.rs` twice, `stream.rs` reaper, `ota.rs`) call it.
- Watchdog: `CONFIG_ESP_TASK_WDT_PANIC=y`, timeout 10 s. The main task subscribes when
  it enters the supervise loop and resets the watchdog only on `Verdict::Feed`.
  `gotchas.md` "Long work on the main task trips the task watchdog" applies: nothing
  in the loop may block for seconds.
- Boot deadline: an `esp_timer` one-shot armed at the top of `run` restarts with
  `boot_timeout` after 120 s; the supervise loop cancels it.
- `run()` no longer returns an error to a caller that ignores it: on `Err` it logs,
  waits 5 s for the UART, and restarts with `boot_failed`.
- Subsystem state reaches the supervisor through atomics the owners already have or
  one new one each (capture health action, encoder health token, encoder thread
  alive). No new locks.

### Safe mode

`Mode::Safe` skips the codec, capture, stream server, Sonos and recognizer. It starts
Wi-Fi, mDNS, and a reduced web server: the System page, `GET /api/health`,
`GET/POST /api/ota`, and `POST /api/health {"action":"resume"}`, which restarts into
normal mode. A power cycle also returns to normal, because RTC memory is lost.

### What people see

`GET /api/health` (new; `/api/metrics` keeps schema version 1 untouched):

```json
{"mode":"normal","boot_count":7,"consecutive_failures":0,
 "last_reset":"software","last_failure":"encoder_terminal",
 "healthy_for_s":412,"capture":"ok","encoder":"healthy","network":"up"}
```

The System page shows these. In safe mode it leads with the failure and a Resume
button.

## Tasks

1. `core/src/appliance_health.rs` with tests first: record encode/decode and checksum,
   every `classify_boot` row, the supervisor timeline for each reason, the healthy
   clear, the safe-mode retry. No device code.
2. `firmware/src/health.rs`: record storage, `restart`, watchdog subscribe/feed, boot
   deadline; route the four restart sites through it; `run()` restarts on `Err`.
   `sdkconfig.defaults`: `CONFIG_ESP_TASK_WDT_PANIC=y`, `CONFIG_ESP_TASK_WDT_TIMEOUT_S=10`.
3. Main-task supervisor: fold `net::supervise` into a loop that gathers `Inputs`,
   ticks the supervisor and feeds or restarts. Publish capture and encoder state.
4. Safe mode boot path and the reduced web server.
5. `GET /api/health`, the System page fields, the Node page test, a gotchas entry.
   Canonical check, including the firmware and examples stages.
6. Hardware acceptance (needs the office board; evidence to
   `../esp-shazam-evidence/`): normal boot reports `mode: normal`; a forced encoder
   terminal reboots with `encoder_terminal` recorded; three forced failures enter safe
   mode and the board still takes an OTA; Resume returns to normal; a forced hang of
   the main task resets within about 10 s with `last_reset: task_wdt`; an ordinary OTA
   does not count as a failure; a 15-minute two-listener soak shows no watchdog reset.

## Risks

- A false watchdog reset is worse than none. The loop must stay non-blocking, and the
  soak in task 6 is the proof.
- Idle-task starvation on core 0 for 10 s now resets the board. That is a real fault,
  but watch for it in the soak.
- `esp_restart()` from a non-main thread while the main task is blocked: covered by
  the stop-feeding flag plus the watchdog.
- RTC no-init memory survives software and watchdog resets but not power loss or, on
  some boards, the EN button. That is the intended meaning of "power cycle clears it".
