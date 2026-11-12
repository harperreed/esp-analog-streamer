# Sonos playback stop investigation (n03f)

Doctor Biz authorized fixing the observed playback stop. This investigation has
not established a fix. Keep n03f and the separate reboot-recovery ticket 73qa open.

## Evidence and diagnostic change

The first snapshot showed Stopped, no active player and historical
`No more processes (os error 11)`. Pinned newlib defines errno 11 as EAGAIN;
Rust maps it to WouldBlock. Eligible owned observations already enter bounded
read-only recovery for that error. A later successful Stopped/Paused observation
can end delivery while retaining the historical error. The snapshot alone
therefore cannot establish that EAGAIN caused the stop.

Two real TCP tests first failed for absent action/phase context, then passed
after adding it. Request errors now identify connection, send or response and
the description/SOAP action, preserving ErrorKind and the original deadline.
Firmware logs distinguish terminal receiver observations, failed sessions and
successful observation-only reconnects. Logs follow cleanup and release locks.
Playback, retry budgets, source ownership and Stop policy are unchanged.

All 28 canonical stages passed in target/check-logs/run.ClK7hYD3, with matching
boundary snapshots. The first run, run.0RBcP4ec, passed its stages but rejected
changed source boundaries; it is not a successful canonical receipt. Existing
HTTP-fixture BrokenPipeError tracebacks remain, with those fixture tests passing.
Independent review found one log-order issue, corrected before the final run.

The prior image remained Playing without an error through 726.1 seconds of
HTTP-only baseline observation. That baseline ended deliberately for deployment.
After a checked Stop and a planned UART-triggered reset, OTA installed ELF SHA-256
7815f399223d3fc5040b1f38a18ab328c4240678eab39c4185d38b3eae5233a2.
The app is 1,605,008 bytes in a 2,031,616-byte slot; private config is unchanged.
These restarts are interventions, not power-loss recovery acceptance.

## Reproduced stop on the diagnostic image

The intended five-minute observation ended at 267.01 seconds because the board
reported Stopped at 265.26 seconds. No test Stop had been sent. The board stayed
on the same boot; the computer's test signal was detected earlier in this run.
Independent SOAP reported STOPPED/OK, with the board's FLAC URI still selected.
Every captured controller snapshot had last_error=null. This stop did not need
an observation error or control recovery.

The listener sent 2,946 frames over 256.326 seconds, then recorded ConnectionReset
(errno 104). It had one catch-up skip of 104 frames at device time 323560655 us;
departure followed at 334166772 us. Maximum media age was 9,124,200 us. Maximum
frame write was 3,379,704 us; writable-poll maximum was 3,375,423 us, with
84,465,954 us total in 157 polls. Maximum send-call time was 13,916 us.
Capture fault counters did not increase; the eight startup overflows remain.
Encoding continued without a reset. The terminal log reports Stopped with
recovering=false. These establish ordering and symptoms, not a network root cause.

Saved target East Speaker is a Play:5, but its existing group is coordinated by
the Port named Positive Youth. Playback therefore traverses that coordinator.
Doctor Biz authorized temporarily isolating the Play:5 and restoring its group.
Do not silently alter grouping, enlarge buffers or force automatic Play from
this evidence. The next discriminator is a direct Play:5 comparison, followed
by packet evidence if the delivery stall remains.

## Current hardware phase

East Speaker is temporarily standalone after verified topology backup. The Port
retains the other five original members. A fresh, explicitly recorded serial
reset started this comparison; the diagnostic image and FLAC/Medium settings
are unchanged. A ten-minute direct Play:5 observation is in progress.
Restoration remains required: stop board playback, restore East's observed
original x-rincon follower URI, then verify the original coordinator/member set.
The original topology and follower metadata are in group-before.json; the
verified isolation receipt is group-isolate.json. Raw capture is uart-play5.bin.

Private evidence: target/kata-hardening/n03f-diagnostics-f_7x1gya/, including
candidate.json, old-image-baseline.json, pre-update-stop.json, uart.bin,
playback.jsonl and playback-summary.json. Raw UART and media URLs stay uncommitted.
