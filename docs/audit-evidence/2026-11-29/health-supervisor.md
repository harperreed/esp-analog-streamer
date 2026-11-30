# Health supervisor: hardware acceptance (2026-11-29/30 UTC)

Board: the A1S commissioned on 2026-11-11 (MAC 70:4b:ca:87:1e:48), at 192.168.23.154,
previously on image `7815f399…`. A full 4 MB flash backup was taken first. Private
evidence (backup, images, logs, soak directory):
`../esp-shazam-evidence/2026-11-29-health-supervisor/`.

All steps ran over HTTP with `acceptance.sh` and a build with the `health-probe`
feature (image `9178992a…`). Opening the UART resets this board as a power-on, which
clears the RTC record, so the UART was used only for the soak.

| Step | Expected | Observed |
| --- | --- | --- |
| A. Update from the old firmware | normal mode, fresh record | `mode: normal`, boot 1, `last_reset: software` |
| C. Forced counted failure | count 1, reason kept | count 1, `last_failure: capture_stalled` |
| D. Encoder reported stopped | restart after 5 s | restart, `encoder_terminal`, count 2 (12 s incl. boot and polling) |
| E. Third failure | safe mode | `mode: safe`; page 200, `/api/metrics` 404, port 8000 closed, `/api/ota` answers |
| F. Update from safe mode | accepted; normal boot | normal, count 2 |
| G. Safe mode, then Resume | 202; normal boot | `{"accepted":true,"restarting_in_s":2}`; normal, count 2 |
| H. Hung main task | watchdog reset in about 10 s | `last_reset: task_wdt`, count 3 (18 s incl. boot and polling) |
| I. Five healthy minutes | count clears | count 0 at `healthy_for_s: 320` |
| J. Ordinary update | not counted | count 0 |

The RTC record survived every software reset and the watchdog panic.

Production build (no probe; image `fdf2806e…`, probe route answers 404) then ran a
927 s two-listener FLAC soak: 900.0 s decoded exactly on both listeners, capture
counters flat, no watchdog reset, `healthy_for_s: 921` afterwards, internal low-water
48.0 KB. Stack low-water marks: metrics 1,640 B, supervisor 2,480 B, listener 1,800 B,
reaper 3,548 B.

Not covered: the 120 s boot deadline (no way to hang a boot on demand yet); the
network-outage restart (the office Wi-Fi is not ours to interrupt); a real encoder
`Terminal` latch (step D used the probe's stopped-encoder input, which shares the
5 s rule). `scripts/encoder-fault-check` still expects a latched encoder to stay
latched and needs its expectation changed before its next use.
