# State machines: UX, DX and AX audit

**Status: COMPLETE for the source-level lifecycle scope below.**

- **Repository:** esp-analog-streamer / esp-shazam.
- **Revision:** fc081d6 on wip/sonos-power-recovery.
- **Date:** 2026-11-08.
- **Mode:** read-only source audit; no tests, builds, hardware actions or deployment.
- **Audience:** Doctor Biz and the next developer or agent working on this app.

## 1. Executive summary and decision

Keep the existing architecture. Give each lifecycle one owner, attach phase-specific
data to that phase where it materially simplifies the code, and make observations
honest about ownership, freshness and uncertainty. Do not introduce a global state
machine, a state-machine dependency, or a common framework for unrelated runners.

The app already has good explicit machines: capture publication generations,
network leases, encoder replacement epochs, stream write deadlines, Sonos sessions,
autoplay, bounded control recovery and socket ownership. The October 22 audit's
Session enum, request parsing and telemetry deduplication are implemented. Repeating
those changes would add risk without fixing the current gaps.

The important remaining implicit machines concern **who owns a result and what that
result proves**. This audit accepts nine findings across seven of sixteen subsystem
boundaries; nine boundaries have explicit no-change decisions. Six correctness
findings have independently challenged static counterexamples. None is represented
as an observed hardware incident or a newly executed failing test.

The smallest first code slice is input-gain browser response ownership: an old GET
must not change controls or overwrite a later POST. The higher-consequence operating
fix is qdisc cleanup responsibility before a possibly completed mutation. OTA health
must measure one network generation, rather than infer continuous connectivity from
isolated samples. These are bounded fixes; each needs its own regression tests.

The largest product gap remains **73qa: unattended Sonos reboot recovery**. Restoring
power must not require finding an IP address or pressing dashboard Play. That needs
durable playback intent and an explicit recovery policy. It changes behavior and
cannot be smuggled into a representation refactor. The existing protocol limits on
unobservable Stop and concurrent source takeover remain real design constraints.

UX, DX and AX benefits below are expected consequences of the proposed changes,
not measured improvements. AX means agents can discover current state, select legal
actions, verify outcomes and recover without reconstructing hidden assumptions.

## 2. Coverage contract

Scope includes shipped Rust/C integration and browser code, plus the repository's
host operating and verification tools. An identifiable machine is a control,
ownership, temporal, persistence, evidence or resource lifecycle. Numeric loops and
stateless parsers are identified but are not converted into business-state machines.
This is not a proof that every mathematical state of every program has been listed.

`I` below means control flow, booleans, counters or optional fields encode the phase;
`E` means an enum, ownership type or explicit protocol encodes it; `H` is a hybrid.
Explicit machines are included so a later agent does not rediscover or replace them.

| ID | Subsystem and exact primary boundary | Verification evidence inspected | Decision |
|---|---|---|---|
| SM01 | firmware/src/sonos.rs; core/src/{sonos,sonos_upnp,sonos_queue,sonos_web}.rs | Sonos adapter, queue, autoplay, cancellation, socket/protocol tests | recommend F08; retain current session design |
| SM02 | firmware/src/{web.rs,app.js,*.html,style.css}; core/src/{store,time}.rs | test/sonos-web.test.cjs; core/tests/{sonos_web_http,audio_diagnostics}.rs | recommend F04 |
| SM03 | firmware/src/{stream,stream_admission,stream_workers,close_reaper,socket_close,stream_limits,psram}.rs; listener half of stream_pipeline.rs; core/src/{stream_http,stream_wait,stream_write,media_age,wav}.rs | Listener, replay, admission, close, socket and Loom tests | skip material rewrite |
| SM04 | firmware/src/{audio_in,i2s_capture,capture_timing,capture_failure_telemetry}.rs; core/src/{capture_buffer,capture_health,stream_ring}.rs and audio.rs meters | Publisher, capture timing, diagnostics and production-atomic Loom tests | skip material rewrite |
| SM05 | firmware/src/{stream_runtime,stream_codec,stream_health}.rs; EncoderPump in stream_pipeline.rs; core/src/{stream_buffer,flac_ring,encoder_health}.rs | Runtime switch/format, health, ring, codec and replay tests | skip immediate representation changes |
| SM06 | firmware/src/{recognizer,recognition_admission,recognition_feed,shazam_http}.rs; core/src/{policy,decimate,shazam,signal}.rs and audio.rs recognition buffers | Policy, feed, admission, FIR, fixture and parser tests | recommend F09 |
| SM07 | firmware/src/{lib,main,threads,net,net_policy,network_observation}.rs; core/src/network_lifecycle.rs | Network lease, radio policy, task-spawn and epoch tests | skip core lifecycle rewrite |
| SM08 | firmware/src/ota.rs; core/src/ota_image.rs; scripts/ota_push.py | OTA image and pusher tests; callers in web.rs | recommend F02 and F07 |
| SM09 | firmware/src/{config,input_gain,codec}.rs; tracked cfg example; core/src/input_gain.rs | Gain validation/tests; web input callers | recommend F05 |
| SM10 | firmware telemetry/metrics/identity/listener-observation modules; core/src/task_observation.rs; scripts/device_metrics.py; .agent/grafana/ | Telemetry, loss, freshness, HTTP, metrics and dashboard tests | skip new state framework |
| SM11 | scripts/{stream_soak,network_fault,listener_churn,client_zoo,decoder_integrity,stream_check,failure_observation}.py; network-fault-batch; interface-relay | Workload, decoder, fault, poll, restore, relay and rejudgment tests | recommend F01 and F03 |
| SM12 | check/check-harnesses/check-stream-replay/fuzz/coverage/mutation/setup/flash/e2e-fixtures; build scripts; fuzz drivers; CI | Receipt, supervisor, fixture rollback, isolation, linker and tool tests | skip generic runner rewrite |
| SM13 | Feature-only encoder_probe/listener_frame_state/metrics_state_crossover/startup_capture_trace/capture_fixture; all firmware/examples; core_dump and encoder_probe_check | Probe/trace/diagnostic-event tests and evidence validators | skip production-style unification |
| SM14 | tools/src/main.rs; core/src/flac.rs; mp3/src/{lib.rs,bridge.c} | CLI window, FLAC decoder, MP3 ownership/decoder/bitstream tests | skip orchestration abstraction |
| SM15 | scripts/{sonos_http_check,sonos_resume_probe,replay_stream}.py | Sonos harness/receipt, cleanup, framing and replay tests | skip controller/harness conflation |
| SM16 | retention-check; http-probe; wifi-throughput-check; fault_check.py; encoder_fault_check.py; stream-churn; capture-stream-packets; serial-log | Their framing, lifecycle, parser, fixture and subprocess tests | recommend F06 |

### SM01: Sonos control and intent

| Machine | Encoding, owner and transitions | Evidence and contract |
|---|---|---|
| Saved policy | H: NVS config and effective enabled/autoplay/format/buffer/player projection | core/src/sonos.rs:28–55; firmware/src/sonos.rs:279–290,408–425,918–920. Persist succeeds before config publication. |
| Lazy worker | I: nested optional ownership, unstarted → launching → started; failed spawn retains launch resources | firmware/src/sonos.rs:216–252,1010–1037; tests:1989–2175. Stop/Enable can avoid allocating the worker. |
| Command admission/cancellation | H: bounded queue, generation token, captured network lease; accepted cancellation fences old work | firmware/src/sonos.rs:77–184,1161–1190; tests:1830–1975,2489–2763. Rejected commands must not cancel work. |
| Session | E: Idle → Reconnecting/Connected → Owned; owner holds client, lease and URI evidence | firmware/src/sonos.rs:578–700. Owned may contain candidate URI before confirmed SetURI, intentionally retaining uncertain-write evidence. |
| Reconnect scheduler | H: player/attempt/due time; at most three attempts; due attempt consumed once | firmware/src/sonos.rs:570–625,1238–1257. Reconnect restores control, not playback intent. |
| Queue publication | I: optional reservation intent plus optional immutable snapshot; reserve → publish → revoke/clear | firmware/src/sonos.rs:428–520,1429–1504. Capacity remains admission authority; stale cleanup must not clear a newer reservation. |
| Autoplay | E/H: WaitingQuiet → Armed → Starting → Owned; independent enabled and dwell timers | core/src/sonos.rs:182–307,506–647. Ten-second quiet then 500 ms activity; continuous audio at boot cannot arm it. |
| Autoplay sample freshness | I: capture timestamp/last sample; duplicate, stale, missing, future or gapped samples break dwell | firmware/src/sonos.rs:348–393; tests:2313–2384. Capture time, not poll time, advances dwell. |
| Control recovery | H: Owned plus optional finite recovery budget; Degraded → Recovering → Playing or terminal cleanup | firmware/src/sonos.rs:523–568,762–865,1617–1691. Read-only observations, cancellation gates, three jittered attempts in one 30-second budget. |
| Public state | H: displayed State plus active player/error/config; projection of several owners | firmware/src/sonos.rs:255–277,955–959. Local Stopped can precede remote Stop; Discovering overlays previous state. |
| Speaker observation | I: description → topology → source URI → transport | core/src/sonos_upnp.rs:433–518,683–840. Foreign URI short-circuits; deadlines/checkpoints bracket I/O. |
| Play and checked Stop | I: resolve/reserve/publish/verify/SetURI/read-back/Play; Stop consumes local session before checked remote action | firmware/src/sonos.rs:1397–1592. Explicit SOAP observation-to-write race remains; URI equality is not atomic authority. |
| Reply framing | I: head → chunked/length/EOF body → complete/error | core/src/sonos_upnp.rs:212–309,1063–1120. Conflicting framing, truncation, cap and deadline fail closed. |
| Incoming commands and reports | E commands; stateless validation against current queue identity | core/src/sonos_web.rs:6–44; core/src/sonos_queue.rs:146–197. Reports do not authorize new playback. |

