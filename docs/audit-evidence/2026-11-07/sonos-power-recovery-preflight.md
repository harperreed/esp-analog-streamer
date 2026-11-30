# Sonos reboot recovery preflight (73qa)

Observed 2026-11-08 00:28 UTC (November 7 in America/Chicago).
Source: 25a4535, on branch wip/sonos-power-recovery.

## Scope and outcome

Begin the existing-firmware power-cycle baseline before designing automatic
playback recovery. Doctor Biz confirmed no hardware is available now.
The physical baseline has not run; no device or speaker was changed.

## Workstation observations

- No /dev/serial/by-id directory or ttyUSB0/1 or ttyACM0/1 device was present.
- GET /api/sonos at the last recorded office address, 192.168.23.217, timed out.
- GET /api/ota at that address returned a local No route to host error.
- esp-shazam.local did not resolve for either request.
- These results identify a missing test prerequisite. They do not establish
  whether a board is powered off, has moved or has a different address.
- Probes used direct HTTP with redirects and environment proxies disabled;
  they made no control writes. No serial device was opened or reset.

## Host baseline

Both commands exited 0 without warnings:

```sh
mise exec -- cargo test -p esp-shazam-core --lib autoplay_requires_quiet_at_boot_then_500ms_of_new_audio
mise exec -- cargo test -p esp-shazam-core --test sonos_adapter
```

The first command passed one test (313 filtered out). It verifies that
continuous loud input does not start autoplay after boot; a ten-second quiet
interval followed by 500 ms of new audio does.

The second passed all 53 tests. These include config decoding, resolving a
saved player to the current group leader, cancellation, bounded read-only
recovery and real host socket/thread boundaries. They do not exercise the
device's actual NVS, Wi-Fi, Sonos speaker or a physical power cycle.

This report records the command results; it does not claim separate raw test
log artifacts or a complete canonical check run.

## Current source behavior

- core/src/sonos.rs, SonosConfig: saved settings contain enabled, player_id,
  autoplay, buffer_preset and output_format. They contain no pre-reboot
  playback intent or confirmed remote URI.
- firmware/src/sonos.rs, start(): loads namespace sonos/key config, constructs
  a fresh queue and initializes state to Stopped with no active player.
  The worker starts automatically only if saved effective autoplay is enabled.
- core/src/sonos.rs, Autoplay::new/update: boot begins in WaitingQuiet; ongoing
  music does not arm it. This is an intentional existing policy, not a broken
  test expectation to change silently.
- firmware/src/sonos.rs, play_current(): resolves the saved player, creates
  a fresh queue/intent and writes the media URI before Play. Calling it on
  boot would issue a new playback command, not restore a lost RAM session.
- firmware/src/sonos.rs, stop(): acknowledges an observation-to-write takeover
  race even in the current checked Stop path. A read of the current URI alone
  cannot establish an atomic guarantee against another controller's changes.

## Decision required before implementation

Prior evidence in docs/audit-evidence/2026-10-14/sonos-resume-probe.md found
STOPPED/OK with an unchanged source URI after both a board-side termination
and a checked Stop. That experiment is not a power-cut baseline and has not
been rerun here. It limits the proposed policy: an opt-in reboot restart could
override an unobservable Stop while the board was off.

The initial question offered manual Play as an ambiguous-state fallback.
Doctor Biz corrected that product assumption: people must not have to find
an IP address and open the dashboard to restart playback after power loss.
73qa now requires unattended restoration of established intent, including
continuous input and delayed network/speaker availability. The design must
resolve the ambiguous state within that requirement and disclose the existing
observation-to-write race; source checks are not proof of atomic ownership.

## Next physical baseline

1. Identify the actual board, port/address, firmware image and boot. Capture
   saved selection/settings, speaker identity/current group, source URI and
   transport state. Do not assume the historical office address is current.
2. Establish confirmed playback with continuous physical audio and observed
   speaker media progress. Record the board's actual owned URI and effective
   autoplay setting before cutting power.
3. Remove and restore board power while keeping the input running. Capture
   the new boot, restored settings, board state, speaker transport and actual
   media progress. Retain the observation duration; a software reset is not
   a physical power-cut measurement.
4. If playback has not resumed, issue manual Play only with authority over
   the selected speaker and verify whether the saved destination works
   without reselection. Do not replace a foreign source merely to finish
   the test. Restore the agreed final state.

73qa remains open. The unattended-recovery requirement is recorded; no firmware
implementation, public installer change or hardware acceptance is claimed by
this preflight.
