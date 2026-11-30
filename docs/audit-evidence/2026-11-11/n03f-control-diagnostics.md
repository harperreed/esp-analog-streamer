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

## Standalone Play:5 comparison

Doctor Biz approved temporary isolation and restoration. The original topology
and follower metadata were saved before isolation. The Port kept five members.
A planned serial reset started this comparison. Firmware and FLAC/Medium settings stayed unchanged.

The direct observation ran for 619.93 seconds and ended while Playing.
At 300.27 seconds, GetMediaInfo timed out with EAGAIN during its response read.
The controller returned Playing at 303.74 seconds without another Play command.
Independent SOAP reported PLAYING/OK during the error. The observed URI stayed unchanged.
The same boot and listener generation survived recovery. This validates retained control recovery for this occurrence.

The subsequent intentional Stop closed a listener that ran for 663.533 seconds.
It recorded no skips. Maximum frame write was 5,459,404 us; maximum media age was 5,908,679 us.
Capture fault counters did not increase. These limits do not establish long-term playback stability.

The observed follower URI restored East Speaker to its original coordinator.
Fresh topology reads verified all six original group members. No volume changes occurred.
The restoration receipt is group-restore.json. Raw capture is uart-play5.bin.

## Grouped repeat

The original group was restored before the repeat. It used the same board boot,
435fd6f70ff9c59bfea2ff06885ad305, image and settings as the standalone comparison.
The Port retained its prior board URI and reported STOPPED before the repeat.
Its remaining sleep duration was empty, with timer generation 0.
The repeat recovered from a GetMediaInfo response timeout during startup.
It then reported Stopped at 32.75 seconds. No test Stop had been sent.
Independent SOAP reported STOPPED/OK with the board URI retained.

The listener ran for 22.349 seconds and sent 213 frames. It skipped 95 frames
before the receiver reset the connection. Maximum media age was 8,378,594 us.
Maximum frame write was 4,318,614 us. Maximum writable poll was 4,312,970 us.
The terminal observation reported recovering=false. This repeats the grouped
failure after the successful standalone run. It does not yet separate the
Port's receiver path from group coordination itself.

Doctor Biz does not expect anyone at the office. This makes a manual Stop less
likely, but does not exclude another controller or automation.

## Coordinator comparison

Doctor Biz approved comparing coordinators while keeping all six group members
and their volumes unchanged. East Speaker temporarily coordinated the group.
The Port regained its coordinator role after the test. The native service
description confirms DelegateGroupCoordinationTo and its parameters. A read-only
preview verified the current topology and stopped board source before approval.
The preview is delegate-preflight.json. Fresh topology reads verified the role
transfer and all six original members. No volume commands were sent.
A planned UART reset preceded this phase. The image stayed unchanged.
The grouped observation through East Speaker reported Stopped at 96.12 seconds.
Independent SOAP confirmed STOPPED/OK with the board URI retained.
The listener ran for 85.455 seconds and skipped 106 frames before ConnectionReset.
Maximum media age was 9,232,004 us. Maximum writable poll was 3,156,308 us.
Control timeouts recovered before the terminal Stopped observation.
The transfer receipt is group-delegate.json. Raw capture is uart-coordinator.bin.

The Port has regained its coordinator role. Fresh topology reads verified all
six original members. All six volume values matched across that restoration.
The restoration receipt is group-restore-coordinator.json.

Both coordinators failed while grouped. The standalone Play:5 remained active
until its intentional Stop. These runs do not support a failure limited to the Port.

## TCP observation phase

The existing tcp-retention example observed sender windows and retransmission state.
It adds a sampling thread and logs, so its timing may differ from production.
The frozen example was built by the passing canonical run. Its ELF SHA-256 is
1bc590b3fb043c9aa50d4ace700c7f09bea039332c0fc9f8e128ce8cceb2726b.
The app is 1,612,848 bytes. It reproduced a grouped Stop at 40.08 seconds.
Valid samples showed retransmission state while the last advertised window stayed 64,800 bytes.
During the stall, nrtx was 1 and the congestion window fell to one 1,440-byte segment.
The pinned lwIP timeout path makes that congestion-window reduction after retransmission timeout.
No sampled receiver window was zero. Wi-Fi output counters recorded no allocation failures.
The sampled Wi-Fi signal was -38 dBm on channel 6.

The wired workstation then decoded 120 seconds through the Medium route.
It produced 5,760,000 stereo sample frames in 118.711 seconds, with no decoder errors.
It recorded no skips or capture fault increases. TCP samples also showed retransmission state on this path.
These are sampled observations, not packet-loss rates or proof of the failing hop.
Packet capture was unavailable: sudo required interactive authentication, and tcpdump had no capture capability.