### SM02: browser, API and display

| Machine | Encoding and authority | Evidence |
|---|---|---|
| Sonos submission | I: idle → sending → accepted/rejected/unknown; busy flag and action text | app.js:83–112; web.rs:231–259. HTTP 202 is acceptance, not audible playback. |
| Sonos polling | I: request version plus busy; only a current-epoch GET can render | app.js:115–125,279–280. Existing pattern to reuse locally for gain. |
| Destination draft | I: focused/edited/pending/persisted choice; unavailable saved destination remains distinguishable | app.js:7–8,30–44,75–79,127–135. Play requires displayed and saved selections agree. |
| Settings confirmation | I: action-specific pending value, prior error and deadline; matching observation confirms value | app.js:13–28,45–80,97–100. Value match is not a correlated operation receipt. |
| Selected vs active format | H: saved next choice and active encoder remain independent; active format owns stream URL | app.js:45–70; settings.html:20–34. Recognition capability gates MP3/buffer controls. |
| Sonos enabled visibility | I projection from saved enabled state; pending setting does not fabricate saved visibility | app.js:54–57; index.html:32–46. |
| Gain polling and submission | I: independent GET and POST completions share inputBusy and DOM | app.js:142–180; web.rs:191–229. F04 addresses stale completions. |
| Recognition page availability | I: connecting → rendered ↔ unreachable; previous song/history retained on failure | app.js:241–278. Recognition disabled and audio presence are independent. |
| Audio observation freshness | I: absent/stamped/future/stale; audio_present requires a recent nonfuture reading | core/src/store.rs:20–63,86–91,125–173; audio_diagnostics.rs:296–372. Old level is historical data, not a new measurement. |
| Current song/history | I: absent → identified/replaced → cleared; same song key preserves first-seen time | core/src/store.rs:93–118,269–320. Bounded history survives clear. |
| Policy display | H: derived recognition state plus optional formatted rate-limit deadline | store.rs:119–124,162–171; app.js:245–255. Not the request-execution machine. |
| System observations | I: metrics required, OTA/input independently optional, then render; failure retains old values | app.js:181–240. Three endpoint reads are not an atomic device snapshot. |
| HTTP request transaction | H: body admission → bounded read → parse → apply/submit → response → read-side shutdown | web.rs:353–538; tests:540–672; core/tests/sonos_web_http.rs:32–193. One absolute read budget and RAII descriptor obligation. |

Here and below, bare app.js/web.rs paths refer to firmware/src; test locations are
evidence inspected, not tests executed in this audit. The minimal DOM in
test/sonos-web.test.cjs:8–24 is a unit-test substitute. It must not be described as
real-browser E2E evidence or proof of real hardware behavior.

### SM03: streaming and connection ownership

| Machine | Encoding, owner and invariant | Evidence |
|---|---|---|
| Generation-owned acceptor | I optional listener+lease; bind → accept under current generation → drop/rebind | firmware/src/stream_admission.rs:23–74. Old backlog cannot authorize a new-generation connection. |
| Admission startup | E Pending/Run/Exit, first publication wins | stream_admission.rs:79–122; stream.rs:293–362. Failed startup wakes waiting workers to exit. |
| Output workers | E/H Preparing/Run/Exit plus readiness bits and bounded two-job queue | stream_workers.rs:7–115. Rejected work retains ownership; job execution/destruction outside lock. |
| Request head | I request-line/budget/deadline state | core/src/stream_http.rs:18–44,525–550. Slow trickle does not renew timeout. |
| Admission transaction | I current lease → head → route → HEAD/refusal or capacity/storage/dispatch | stream.rs:445–623. HEAD avoids slot/buffer work; allocation/configuration precede 200. |
| Reservation intent | I optional pending/active intent, token, lease, deadline | core/src/stream_wait.rs:349–438,451–587. Active intent can survive socket release for reconnect. |
| Slot owner/revocation | I free sentinel → live owner → revoked-but-held → matching RAII release | stream_wait.rs:338–348,384–410,597–652. Revocation is not immediate capacity release. |
| Connection handoff | E ownership of resources → reserved draining permit → released slot/codec lease → draining socket | stream.rs:165–204; stream_pipeline.rs:858–924. Release occurs at handoff, before checked close. |
| Reaper | I bounded reserved/queued/in-flight counts, open flag and permit obligation | close_reaper.rs:12–18,29–32,60–156. At most two draining sockets; unused permit Drop releases reservation. |
| Native socket close | E success / retained before close / unknown descriptor after failed close | socket_close.rs:19–92; stream.rs:208–229. Uncertain close is not blindly retried. |
| Fresh waits | H FreshWait, RawWait retry burst, SnapshotWait admission and BufferedWait progress | core/src/stream_wait.rs:31–165,172–330. Progress may refresh freshness, never an absolute admission deadline. |
| Departure precedence | I derived revoked/network-changed outcome in one guard | stream_pipeline.rs:357–372. Revoked slot wins simultaneous causes. |
| Compressed listener | E/H Admission → Header → Frame/Read → Write → End, with phase-dependent metadata | stream_pipeline.rs:418–468,474–854. Only full writes count; pending deadlines remain fixed. |
| Live resynchronization | E/H optional OwedSkip::Dropped/Late, next read performs catch-up | stream_pipeline.rs:437–444,535–549,664–758,828–849. Partial frames never skip; exact policy terminates. |
| WAV delivery | I optional payload timestamp distinguishes header from timed payload | stream.rs:789–874. Cancellation precedes synthetic overrun interpretation. |
| Partial write | E action interface plus accepted byte count, wait status and immutable deadline | core/src/stream_write.rs:8–95; stream_http.rs:124–236. EINTR is not progress; final accepted byte can complete late. |
| Socket mode restoration | I restore_pending RAII; restore on return/unwind | stream_http.rs:241–298. Exclusive socket use remains caller contract. |
| PSRAM buffer owner | E empty/live allocation → exclusive borrows → one free | psram.rs:9–81; stream.rs:86–103. No silent internal-RAM fallback. |

Inspected validation includes core/tests/{stream_admission,listener_workers,
close_reaper,replay_pipeline,listener_skip,stream_write_replay,replay_wait,
listener_runtime_loom}.rs and core/src/stream_http.rs socket tests.

### SM04: raw capture and publication

| Machine | Encoding, owner and invariant | Evidence |
|---|---|---|
| I2S resource | H handle/running plus sole non-Sync owner: allocate/configure/callback/enable/restart/drop | i2s_capture.rs:64–145,171–200. Callback data is static; RAII covers partial construction. |
| Launch readiness | I thread order, task pointer, STARTED | audio_in.rs:125–165,231–262. STARTED is owner initialization, not proof of published audio. |
| Acquisition/settling/recovery | I loop position, settling frames, overflow baseline, restart request | audio_in.rs:234–399. Flush → discard 24,000 frames → publish; gaps invalidate then restart/settle. Read errors retry without pretending new continuity. |
| Restart mailbox | I one AtomicBool coalesces supervisor/overflow restart requests | audio_in.rs:69–77,269–326,469–478. Only capture changes I2S/publication. |
| Capture health | H timers plus restarting/reboot flags, explicit Action | core/src/capture_health.rs:4–64,75–125. Healthy → one restart → bounded recovery → terminal reboot; progress precedence is tested. |
| Partial publication assembly | I staged samples, first acceptance time and counts | capture_buffer.rs:12–23,56–139. Whole stereo blocks publish; invalidation discards only unpublished input. |
| Publication identity | E protocol over checked era, generation, accepted/head and sequence | capture_buffer.rs:49–136,296–365. Exhaustion rejects mutation and firmware reboots; no wrapping identity reuse. |
| Accepted-input receipt | E odd/even seqlock independent of payload commit | stream_ring.rs:25–32,193–234. Accepted input may precede a completed block. |
| Committed history | E atomic payload/stamp/header publication protocol | stream_ring.rs:12–35,150–191,325–380. Busy or changed copies are rejected; concurrent rejected copy is not a Rust data race. |
| Raw reader cursor | E/H independent position+generation; caught up/read/retry/overrun | stream_ring.rs:36–78,235–323. Retry does not advance; reset requires a new cursor. |
| Read timing | I optional previous completion | capture_timing.rs:4–35. Empty/error/reset breaks timing baseline; includes preemption and work, not pure scheduling delay. |
| Partial-block observation | I pending start/attempts and sampled maxima | audio_in.rs:235–236,393–445. Observation cannot control publisher progress. |
| Stereo meter | I interval buckets, half-frame and channel phase | core/src/audio.rs:259–322,523–659. Reset clears partial/window history; channel energy stays distinct from mono summing. |
| Measurement handoff | I pending reading with original completion time | audio_in.rs:256,307,400–415. Store contention retains/replaces evidence without blocking capture or refreshing its timestamp. |
| Failure aggregation | I per-kind counts and exporter last counts | capture_failure_telemetry.rs:5–110. Independent sampled counts/codes are not coherent event tuples. |

Validation inspected: capture_buffer and stream_ring unit/Loom tests,
core/tests/{capture_publication,capture_publication_events,capture_timing,
capture_failure_telemetry,startup_capture_trace,audio_diagnostics}.rs. Host tests
cover helpers/publication; they do not execute native acquisition/restart orchestration.

### SM05: encoder and codec runtime

| Machine | Encoding and authority | Evidence |
|---|---|---|
| Runtime format | E codec enum and prepared replacement; recognition forbids MP3 | stream_buffer.rs:38–117; stream_runtime.rs:56–85,112–159. Preparation failure preserves active epoch. |
| Replacement command | H validate/prepare/enqueue/pending/commit/defer/cancel/expire | stream_runtime.rs:87–110,195–386. Worker commits; capacity-one channel and permit/deadline/lock fence authority. |
| Epoch and lease | E prepared → active → retired → freed at last reference | stream_runtime.rs:30–85,160–188,349–379. Retired bytes never become the next ring; outstanding leases still matter. |
| Codec block | H empty/partial/full/encode/reset; MP3 temporarily absent during reset | stream_codec.rs:11–127. Whole stereo frames, bounded storage, one instance. |
| Pump read phase | I cursor/cursor_wait/read_wait Options and control flow | stream_pipeline.rs:61–258. Acquire before replacement service; stall preserves PCM, overrun resets it. |
| Block provenance | I optional source accumulates contiguous receipts then publishes | stream_pipeline.rs:259–350. Source range and timestamps remain tied to actual complete output. |
| Encoder task | E step outcomes Running/Spin/Sleep/Switched/Stopped | stream.rs:902–932,1041–1063. Fatal codec exit differs from terminal health that can service operator replacement. |
| Shared health gate | E packed operator epoch plus Healthy/ResetRequested/Recovering/Terminal | stream_health.rs:11–99,174–270. Only encoder resets/ACKs; stale supervisor CAS cannot replace newer operator state. |
| Output receipt validity | E unpublished/busy/coherent/exhausted stamp | stream_health.rs:100–165. Atomic receipt unavailable on changed snapshot; no wrap. |
| Supervisor baseline | I optional operator/raw/output observations | stream_health.rs:174–250. Missing output snapshot cannot establish a stall. |
| Stall policy | I previous/recovery Options, terminal latch and timestamps | core/src/encoder_health.rs:23–129. Missing monitoring evidence differs from a fixed recovery budget; terminal cannot be cleared by raw reset. |
| Encoded ring | E/H empty/filling/wrapping/reset/exhaustion | core/src/flac_ring.rs:33–105,163–215. Invalid pushes do not mutate; metadata follows whole frame. |
| Encoded cursor | E/H caught up/partial/whole/overwritten/reset/invalid | flac_ring.rs:46–61,118–160,218–275. Failed reads do not move cursor; catch-up is forward-only. |

Validation inspected: core/tests/{runtime_switch,runtime_format,stream_codec,
stream_codec_profile,replay_pipeline,encoder_telemetry}.rs, ring and health tests.

### SM06: recognition

| Machine | Encoding and authority | Evidence |
|---|---|---|
| Sound continuity | I loud/quiet presence and dwell times | core/src/policy.rs:74–122. Initial sound wait, quiet clearing and miss reset are independent rules. |
| Request schedule/admission | I next ask and in-flight; tick → ask → defer/outcome | policy.rs:123–189; recognition_admission.rs:8–26. One request; clock and sufficient fresh samples gate it. |
| Outcome pacing | E Match(Song)/Miss/RateLimited/Failed plus miss/backoff state | policy.rs:46–55,141–214. Failures do not count as misses; 429 is distinct. |
| Public state | E derived Quiet/Searching/Matched/RateLimited | policy.rs:191–205; recognizer.rs:96–103. Searching does not prove a request is running. |
| Enabled feed | E optional state contains buffer, FIR and output together | recognition_feed.rs:9–55. Disabled allocates no feed or worker. |
| FIR and sample history | I circular history/write cursor/modulo-three phase; SampleRing bounded history | core/src/decimate.rs:104–157; core/src/audio.rs:10–52. Reset drops phase/history; chunking must not change output. |
| Deferred recognition publication | I waiting samples and reset_pending | core/src/audio.rs:55–115,344–431. Capture never waits on snapshot lock; next producer access clears pre-gap history before flush. |
| Request execution/classification | I snapshot → fingerprint → TLS/send/status/body/parse; typed result | recognizer.rs:64–103; shazam_http.rs:15–76; core/src/shazam.rs:87–129. 429 precedes body reading; parser/transport failure is not a miss. |
| Clock log latch | I ever-logged sync flag separate from actual current gate | recognizer.rs:43,51–57. A log latch cannot authorize requests. |

Validation inspected: policy/FIR/audio buffer tests and core/tests/{recognition_feed,
recognition_admission,shazam_fixtures,golden}.rs. Pending reset does not revoke an
already-copied/in-flight recognition snapshot; changing that is a product contract,
not evidence of an existing epoch-safe guarantee. Stereo energy can be loud while
mono channels cancel (decimate.rs:315–325); preserve that known input-policy distinction.

### SM07–SM09: boot, network, OTA and settings

| Owner / machine | Encoding and transitions | Evidence |
|---|---|---|
| SM07 boot | I ordered fallible initialization, then permanent services/supervisor | lib.rs:53–137. Actual order starts capture before Wi-Fi; provisioning-first startup is proposed, not shipped. |
| SM07 thread creation | I set pthread config → spawn → reset spawning config; spawn/reset failures distinct | threads.rs:29–72; core/tests/thread_spawn.rs. Reset failure does not mean the child was never created. |
| SM07 Wi-Fi station | I driver state association/DHCP/usable LAN plus reconnect due time | net.rs:79–155,157–211. DHCP wait is not a reason to tear down association. |
| SM07 leases | E generation+address, unavailable/current/revoked/exhausted | core/src/network_lifecycle.rs:7–81,119–201; net.rs:93–99. Same-IP rejoin still invalidates old leases. |
| SM07 reconnect/log history | I up/ever_up/last_attempt; nonblocking retry every five seconds | net.rs:157–195. Log history is not network authority. |
| SM07 time and discovery resources | I clock sane/unsynced predicate; SNTP/mDNS RAII lifetime | net.rs:58–77,284–295. Clock validity and LAN availability are independent. |
| SM08 OTA singleton | I unopened/open/busy under one mutex | ota.rs:18,86–115. Status try-lock never waits behind an upload. |
| SM08 upload | I admission/auth/length → inspect → write → abort or commit boot slot → request restart | ota.rs:188–279; core/src/ota_image.rs:47–86. Aborted slot differs from a committed slot with failed response/restart task. |
| SM08 health/rollback | H bootloader Unverified/Valid state plus optional observed uptime | ota.rs:131–183. otadata owns validity; mark errors retry; F02 concerns continuity evidence. |
| SM08 host reconciliation | I pre-upload identity → status → POST → new-image/new-boot observation or timeout | scripts/ota_push.py:67–156. Missing baseline, booted, validated and unknown are distinct facts; F07. |
| SM09 compile config | Build-time value selection, not mutable setup lifecycle | config.rs; cfg.toml.example. Public serial provisioning and per-board setup are not implemented. |
| SM09 gain boot | I saved/invalid/missing/read-failed → validated gain or documented build default | input_gain.rs:32–56; core/src/input_gain.rs. Preserve explicit validation and fallback. |
| SM09 gain update | E result variants over I write/verify/publish/persist transaction | input_gain.rs:18–29,79–98; codec.rs:64–86; web.rs:191–229. Live-applied-but-unsaved is already distinguished; write-applied-but-unverified is not, F05. |

### SM10: evidence, freshness and metrics