The normal diagnostic image was restored through OTA and matched SHA-256
7815f399223d3fc5040b1f38a18ab328c4240678eab39c4185d38b3eae5233a2.
The Port remains coordinator with all six original members.

## Buffered catch-up experiment

Catch-up selected the newest frame even when the request selected buffered history.
The experiment retained the admitted history depth during buffered live catch-up.
It added no ring allocation and changed no age limits or automatic Play policy.

The regression first failed with frame 107 instead of frame 61.
Real FLAC and MP3 decoder tests passed for late writes and overwritten history.
Cursor tests covered resets, invalid targets and no rewind.
One independent review found no source regressions.
All 28 canonical stages passed in target/check-logs/run.4oAajaF4 with stable boundaries.

The grouped hardware trial still stopped at 54.31 seconds.
Its listener ran for 44.209 seconds and skipped 47 frames.
The final media age was 4,056,419 us; the intended history cushion was retained.
Control observation timeouts recovered before the Stop.
Retaining history alone did not fix the failure.

The experimental source was undone using its saved inverse patch after hash checks.
The private buffered-resync directory retains that patch, binary and test evidence.
The normal diagnostic image was restored and freshly verified valid, with no listeners.
Its ELF hash matches the diagnostic image above. FLAC/Medium remains selected.
The original six-member group and Port coordinator remain restored.

## Live-stream interoperability comparison

Music Assistant explicitly converts durationless FLAC to MP3 in its UPnP provider.
Its S2 provider converts durationless FLAC/WAV to AAC.
SoCo exposes a separate radio URI mode using the x-rincon-mp3radio scheme.
These maintained choices suggest a compatibility test; they do not establish our root cause.

Sources inspected November 12:

- https://raw.githubusercontent.com/music-assistant/server/main/music_assistant/providers/sonos_s1/player.py
- https://raw.githubusercontent.com/music-assistant/server/main/music_assistant/providers/sonos/player.py
- https://raw.githubusercontent.com/SoCo/SoCo/master/soco/core.py

Native probes kept the board controller stopped and checked exact URI before Stop.
They used the same original group, Port coordinator and Medium startup buffer.
They changed neither membership nor volume. Each codec received the same bounded input tone.
The tone registered on the board in both runs. Raw receipts remain private.

Native MP3 completed a 601.81-second observation and ended deliberately.
It had 142 PLAYING samples after one initial TRANSITIONING sample.
It recorded no skips or capture fault increases and retained the same boot.
This is bounded stability evidence, not a long-term guarantee or an audio fidelity assessment.

Native FLAC reported STOPPED/OK at 481.61 seconds, before any test Stop.
The completed observation lasted 482.57 seconds. The same boot and board URI remained.
Its listener ran for 480.451 seconds, sent 5,527 frames and skipped 100 frames once.
Maximum frame write was 5,178,914 us; maximum media age was 8,787,474 us.
Capture fault counters did not increase. The original topology remained unchanged.
This reproduces the failure without application-owned playback or its observation loop.

Both native tests used HTTP URIs and empty metadata.
The planned metadata and radio-URI arms were not run: plain MP3 already survived the bounded baseline.
The codec change also changes traffic and framing, so these runs do not prove a codec compatibility root cause.
The UART capture expired before these trials completed. HTTP metrics retain their observations and departures.

The application-owned MP3 trial completed 618.57 seconds of observation.
Its first Playing sample was at 11.76 seconds; the last was at 614.94 seconds.
Final independent SOAP reported PLAYING/OK with the application's board URI selected.
The same boot and listener generation 10 survived three control timeout episodes.
Two GetTransportInfo connections timed out; one GetZoneGroupState response returned EAGAIN.
Each episode returned to Playing without another Play command.
All listener skip counts and capture fault deltas stayed zero.
This validates a bounded MP3 workaround, not a FLAC root-cause fix or reboot recovery.

A checked Stop ended MP3 after the successful window.
FLAC was selected and briefly started to restore the active encoder, then stopped with native verification.
Fresh reads verified stopped FLAC/Medium, autoplay off, the original six-member group and Port coordinator.
All six volume values matched before and after these trials. All listeners were idle.
The diagnostic ELF remained valid and unchanged. No experimental runtime source remains.

The native MP3 and FLAC receipts are native-mp3-plain/ and native-flac-plain/.
The application receipts are app-mp3.jsonl and app-mp3-summary.json.
Restoration receipts are after-native-trials-restored.json and group-after-native-trials.json.
Doctor Biz's lossless requirement remains an open preference question before a permanent format change.
Retain the current lossless setting until that decision. Keep n03f and 73qa open.

Private evidence: target/kata-hardening/n03f-diagnostics-f_7x1gya/, including
candidate.json, old-image-baseline.json, pre-update-stop.json, uart.bin,
playback.jsonl and playback-summary.json. Raw UART and media URLs stay uncommitted.