| Machine | Encoding/authority and invariant | Evidence |
|---|---|---|
| Diagnostic slot lease | E odd/even lease, generation/exhaustion; register/publish/drop | listener_observation.rs:45–118,224–232. Diagnostic slots never authorize listener cleanup. |
| Publication validity | E revision advances before try-lock; failed publication invalidates old copy | listener_observation.rs:119–198. Old evidence cannot look current after a missed write. |
| Observed write | E Waiting/Writing/Ready/Unavailable/Idle | listener_observation.rs:7–36,150–222. Writing age grows; completed Ready duration stays fixed. |
| Event queue/loss | H fixed FIFO and sticky loss counters | listener_telemetry.rs:245–328,364–366; encoder_telemetry.rs:132–135. Producers never block audio; lost telemetry does not release resources. |
| Loss receipt | I last-drop/first-loss latch per queue | device_metrics.rs:92–129. Export time is not event time; already shared helper. |
| Listener event projection | E joined/departure/closed/timeout/refusal observations | listener_telemetry.rs:87–235; device_metrics.rs:480–508. Failed checked close cannot generate false Closed. |
| Encoder windows | E observation variants plus I checked epoch/window/baseline | encoder_telemetry.rs:136–319; device_metrics.rs:386–431. Interval advances independently of enqueue success. |
| Cache and response | I independently optional families; try-lock copy then serialize | device_metrics.rs:203–384; web.rs:105–134. Served time cannot refresh acquisition time. |
| Cross-stage comparability | I identity/epoch/generation comparisons | device_metrics.rs:132–202,433–508. Unmatched observations cannot establish backlog/health progress. |
| Boot identity | E OnceLock absent → immutable identity; digest may be unavailable | device_metrics_identity.rs:24–56. Identity is evidence, not authentication. |
| Task observation | I pacing origin, identity validity and sticky saturation | core/src/task_observation.rs:84–249. Independent relaxed samples are not a coherent duration record. |
| Host acquisition | I current/fresh/stale/unavailable using acquisition age and identity | scripts/device_metrics.py:116–293,441–454. Duplicate served time/boot does not refresh age. |
| Family exposition | I independent family/slot/source freshness gates | device_metrics.py:295–384. Missing is not zero; no guessed rates across boots. |
| Collector service | I loopback server + poll owner → shutdown/join | device_metrics.py:399–475; .agent/grafana/DEVICE.md:17–146. Scrape success is not device health. |

Validation inspected: core/tests/{listener_observation,listener_telemetry,
encoder_telemetry,device_metrics,device_metrics_http,device_metrics_identity}.rs,
scripts/test_device_metrics.py and test_device_dashboard.py. The Grafana device
cap prose is stale (4096 versus the current 4608); see section 7.

### SM11–SM12: host execution and verification

| Owner / machine | State model and invariant | Evidence |
|---|---|---|
| SM11 incremental logs | I absent/open/partial/complete lines, bounded backlog; reader owns close | stream_soak.py:97–124. Missing file can mean producer not started. |
| SM11 PCM accounting | I headers/packet sequence/PTS/final drain | decoder_integrity.py:22–106. Count decoded samples, not elapsed timeline; final partial evidence fails. |
| SM11 decoder jobs | I started/progress/completed/failure/frozen/stopped, actual handles retained | stream_soak.py:218–284; network_fault.py:1001–1068. Progress timer advances only with PCM. |
| SM11 secondary HTTP | I answered-at/miss state, separate startup/steady bounds | stream_soak.py:286–375. A transient missing poll is not proof the stream failed. |
| SM11 soak capture gate | I reset → boot → clean advancing samples → baseline → completion receipt | stream_soak.py:443–487,568–656,686–746. Decoder completion alone cannot satisfy final capture coverage. |
| SM11 scheduled faults | I planned/installed/removed schedule and wall/audio budgets | stream_soak.py:140–196,658–744. Skipped audio and imposed stall time are accounted separately. |
| SM11 qdisc ownership | I baseline/installation count/profile/removal/restore verification | network_fault.py:104–185,1237–1326; stream_soak.py:198–215,767–785; client_zoo.py:586–669. F01 covers uncertain first mutation. |
| SM11 trials/replacements | I trial-kind-specific phases; departure → one replacement → settle → verdict | network_fault.py:230–471,505–833,1107–1235. Null tolerances require a passing baseline; device time differs from arrival time. |
| SM11 concurrent collectors | I poller/stop events/log locks/WAV connect-request-read-EOF-error | network_fault.py:868–932,1070–1097,1199–1317. Each task owns its resources and bounded cleanup. |
| SM11 churn | I baseline → two decoders → idle slots → same-poll heap sample → next/final | listener_churn.py:46–169,229–370. Heap verdict and decoder observations intentionally differ. |
| SM11 player adapters | I IPC disconnected/retry/correlated reply; file/log availability | client_zoo.py:46–301. Read failure may mean progress unavailable while player stays alive. |
| SM11 client pair | I run/stall/remove/end observation/cleanup/verdict | client_zoo.py:326–443,560–669. F03 concerns final evidence freshness. |
| SM11 failure grace | I disabled/observing/deadline/budget/collector exit/interrupt | failure_observation.py:19–47. Secondary observation does not erase the original failure. |
| SM11 short capture | I resolve/poll/copy/decode/integrity/length/level/verdict | stream_check.py:58–251. Poll failure is recorded separately from capture failure. |
| SM11 rejudgment | I original evidence → recompute → separate derived receipt | network_fault.py:1329–1422; listener_churn.py:133–169. Exit zero can mean analysis written, not trials passed. |
| SM11 batch capture | I parse/route/dry-run/privilege/capture readiness/harness/trace flush | network-fault-batch:31–167. Trace completion does not replace harness outcome. |
| SM11 relay | I per-direction connecting/eof/write_closed/buffers → half-close → cleanup | interface-relay:19–237. Both TCP directions legitimately have independent phases; do not force one linear enum. |
| SM12 canonical run | I allocated/incomplete → stages → boundary reconciliation → complete | scripts/check:14–62,96–190. Complete is separate from passing; retain actual exits and applicability. |
| SM12 stage resources | I scoped log descriptor → child result → receipt; shell signals abort run | scripts/check:64–94,113–116. Missing evidence is not success. |
| SM12 replay oracle | I produce → validate index → positive/negative classifications → counts | scripts/check-stream-replay:8–39. Negative must fail for its intended reason. |
| SM12 fuzz source/run | I admit → committed archive → isolated corpus/build → replay → bounded fuzz | scripts/fuzz-host:5–75. Self-test success differs from actual fuzz acceptance. |
| SM12 process supervision | I child group/alarm → exit/timeout/signal → TERM/KILL/reap/status | fuzz/supervise:5–40. Final status is written only after cleanup. |
| SM12 coverage | I admit/tool pair/source → isolated instrumented build → tests/reports | scripts/coverage-host:5–102. No invented percentage gate or aggregate completion claim. |
| SM12 mutation | I incomplete → baseline → candidate cap → bounded batch → reconcile → complete | scripts/mutation-host:20–183. Complete can include missed/time-out mutants. |
| SM12 setup and flash | I preview/apply/check-only/flash; successful build/check gates destructive write | scripts/setup-linux:27–113; scripts/flash:17–55. Dry-run is not device acceptance. |
| SM12 fixture promotion | I snapshot-ready → replacement → validate → commit or restore | scripts/e2e-fixtures:13–57. Rollback restores original absence too; retain backup if rollback fails. |
| SM12 IRAM transformation | I admit one source/anchor → derive Cargo-local script → replace link argument | firmware/build_support/mp3_iram.rs:22–104. Source SDK script is unchanged; failed write does not change arguments. |
| SM12 CI jobs/artifacts | E platform job queued/running/success/failure/cancel/timeout; independent upload result | .github/workflows/{check,host-fuzz,host-coverage,stream-replay}.yml. Artifact presence is not a passing verdict. |

Build profile and toolchain selection are build-time configuration, not a new
mutable product FSM. Fuzz operation drivers simulate the production ring/write
machines and retain an independent oracle; they are not additional firmware owners.
Relevant tests are scripts/test_* for these runners, check evidence and isolated
source tools, fuzz/test-supervise and core/tests/mp3_iram_linker.rs.

### SM13–SM16: diagnostics, algorithms and additional host boundaries

| Owner / machine | State model and invariant | Evidence |
|---|---|---|
| SM13 encoder probe | I inactive/OFF1/ON/OFF2/complete via sequence/window; validity/overflow sticky | encoder_probe.rs:4–136. Accounting windows are observations, not playback states. |
| SM13 crossover | E Settling/Off1/On/Off2/Finished with actual transition/skipped receipt | metrics_state_crossover.rs:4–75. Missed phases are reported, not replayed. |
| SM13 frame-state diagnostic | I anonymous registration/write activity → sampling → terminal/frozen → one publication | listener_frame_state.rs:75–165,175–340. Owner Drop ends activity; frozen receipt never mutates again. |
| SM13 startup trace | I phase bank/stamp/overflow and first-two-recovery observer | startup_capture_trace.rs:35–132. Retrospective evidence cannot authorize a reset. |
| SM13 capture fixture | E cases/events plus bounded acquisition-order buffer → release → report | capture_fixture.rs:28–105; capture_fixture/events.rs:4–71. Sticky overflow invalidates the result; logging follows resource release. |
| SM13 native experiments | I finite suspend/resume, pressure allocation/release, flush/settle, NVS write/read, throughput peers or reboot stage | firmware/examples/{capture-faults,encoder-faults,internal-pressure,listener-pressure,capture-settling,nvs-capture,network-faults,wav-freshness,flac-cost,psram-check,tcp-retention,heap-coredump,wifi-throughput}.rs. These replace/instrument production and are not normal setup flows. |
| SM13 dump framing | E waiting/body/complete plus line/body budgets | scripts/core_dump.py:40–90. Incomplete/multiple dump or invalid base64 fails. |
| SM13 probe evidence | I ordered sequence/phase/owner/batch-receipt reconciliation | scripts/encoder_probe_check.py:167–456,481–532. Missing coverage cannot be promoted to pass. |
| SM14 host CLI | I validate WAV → window → fingerprint → HTTP → optional save → classify | tools/src/main.rs:14–109. One invocation, no persistent session or retry authority. |
| SM14 FLAC block/bit writer | I partial/full/reset; bit position/CRC → finish | core/src/flac.rs:181–303,620–700. Algorithm accumulation, not user intent. Preserve decoder/golden tests. |
| SM14 MP3 owner | E NonNull unique encoder with mutable encode and Drop; C failed-bitstream latch | mp3/src/lib.rs:54–119,151–168; mp3/src/bridge.c. Rust owner and fixed frame buffers bound FFI lifetime. |
| SM15 Sonos HTTP trial | I attest/preflight/discover/identify/source start/Play confirmation/checked Stop/final check | scripts/sonos_http_check.py:141–310,328–456. Accepted request, proved URI and speaker media progress are distinct. |
| SM15 resume experiment | I close/app-stop observation cycles and bounded cleanup/verdict | scripts/sonos_resume_probe.py:209–250,430–519. Observation complete and cleanup complete are separate; failed acquisition stays failed. |
| SM15 offline manifest | I manifest/schema/hash/trace/terminal validation → decoder/oracle result | scripts/replay_stream.py:17–140. Retained data is checked input, not an instruction source. |
| SM16 retention trial | I baseline → four churn runs → reclamation interval → cleanup/verdict | scripts/retention-check:116–228,230–310. Evidence age/budget/faults remain explicit. |
| SM16 HTTP probe | I connect/send/head/framed body/JSON/close/repeated sample/verdict | scripts/http-probe:65–205. One request budget and bounded framing. |
| SM16 throughput check | I header/deterministic payload/EOF; two interface-bound workers → cancel/shutdown/report | scripts/wifi-throughput-check:27–155. Finite byte completion, not audio delivery proof. |
| SM16 fault scenarios | I readiness → selected scenario → receipts/decode → cleanup/verdict | scripts/fault_check.py:223–775. Detached children need owned cancellation, F06. |
| SM16 encoder fault scenarios | I baseline/suspend/recover/fresh admissions/terminal refusal/independent WAV/cleanup | scripts/encoder_fault_check.py:415–699. SIGTERM/HUP already enter controlled cleanup. |
| SM16 stream churn | I two admissions/third refusal/retained peers/replacement/repeat/cleanup | scripts/stream-churn:129–187,242–342. Retained sockets are real resources, not mock state. |
| SM16 packet capture | I validate/dry-run/private artifacts/privilege/bounded capture/trace check | scripts/capture-stream-packets:23–59. Captured trace is not playback acceptance. |
| SM16 serial acquisition | I open port → hardware reset via control lines → bounded read → exit | scripts/serial-log:6–27. Despite its name, opening this workflow is not read-only observation. |

Numerical fixture generation in core/src/signal.rs and scripts/noise_fixture.py is
deterministic local accumulation with no retained appliance lifecycle. Vendored
fingerprinting and Shine algorithm implementations are explicit scope exclusions;
their hand-owned integration, memory ownership, reset, framing and failure latch
were audited. Generated SDK/build output, binary/media fixtures, private config,
historical evidence, untracked docs-ignore content and external tracker/server
implementations are not current app source. Tests serve as intent evidence rather
than extra production authorities. No repository paths were silently treated as
new running services or implemented installer/S3/recovery code.

## 3. Prioritized recommendations

Priority is dependency-aware execution order, not a replacement for existing Kata
priority. F08 remains the existing P1 product ticket. F04 is the smallest safe first
code slice; F01 has higher operating consequence and needs more careful ownership
design. Bug fixes below intentionally change incorrect failure behavior; they are
not claimed to preserve every current output byte.

| Rank | Finding / owner | Impact | Confidence | Effort | Blast radius | Prerequisite / classification |
|---:|---|---|---|---|---|---|
| 1 | F01 qdisc mutation ownership / SM11 | High: cleanup can be skipped after an applied change | High static path | Medium: three runners, real isolated tests | Host workload subsystem | Ownership-aware reconciliation; failure-path bug fix |
| 2 | F02 OTA continuity / SM08 | High: validation can outlive a connection interval | High static path | Small logic, target verification | OTA subsystem | Generation-fenced timer; existing-contract bug fix |
| 3 | F03 end-of-run evidence freshness / SM11 | Medium: stale data can pass a delivery gate | High static path | Small logic, policy/tests | Client verdict | Choose freshness tolerance; verdict semantic change |
| 4 | F04 browser gain response ownership / SM02 | Medium: stale UI and ineffective visible edits | High static path | Small | One browser control | None; intended UI contract bug fix |
| 5 | F05 gain outcome uncertainty / SM09 | Medium: API claims a physical result it cannot prove | High static path | Medium if read model changes | Gain/API subsystem | Consumer/schema review; corrected outcome reporting |
| 6 | F06 fault harness cancellation / SM16 | Medium: detached children survive ordinary termination | High static path | Small–medium | One host runner | Existing signal-cleanup pattern; failure-path bug fix |
| 7 | F07 OTA upload reconciliation / SM08 | Medium: unknown upload and weak restart proof mislead operators | High after narrowing | Medium | OTA client | Preserve boot-only contract; corrected outcome reporting |
| 8 | F08 unattended reboot playback / SM01 | High UX: appliance requires dashboard intervention | High source gap; protocol unknowns | Large across boot/control/persistence | Cross-subsystem | Existing 73qa design and physical gates; product change |
| 9 | F09 recognition waiting reason / SM06 | Medium: blocked and active work look alike | High visibility gap | Medium | Recognizer/API/UI | Public vocabulary/schema approval; observability change |

### F01 — Acquire cleanup responsibility before a qdisc command can act

- **Identity:** F01; authoritative subsystem SM11; verdict recommend.
- **Primary evidence:** scripts/network_fault.py:1271–1273,1291–1294; scripts/client_zoo.py:617–619,634–637; scripts/stream_soak.py:658–661,767–785. The first planned command replaces the root qdisc (network_fault.py:107).
- **Interfaces and call sites:** each runner dispatches a privileged command and increments installed_steps only after the command wrapper returns.
- **Tests and intent evidence:** scripts/test_network_fault.py:135–268; test_stream_soak_stalls.py:88–103. The declared finally/restore contract requires restoring after failure; no executed interrupted-install test is claimed.
- **Current representation:** acknowledged successful-step count doubles as cleanup authority.
- **Current complexity or invalid states:** the kernel mutation may succeed before timeout, interruption or command-recording error; zero acknowledged steps can coexist with an installed root tree, skipping teardown.
- **Why material:** failed acquisition can leave the workstation's controlled path modified and future observations misleading.
- **Proposed representation:** explicit Prepared → MutationAttempted/Uncertain → Installed → Restoring → Restored/Uncertain state, attaching the cleanup obligation before dispatch after successful preconditions.
- **Why simpler:** cleanup responsibility is independent of command acknowledgment; logs no longer have to reconstruct whether cleanup is owed.
- **Implementation scope:** the three runners and their lifecycle tests; retain existing command plans and restoration helpers. No firmware or persisted format change is inherently required.
- **Smallest credible slice:** fix the first-mutation obligation in network_fault, then apply the same narrowly tested rule to the two other owners.
- **Regression risks:** blindly tearing down a partial/unowned tree could delete another actor's state. Reconcile observed handles/baseline and refuse unowned removal; do not turn a boolean fix into unconditional deletion.
- **Migration concerns:** no stored-data migration; preserve primary trial failure independently of cleanup result and verify restored state.
- **Existing validation:** plan/refusal/restore-listing and all-steps-attempted tests above.
- **Additional validation required:** real isolated network namespace or equivalent authorized lab path; interrupt after first kernel mutation before acknowledgment, command timeout, absent partial resources and concurrent/unowned change. Unit tests alone do not prove tc restoration.

### F02 — Measure OTA health within one network generation

- **Identity:** F02; SM08; verdict recommend.
- **Primary evidence:** firmware/src/ota.rs:153–167; firmware/src/net.rs:93–99; core/src/network_lifecycle.rs:52–80.
- **Interfaces and call sites:** mark_valid_when_healthy reads Network; boot calls it at lib.rs:125–126; otadata remains the validity authority.
- **Tests and intent evidence:** ota.rs:131 documents continuous Wi-Fi; network_lifecycle tests prove same-address rejoin revokes old generations. The health loop itself is target-only here.
- **Current representation:** optional uptime start plus sampled address-present boolean every five seconds.
- **Current complexity or invalid states:** a brief disconnect/reconnect between samples changes generation but preserves up_since, so disconnected intervals can count toward the stated 60-second continuous gate.
- **Why material:** rollback acceptance depends on a health condition stronger than the one the loop establishes.
- **Proposed representation:** WaitingForNetwork or Observing { generation, since }; reset on generation change even if both sampled addresses are present. Revalidate the current generation at the mark boundary; do not claim an atomic no-future-disconnect guarantee.
- **Why simpler:** one generation owns one continuity interval, reusing the app's existing network authority.
- **Implementation scope:** small host-testable health-timer policy used by ota.rs; preserve mutex ownership, otadata-derived status, mark-error retry and the healthy-time requirement.
- **Smallest credible slice:** timestamp/generation policy and same-IP transient reconnect regression, then target integration.
- **Regression risks:** changing deadline equality, needless repeated marking or holding unrelated network locks over flash operations.
- **Migration concerns:** no persisted or HTTP schema change; do not restore the removed duplicate validated flag.
- **Existing validation:** network lifecycle tests and existing OTA image/pusher contracts, not a complete health proof.
- **Additional validation required:** changed generation with address present at both polls, uninterrupted interval, disconnect at threshold, unavailable snapshot and failed mark retry; actual pending-slot/rollback acceptance on hardware.

### F03 — Judge receiving against the actual end of observation

- **Identity:** F03; SM11; verdict recommend.
- **Primary evidence:** scripts/client_zoo.py:339–370; mpv unavailable result at:135–152, sampled at:404–407.
- **Interfaces and call sites:** receiving_at_end feeds pair_verdict; its output can gate a passing client result while the process is still alive.
- **Tests and intent evidence:** scripts/test_client_zoo.py:218–247 covers progress, flat tails, empty data and insufficient valid observations, but not old growth followed by a long unavailable tail.
- **Current representation:** remove unavailable samples, then define the final window using the last remaining valid timestamp.
- **Current complexity or invalid states:** old growth followed by missing IPC readings can still become receiving_at_end=true. This is a reachable adapter-specific static path, not evidence of stopped audio.
- **Why material:** operators and agents may treat stale evidence as a current acceptance result.
- **Proposed representation:** preserve actual observation end, latest valid progress/time and explicit fresh/unavailable classification; compare against the real final window.
- **Why simpler:** freshness is a first-class input rather than an inference after missing samples disappear.
- **Implementation scope:** receiving_at_end, verdict caller and tests; freshness fields in result JSON only after consumer review if exposed.
- **Smallest credible slice:** reject or explicitly mark unavailable a long missing tail after old progress, while retaining the agreed short-transient tolerance.
- **Regression risks:** changing verdicts for benign mpv IPC glitches; unavailable must not be relabeled confirmed stalled playback.
- **Migration concerns:** this changes acceptance semantics. Retained runs need separate rejudgment artifacts, never rewritten original verdicts.
- **Existing validation:** progress-window tests above and adapter tests.
- **Additional validation required:** old growth/long unavailable tail, recovery before the deadline, exact freshness boundary, genuine no-progress and other adapters; agree freshness tolerance before implementing it.

### F04 — Fence all browser gain completions by request ownership

- **Identity:** F04; SM02; verdict recommend.
- **Primary evidence:** firmware/src/app.js:143–177, especially unconditional GET enable/error disable at:152–154.
- **Interfaces and call sites:** initial/five-second polling overlaps sendInput; Sonos polling already uses an epoch at:115–125.
- **Tests and intent evidence:** comment at:142 promises disabled control during the request; test/sonos-web.test.cjs tests adjacent command behavior, but no gain-interleaving case was found.
- **Current representation:** one busy boolean checked before GET dispatch, with no ownership check for every completion path.
- **Current complexity or invalid states:** old GET success can enable during POST or overwrite the later POST result; old GET failure can disable after a successful POST. A visible edit while busy can send no request.
- **Why material:** the setting appears available/saved differently from the operation actually owned by the browser.
- **Proposed representation:** a local gain request epoch plus one rendering decision for applying/available/unavailable. Advance epoch around mutation; stale GET success and error paths cannot mutate the control.
- **Why simpler:** all completions obey the same current-owner rule already used by the neighboring Sonos UI.
- **Implementation scope:** app.js and input-gain UI tests only; no new dependency, endpoint, payload or persistence format.
- **Smallest credible slice:** guard value, disabled state and error paths with the gain epoch.
- **Regression risks:** suppressing the first legitimate later poll, leaving the control disabled on rejection, or treating GET's live value as persistence proof.
- **Migration concerns:** none; preserve focus protection, cadence, timeouts and partial-save error text.
- **Existing validation:** adjacent Sonos async/render unit tests; their minimal DOM is not E2E.
- **Additional validation required:** delayed GET success/failure before/during/after POST success/failure, followed by a fresh poll; real browser interaction with the shipped Settings page. Preserve actual API behavior.

### F05 — Report an unverified hardware write as uncertain

- **Identity:** F05; SM09; verdict recommend.
- **Primary evidence:** firmware/src/codec.rs:65–67 writes then verifies; firmware/src/input_gain.rs:80–92 exits before publishing on verification error; firmware/src/web.rs:207–212 claims the previous value was kept.
- **Interfaces and call sites:** set_pga_gain → Handle::apply → ApplyError::Codec → POST /api/input; GET reads LIVE_REGISTER, which is last confirmed knowledge after this error.
- **Tests and intent evidence:** core input-gain tests validate values/parsing, not native I2C outcome sequences; the current previous-value error and comments assert stronger behavior than the transaction establishes.
- **Current representation:** write failure and post-write verification failure share one Codec outcome, interpreted as no physical change.
- **Current complexity or invalid states:** write succeeds/read fails or mismatches; cached register remains old, but the physical gain is unproved and may have changed.
- **Why material:** a person or agent can trust a false restoration claim and choose an unsafe or ineffective next action.
- **Proposed representation:** distinguish confirmed-applied, confirmed-not-applied where actually provable, applied-but-unsaved and unknown/unverified. Preserve last-confirmed state as such; do not invent rollback or derive hardware state from the cache.
- **Why simpler:** outcome names describe what the write/read sequence proved, not what callers hope happened.
- **Implementation scope:** codec/apply error semantics and HTTP presentation; any GET knowledge field/nullability needs explicit consumer/schema review.
- **Smallest credible slice:** correct the false previous-value claim and add write-success/read-failure regression; then design a bounded read-back/reconciliation surface if needed.
- **Regression risks:** unverified changes to existing response contracts; automatic rollback can fail too. No claim of a currently reachable concurrent apply race: production handlers run on one HTTP task (web.rs:51).
- **Migration concerns:** error-copy correction needs no storage migration; changing gain_db meaning/nullability would be a public contract change, not a silent refactor.
- **Existing validation:** value/register/parser tests and typed Persist outcome.
- **Additional validation required:** successful write plus read timeout, mismatched readback, initial write error, successful verification plus NVS failure, and subsequent successful read-back on the actual codec.

### F06 — Route diagnostic termination through owned cleanup

- **Identity:** F06; SM16; verdict recommend.
- **Primary evidence:** scripts/fault_check.py:315,434–435 launches detached children;:749–775 owns cleanup/final receipt; no signal.signal registration in that file.
- **Interfaces and call sites:** fault-check wrapper and main's child/resource lists; SIGTERM/SIGHUP default termination can bypass Python finally.
- **Tests and intent evidence:** encoder_fault_check.py:433–437 and retention-check:60–63 already translate these signals into controlled cancellation.
- **Current representation:** cancellation handling covers caught exception/KeyboardInterrupt, while ordinary external termination is outside the lifecycle.
- **Current complexity or invalid states:** harness exited, detached UART/decoder still running, final receipt absent.
- **Why material:** later runs can contend for ports/resources and agents cannot distinguish running acquisition from completed cleanup.
- **Proposed representation:** one controlled cancellation path for TERM/HUP/INT, preserving the primary interrupted result while cleaning owned children and finalizing evidence.
- **Why simpler:** external cancellation enters the existing resource owner instead of bypassing it.
- **Implementation scope:** fault_check.py signal setup and subprocess lifecycle tests; no new runner superclass.
- **Smallest credible slice:** install the established local signal-to-cancellation behavior and assert descendants are reaped.
- **Regression risks:** second signal during cleanup, indefinite wait, swallowing original failure or labeling cleanup as a passing experiment.
- **Migration concerns:** no persisted/schema migration; retain existing exit/result distinction and private logs.
- **Existing validation:** scenario/helper tests; neighboring controlled-cleanup patterns.
- **Additional validation required:** real harness subprocess/owned child termination by TERM and HUP, repeated interrupt, partial startup and receipt-write failure; no mock process success as E2E proof.

### F07 — Reconcile an OTA effect before suggesting a retry

- **Identity:** F07; SM08; verdict recommend, narrowed by independent review.
- **Primary evidence:** scripts/ota_push.py:134–156; firmware/src/ota.rs:270–279.
- **Interfaces and call sites:** POST may commit the boot slot before response delivery; the client exits on OSError without querying whether the effect happened. It substitutes boot_before=None after missing baseline identity.
- **Tests and intent evidence:** test_ota_push.py:47–56,87–103 covers unreachable server and supplied identity progression. It lacks lost response after commit and missing-baseline/same-image cases.
- **Current representation:** exception/refusal/accepted/new-image identity are treated as one linear success/failure transaction.
- **Current complexity or invalid states:** a transport error does not prove no update; and expected SHA plus a non-null token cannot prove restart when the baseline boot token was unknown.
- **Why material:** agents may repeat an already-applied update or report a same-image pre-existing boot as a proved restart.
- **Proposed representation:** explicit NotSent/Refused/OutcomeUnknown/BootObserved states and bounded read-back reconciliation. Require known baseline or other actual restart evidence before claiming a restart. Unknown is not a license to blindly reupload.
- **Why simpler:** one transaction result describes effect knowledge, so callers do not infer retry safety from an exception string.
- **Implementation scope:** OTA client and tests; preserve the script's documented **boot confirmation** scope. Durable slot validation is a separate fact, not a new mandatory success condition imposed by this audit.
- **Smallest credible slice:** resolve post-upload transport errors by bounded identity/status observation; handle missing-baseline same-image proof explicitly.
- **Regression risks:** falsely confirming a pre-existing image, extending waits beyond bounds, exposing tokens, or changing exit semantics without documentation.
- **Migration concerns:** no firmware storage change required; any new structured result/exit mapping needs a deliberate CLI contract update.
- **Existing validation:** image/token/refusal and identity wait tests; some injected fetch tests cover policy, not real transport E2E.
- **Additional validation required:** real local HTTP peer commits effect then drops reply, baseline identity absent, same-image upload, rollback/old image, deadline expiry and pending validation. Hardware remains needed for actual OTA behavior.

### F08 — Make reboot recovery an explicit durable appliance lifecycle

- **Identity:** F08; SM01; verdict recommend through existing P1 73qa, not a new duplicate ticket.
- **Primary evidence:** SonosConfig at core/src/sonos.rs:28–55 lacks durable playback intent; firmware/src/sonos.rs:1041–1084 starts Stopped; autoplay test at core/src/sonos.rs:506–519 requires quiet first.
- **Interfaces and call sites:** boot, saved speaker/config, current session/queue, discovery, ownership checks and stream readiness.
- **Tests and intent evidence:** the accepted 73qa requirement and gotchas.md's unattended-recovery entry; existing test documents current behavior. The earlier preflight had no hardware and cannot substitute for power-cut acceptance.
- **Current representation:** saved destination/settings plus RAM-only session/intent. Control reconnection and signal-triggered autoplay cannot reconstruct lost playback intent.
- **Current complexity or invalid states:** remembered destination can coexist with no playback and no user-visible physical recovery path; dashboard Play is technically available but fails the appliance requirement.
- **Why material:** this is the principal user-facing reliability gap discussed before the audit.
- **Proposed representation:** one durable last-established intent plus a separately owned boot-recovery lifecycle: ineligible/waiting for readiness/reconciling/recovering/observed playback/canceled/deferred. Finite active retry cycles must reconsider when dependencies return without requiring a browser.
- **Why simpler:** reboot recovery stops borrowing the semantics of quiet-triggered autoplay or an old in-memory session.
- **Implementation scope:** 73qa's reviewed design across persistence, boot readiness, Sonos control and honest status; shared A1S/S3 logic with target-specific acceptance.
- **Smallest credible slice:** settle durable-intent transitions and an executable host policy contract; keep physical baseline/ownership cases explicit until hardware is available.
- **Regression risks:** replaying intentional Stop, source takeover, stale group/address/URI, boot loops, excess NVS writes and pretending read-then-write is atomic.
- **Migration concerns:** persisted intent/default/schema policy needs review. Do not infer intent from selected speaker or legacy config. No second config fallback without approval.
- **Existing validation:** current autoplay/cancellation/network/queue tests; retained ownership experiments distinguish observed facts from desired behavior.
- **Additional validation required:** actual power removal/restoration with continuous input; delayed network/speaker return; known Stop/disable/destination change; foreign source; repeated reboot; interrupted persistence; both target boards. Explicitly resolve unobservable Stop and the SOAP observation-to-write race without claiming guarantees the protocol does not supply.

### F09 — Expose why recognition is waiting

- **Identity:** F09; SM06; verdict recommend as an observability/product contract change.
- **Primary evidence:** core/src/policy.rs:191–205; firmware/src/recognizer.rs:64–103; recognition_admission.rs:8–26.
- **Interfaces and call sites:** policy/admission own schedule decisions; recognizer owns fingerprint and HTTP work; SongStore/API/browser project the result.
- **Tests and intent evidence:** policy/admission tests cover sync/sample/defer/backoff decisions; public Searching is deliberately a broad projection, not an execution phase.
- **Current representation:** unsynced clock, initial audio wait, insufficient fresh input, retry delay, fingerprinting and requesting can share the same outward label; publication follows blocking work.
- **Current complexity or invalid states:** an agent or person cannot tell expected waiting from a stalled operation from the public state alone. This is a visibility gap, not proof that the recognizer is broken.
- **Why material:** repeated log reconstruction and unnecessary retries/debugging are avoidable.
- **Proposed representation:** a diagnostic phase/reason maintained by the actual recognizer owner and published before/after blocking work; sample requirement comes from admission's calculation, not duplicated arithmetic.
- **Why simpler:** consumers read actual cause rather than reverse-engineering timing from a broad display state.
- **Implementation scope:** policy/admission decision facts, recognizer, store/API/UI; choose vocabulary and schema before implementation.
- **Smallest credible slice:** distinguish waiting for clock/audio/deadline from active fingerprint/request, keeping recognition algorithm and retry rules unchanged.
- **Regression risks:** stale phase after error/defer, phase/policy snapshot disagreement, accidental pacing changes and strict host validators rejecting schema changes.
- **Migration concerns:** no required NVS change; API additions still need explicit consumer/size-cap review. Missing reading must not silently become confirmed quiet.
- **Existing validation:** policy, admission, feed and fixture tests inspected.
- **Additional validation required:** phase transitions on unsynced clock, pre-request gap/reset, deferral, encoder/HTTP/parser error, 429, and publication before blocking work; real target timing separately.

### Expected UX, DX and AX effects

| Finding | UX | DX | AX |
|---|---|---|---|
| F01 | Fault testing leaves the controlled path recoverable | Cleanup follows resource ownership, not a command counter | Unknown mutation has a reconciliation path |
| F02 | Update health claim matches the stated continuous interval | Existing network epoch defines reset rules | Validity observation can be trusted within its contract |
| F03 | Release evidence stops claiming fresh playback from old data | Clear final-time/freshness invariant | Unavailable evidence remains distinct from pass or stall |
| F04 | Gain control reflects the latest owned action | One completion-ownership rule | Applying/available UI no longer contradicts request state |
| F05 | No false previous-gain assurance | Error variants match hardware knowledge | Retry/re-read decisions start from truthful uncertainty |
| F06 | Test runs do not leave competing acquisition children | One local cancellation/cleanup owner | A terminated harness has a verifiable final outcome |
| F07 | Update result explains what was actually observed | Upload acknowledgment and restart proof are distinct | No blind retry after a potentially completed effect |
| F08 | Power restoration requires no IP lookup or dashboard | Recovery owns explicit durable intent | A boot exposes a discoverable recovery phase/reason |
| F09 | Expected recognition waiting has an explanation | Scheduling facts have one owner | Agent can distinguish blocked, working and retry scheduled |

## 4. Smallest credible implementation slices

1. **Browser gain response ownership (F04).** Change one local control and its tests;
   keep endpoints/payloads/storage unchanged. Write the delayed-completion regression
   first, verify RED, apply the epoch rule, verify GREEN and actual browser behavior.
   Run scripts/check before declaring completion. No audio timing or new library.
2. **Network-fenced OTA health (F02).** Extract only the continuity decision; pin
   same-address generation changes and retry behavior in tests. Preserve bootloader
   validity authority. Hardware rollback acceptance remains required.
3. **Host cleanup and proof (F01/F03/F06).** Separate units: pre-dispatch cleanup
   obligation, final-window freshness, and signal-owned process cleanup. Use real
   isolated resources for integration/E2E; do not test only a fake command's return.
4. **Truthful gain and OTA outcomes (F05/F07).** Correct uncertainty first; review any
   observable schema/exit changes and all consumers. Never add a second source of
   truth, automatic rollback assumption or undocumented retry.
5. **Unattended recovery (F08/73qa).** Continue the product design against the existing
   requirement. Make host policy/persistence tests possible without pretending they
   replace speaker/power-cut evidence. No dashboard intervention as normal fallback.
6. **Recognition reason (F09).** Add diagnostics from the decision owner after the
   API contract and freshness semantics are reviewed; preserve scheduling behavior.

These are proposed units, not an executed implementation plan or permission to
erase/flash a board. Any implementation uses TDD, targeted integration/E2E and the
canonical check; no hooks are bypassed. Source-only audit cannot establish hardware
compatibility, stack headroom, audio continuity or a zero-regression guarantee.

## 5. Explicit no-change decisions

- **SM03:** preserve immutable deadlines, live/exact distinction, slot/lease/permit
  ownership, delayed close and uncertain-descriptor handling. Replay/Loom/socket
  tests encode material ordering. Phase metadata cleanup is optional, not a bug fix.
- **SM04:** preserve sole publisher, atomic accepted/committed stages, generation
  identity, bounded Retry and capture-owned resets. A large capture reducer would
  move hardware sequencing without an evidenced simplification.
- **SM05:** preserve operator epochs, ring ownership and health ACK/publication rules.
  Local phase-payload enums could reduce Options, but no present functional defect
  was established and they rank below the concrete gaps.
- **SM07:** preserve network generation authority, same-IP invalidation, DHCP handling,
  clock independence and spawn/reset distinction. Add boot/provisioning states only
  through the separate approved installer design, not as a claim of current support.
- **SM10:** preserve independently fresh observations and explicit unavailability.
  Lifecycle state, diagnostic validity, family age and acquisition time are different
  facts; a shared enum would blur them. Inspecting metrics must not control playback.
- **SM12:** preserve scope/applicability, incomplete/complete/pass distinctions,
  actual child exits, isolated source inputs and independent negative oracles.
  A generic runner would conceal differing acceptance contracts.
- **SM13:** keep bounded, explicitly enabled experiments distinct from production.
  Retrospective receipt completion cannot imply successful runtime operation.
- **SM14:** preserve algorithm-local accumulation and RAII ownership; no reason to
  introduce user-facing FSM types for bit writers, CRCs or a single-shot CLI.
- **SM15:** keep trial ownership/cleanup distinct from production playback intent.
  An observed successful cleanup cannot turn a failed acquisition into a pass.

## 6. Cross-cutting decisions and agent walkthroughs

Do not merge these independent dimensions:

- desired/saved configuration versus active runtime resources;
- command accepted versus effect observed versus result durably saved;
- absent evidence versus stale evidence versus confirmed failure;
- resource revocation versus actual release versus checked native close;
- event/device time versus receipt/host-arrival time;
- boot/control reconnection versus restored playback intent.

Common principles justify local contracts, not one shared FSM package. Reuse the
existing network generations, tokens, immutable epochs and actual-owner receipts.
Prefer phase-specific payloads only when they remove a concrete duplicated fact or
impossible combination, and keep real orthogonal states orthogonal.

```mermaid
flowchart LR
  I[User intent and saved policy] --> O[Lifecycle owner]
  O --> R[Owned resources and side effects]
  R --> E[Identity-bound outcome evidence]
  E --> V[UI and agent observations]
  V --> D[Next legal action or reconciliation]
  D --> O
```

This is a proposed operating contract, not a new global runtime or a claim that all
existing endpoints already expose it.

| Journey / failure | Source-based result | Needed change or existing boundary |
|---|---|---|
| Cold-start agent chooses a command | Partial: README and scripts/check expose useful commands, but hidden phase knowledge still appears at outcome seams | Use this map and owner-specific state/evidence; do not turn memory into authority |
| Gain edit while a poll returns | Fails under the static F04 ordering | Response ownership and delayed-response tests |
| Update reply lost after effect | Result unknown is not reconciled, F07 | Query actual identity/boot outcome before retry |
| Reboot with continuous input | Current implementation does not restore playback, F08 | Durable appliance recovery; no physical test available here |
| Source takeover/cancellation | Tokens/leases reject stale local work; SOAP read/write is not atomic | Preserve current checks and disclose remaining protocol boundary |
| Temporary dependency unavailable | Stream polls and metrics already have separate silence/freshness contracts | Preserve tolerances; never equate unknown with current receiving |
| Malformed input | Explicit limits/enums/parsers inspected | Retain existing tests and refusal semantics |
| Interrupted host mutation | F01/F06 cleanup gaps | Owned reconciliation and signal path |
| Concurrent or stale local actor | Existing tokens, revisions and epochs are sound in reviewed core paths | Reuse their authority instead of inventing status flags |
| Evidence or budget exhausted | Existing complete/loss/overflow/deadline distinctions are generally sound | F03 freshness and F07 effect knowledge need correction |
| Conflicting documentation | Several comments/prose disagree with code | Corrections below, separate from runtime behavior |
| External/untrusted text | Song text is rendered as text; bounded parsers treat received data as data | No new instruction-executing capability is proposed; this is not a security audit |
| Inaccessible hardware | Runtime verification blocked by missing hardware | Static evidence remains labeled; no invented acquisition results |
| Learning/invalidation | Prior audit and gotchas helped avoid repeating fixed work | Report revision/scope and superseded candidates; no new memory service |

All walkthroughs above are source-based reasoning. They are not executed browser,
network, firmware, speaker or power-cycle tests.

## 7. Rejected, deferred and superseded candidates

| Candidate | Disposition | Reason / authoritative owner |
|---|---|---|
| Replace Sonos session Options with enum | Superseded | Already implemented in Session; SM01 |
| Centralize HTTP body reads/telemetry queues/request parsing again | Superseded | Prior audit changes are present; SM02/03/10 |
| One universal app state machine or request/runner framework | Rejected | Legitimate independent owners/clocks and duplex states; would relocate complexity |
| QueueState as Empty/Reserved/Published | Deferred | Concrete duplicate intent/snapshot coupling at sonos.rs:436–479, but current guards/tests establish valid private sequences. Consider only with queue work; preserve same-intent republishing. |
| Pending header/frame payload union | Deferred | stream_pipeline.rs:430–462,698–700,733–736,808–849 duplicates pending source from receipt. Good local opportunity when touching this code; no demonstrated runtime defect. |
| Encoder acquisition/read phase enum | Deferred | stream_pipeline.rs:61–79,174–258 has coupled cursor/wait Options. Keep ordering/replay tests; not ahead of concrete failures. |
| EncoderHealth phase enum | Deferred | encoder_health.rs:23–129 has private guard-order coupling; state/evidence union can help later, but current boundary tests are extensive. |
| CaptureHealth booleans to enum | Rejected for now | No material defect or complexity reduction established; private transitions are small and tested. |
| Concurrent gain save reordering | Rejected as current reachable bug | Production web handlers run on one HTTP task. Dropping I2C lock before NVS alone does not establish concurrent callers. |
| OTA success must wait for durable validation | Rejected as silent contract expansion | ota-push explicitly promises boot confirmation. Validation may be an explicit future mode; F07 is narrower. |
| Same URI proves permission to resume | Rejected | Stop ambiguity and SOAP observation-to-write race remain; F08 |
| Manual dashboard Play satisfies reboot recovery | Rejected by Doctor Biz | Appliance requirement recorded in 73qa/gotchas; F08 |
| Missing measurement means confirmed quiet | Deferred product presentation issue | Store deliberately retains historical level while freshness gates presence; new label/schema requires design, not changed physics. |
| Capture gap automatically revokes an already-copied recognition request | Deferred product contract | Current deferred invalidation does not provide that guarantee; no requirement to invent one. |
| Mono cancellation is a broken capture state | Rejected | Stereo energy and mono fingerprint input have deliberate different math; any channel policy change is separate. |
| Slots are held until checked close | Stale documentation | Actual release at handoff: stream_pipeline.rs:895–906; tests/close_reaper.rs:73,323. Correct comments at stream_pipeline.rs:857, stream_wait.rs:1,334, socket_close.rs:66,74 and stream.rs:534 in a later scoped edit. |
| Device metrics body cap is 4096 | Stale documentation | .agent/grafana/DEVICE.md:32,109–111 versus current firmware/host 4608 constants; correct prose separately. |
| Installer, serial provisioning, S3 and reboot FSMs already run | Rejected | Those documents describe planned work; they are not current firmware state. |

## 8. Audit-of-audit results

- **Coverage: pass after correction.** A fresh independent pass found seven missing
  host diagnostic boundaries. They were individually inspected and added as SM16,
  rather than hidden by broadening a completed row. No missing current firmware/core
  lifecycle subsystem remained within the stated scope.
- **Duplication/authority: pass.** Source portions have primary owners: audio meters
  versus recognition buffers, encoder versus listener pipeline, production versus
  harness state, and diagnostic observation versus admission. PSRAM listener storage
  is assigned to SM03. F01 spans three actual runner owners under one invariant.
- **Materiality: pass.** Proposed enums without demonstrated urgent benefit are
  deferred. Nine accepted findings have concrete failure/visibility/product effects;
  no line-count or framework preference is a finding.
- **Schema completeness: pass.** Each accepted finding records identity, owner,
  evidence, callers, tests/intent, present state, consequence, proposal, scope,
  smallest slice, risk, migration, existing/additional validation and ranking.
- **Ranking: pass.** Owned cleanup/rollback/evidence correctness outrank cosmetic
  refactors. F04 is still the smallest low-blast-radius starting point. F08 remains
  separate P1 product work with unresolved protocol/hardware prerequisites.
- **Independent challenge: pass with narrowing.** Six concrete findings were checked
  against current source by a fresh reviewer. OTA restart proof was narrowed: a
  missing pre-upload boot token cannot establish a new boot; durable validation is
  outside the present boot-only CLI promise. No static possibility became an alleged
  measured incident.
- **Regression verification: not run.** This skill's audit contract forbids running
  tests/builds or changing implementation. No runtime behavior or deployment changed.

## 9. Repository integrity

Baseline revision: fc081d6 on wip/sonos-power-recovery. Baseline full porcelain
status had these five pre-existing untracked entries:

```text
?? .kata.toml
?? docs-ignore/victrola-hacks.tgz
?? docs/superpowers/plans/2026-10-10-device-metrics.md
?? kata-export-20261011T161210Z.jsonl
?? output.txt
```

Final full status and revision/branch comparison is recorded by the coordinator
immediately before the sole report write. The audit leaves those pre-existing
entries untouched. Status/HEAD comparison is not a byte-for-byte attestation of
ignored files or untracked contents.

- **Comparison:** unchanged before report write.
- **Integrity verdict:** pass for recorded status, revision and branch.
- **Sole post-audit repository write:** docs/sift-audit-2026-11-08.md.
- **Implementation, configuration, deployed state and tracker mutations:** none.

The report is a complete source-audit artifact, not proof that its proposed fixes
are implemented or that hardware acceptance has passed.
