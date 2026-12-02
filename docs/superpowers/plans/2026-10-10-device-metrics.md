# Device Metrics Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Expose existing numeric observations through a bounded firmware cache and proposed `GET /api/metrics`, without adding capture work.

**Architecture:** The existing metrics owner alone publishes small `Copy` families through a separate `try_lock` cache. HTTP copies that cache with `try_lock`, releases the guard, then serializes into a bounded heap buffer. Source acquisition times survive every HTTP read.

**Tech Stack:** Existing Rust std, serde/serde_json, ESP-IDF 5.5.5, esp-idf-svc 0.53.0; host integration tests path-import firmware modules into esp-shazam-core.

**Spec:** `docs/superpowers/specs/2026-10-10-device-metrics-design.md`

## Global Constraints

- No new dependency, task, channel, capture argument, producer instrumentation or ISR change. No new ring lock, queue consumer, stack scan, or heap query.
- Only the existing metrics task publishes; publication and HTTP use `try_lock`, never nest cache and source guards, and never format, allocate, log or query timers under the cache guard.
- Target static cache including mutex and local snapshot each **<=768 bytes**; serialized response **<=4096 bytes**. These limits require host tests and pinned target compile-time checks, not estimates.
- First-touch the cache mutex beside listener/encoder queue initialization before capture starts. Existing HTTP timeout policy stays unchanged; no absolute latency claim.
- Startup families are `None`/JSON null. Actual zero counters remain zero. Missing runtime and unscanned startup/boundary stack are absent; measured Window stack zero is a valid zero, not absence.
- Do not serialize Config, peer addresses, errors, audio, song/history, probe arrays, or listener-session details. `/api/state` stays unchanged.
- Boot token and build attestation are explicitly null. No host-derived capture count rates until a verified boot-token follow-up. Encoder epoch/window is not boot identity.
- This is the first firmware unit. amqe stays open for collector, dashboard, identity and matched live overhead acceptance.

## Review Focus

- Boundary/failure after a valid encoder window must replace that window, not re-date it as current (Tasks 1–2).
- A response after many polls may contain old observations; only served time advances (Tasks 1 and 3).
- Contention and poison must fail promptly without panic, partial family writes or invented samples (Tasks 1 and 3).
- Maximal integer values and long field names must fit the body limit, with explicit overflow failure (Tasks 1 and 3).
- Unscanned startup/boundary stack and invalid runtime must remain absent, while measured Window stack zero and real zero counts remain present (Tasks 1–2).

## Files and ownership

Create `firmware/src/device_metrics.rs`: pure numeric types, cache, encoder projection, bounded response preparation. Create `core/tests/device_metrics.rs`: path-import the production module and real telemetry types, following `core/tests/encoder_telemetry.rs`. Create `core/tests/device_metrics_http.rs`: real loopback HTTP/socket integration using the same response preparation function. Add small internal cache tests in `device_metrics.rs` for holding/poisoning its actual mutex. Modify only narrow call sites in `firmware/src/{lib,audio_in,stream,web}.rs`.

Parent owns overlap with ongoing firmware work, canonical checks, target build/stack inspection, flashing and hardware/network acceptance. Implement tasks sequentially in clean agent contexts; each context gets this plan, the spec and its task's interface. No worktree. Parent handles commits after reviewing exact files; never stage unrelated work.

Estimated change: 250–350 Rust source LOC and 180–260 test LOC. The estimate includes explicit schema and real contention/serialization tests; no full source record copies.

## Exact shared contract

All types below derive `Clone, Copy, Debug, Serialize`; sample structs also derive `PartialEq, Eq`. All schema strings are fixed literals. Fields have the following exact names/types:

- `Capture`: `capture_begin_us: u64`, `capture_end_us: u64`; `read_frames`, `callbacks`, `queue_overflows`, `software_dropped_frames`, `read_errors`, `restarts`, `supervisor_restarts`, `overflow_restarts`, `settling_discarded_frames`, `discontinuities`, `health_restart_requests`, `read_service_delay_estimate_max_us`, `raw_work_max_us`, `meter_work_max_us`, `store_work_max_us`: all `u32`; `raw_read_max_us: u32`; `internal_free`, `internal_largest`, `internal_min_sum`, `psram_free`, `psram_largest`, `psram_min_sum`: all `usize` (source-native byte counts).
- `EncoderWindow`: `window_start_us`, `window_end_us`, `telemetry_epoch`, `telemetry_window`, `encoded_frames`, `resets`, `encode_max_us`, `raw_read_frames`, `raw_read_overruns`, `raw_read_retries`, `encode_wall_total_us`, `raw_wait_total_us`, `raw_wait_max_us`, `encoded_lock_wait_wall_total_us`, `encoded_push_held_wall_total_us`: all `u64`; `block_samples`, `listeners_start`, `listeners_end`: `usize`; `stack_free_bytes: Option<u32>`, `task_runtime_us: Option<u32>`, `runtime_valid: bool`.
- `EncoderObservation`: serde internally tagged `kind`, snake_case variants `Window(EncoderWindow)`, `Boundary { event_us: u64, telemetry_epoch: u64, telemetry_window: u64, reason: BoundaryReason }`, `Failure { event_us: u64, telemetry_epoch: u64, telemetry_window: u64 }`. `BoundaryReason` has fixed snake_case `Startup`, `Overrun`, `Switched`, `Stopped` variants. Boundary payload counts are not full-window measurements and are excluded. Failure carries no error text/code.
- `Loss`: `observed_device_us: u64`, `dropped: u32`, `loss_occurred: bool`, `metrics_stack_free_bytes: Option<u32>`. Separate listener/encoder families preserve independent timestamps. These are authoritative queue drop counts, not inferred loss totals.
- `Snapshot`: `capture: Option<Capture>`, `encoder: Option<EncoderObservation>`, `listener_loss: Option<Loss>`, `encoder_loss: Option<Loss>`; empty means all None. No dynamic strings or collections.
- Serialized `Response`: `schema_version: u8` fixed 1, `served_device_us: u64`, `boot_token: Option<&'static str>` fixed None, `build_attestation: Option<&'static str>` fixed None, plus the four Snapshot fields (flattened). No source timestamp is generated by response preparation.
- `Cache` wraps private `Mutex<Snapshot>`; `pub(crate) static CACHE: Cache`; `const fn new() -> Self`; `fn initialize(&self)` (startup blocking first touch only); `fn publish_capture(&self, value: Capture) -> bool`; `fn publish_encoder(&self, value: EncoderObservation) -> bool`; `fn publish_listener_loss(&self, value: Loss) -> bool`; `fn publish_encoder_loss(&self, value: Loss) -> bool`; `fn snapshot(&self) -> Result<Snapshot, Unavailable>` where fixed `Unavailable::{Contended, Poisoned}` distinguishes both failures. Publication returns false on either error without recovering poison.
- `fn project_encoder(record: &crate::encoder_telemetry::Record) -> EncoderObservation`: copies only allowlisted fields; no queue access or allocation.
- `const MAX_BODY_BYTES: usize = 4096`; `fn prepare_response(cache: &Cache, served_device_us: u64) -> Result<Vec<u8>, ResponseError>`; `ResponseError::{Unavailable(Unavailable), Allocation, Serialization}`. Take a snapshot first, release guard, allocate empty Vec with `try_reserve_exact(MAX_BODY_BYTES)`, and use a private `std::io::Write` adapter that rejects writes exceeding MAX_BODY_BYTES before appending. Serialize with `serde_json::to_writer`; never grow past requested bound. Do not stack-allocate a 4096-byte array. Vec allocator capacity rounding is not the wire-size guarantee; adapter length is.

## Task 1: Numeric cache and bounded serialization

**Files:** Create `firmware/src/device_metrics.rs`, `core/tests/device_metrics.rs`; add ABOUTME headers. No firmware call sites yet.

**Consumes:** Existing encoder telemetry Record/Window/Boundary types and std/serde already in dependencies.

**Produces:** All shared-contract types and methods above. Cache storage and writer stay private. Host test path imports follow existing telemetry test stubs/includes, not a second implementation.

- [ ] Write failing tests `startup_is_unavailable`, `capture_fields_keep_units`, `polling_preserves_acquisition_times`, `window_boundary_failure_replace_in_order`, `invalid_runtime_and_unscanned_stack_are_null`, `loss_receipts_are_independent`, `maximal_response_fits`, `writer_rejects_4097_bytes`, `cache_sizes_fit`. Assert startup JSON has schema 1 and null families/identity; populate unique independent values and assert exact JSON fields. Serialize at served times 10 and 20 and assert family timestamps unchanged. Project real Window/Boundary/Failure records; boundary/failure JSON has no encoded_frames/window_end_us. Test runtime_valid=false with a nonzero raw runtime still yields null; startup/boundary observations have no stack measurement; a measured Window watermark of zero remains Some(0)/JSON zero; valid runtime zero and counter zero remain zero. Fill every integer with its type maximum and every family present; assert body <=4096. Assert `size_of::<Cache>() <=768` and `size_of::<Snapshot>() <=768`.
- [ ] Run `cargo test -p esp-shazam-core --test device_metrics`; expect failure for missing production module/interfaces, record it.
- [ ] Implement exact contract. Add compile-time size assertions for Cache and Snapshot in production module so target build enforces limits too. `project_encoder` matches borrowed payload; Window is never copied wholesale. Map task_runtime_us through runtime_valid only. Window records come from the existing measured owner_sample(..., true) path, so their stack value is Some(w.stack_free_bytes), including zero; Boundary/Failure carry no stack field. Do not blanket-filter zero or couple stack validity to runtime_valid. Cache guard covers only a family assignment or Snapshot copy.
- [ ] Add internal tests using the actual private cache mutex: hold its guard while another thread calls every publish method and snapshot, assert immediate false/Contended; poison with a panicking guard owner then assert false/Poisoned without recovery. Use barriers/channels and a generous receive timeout as a deadlock detector, not a latency benchmark. After releasing an unpoisoned guard assert samples did not change on rejected publication. Concurrent real readers/writer assert each copied family's begin/end and paired counts remain coherent. Serialize a saved snapshot while a writer successfully publishes, proving serialization does not retain the mutex.
- [ ] Run `cargo test -p esp-shazam-core --test device_metrics`; all tests pass, no new warnings. Parent reviews and commits `feat: add bounded device metrics cache` with exact paths.

## Task 2: Publish existing owner observations

**Files:** Modify `firmware/src/lib.rs`, `firmware/src/audio_in.rs`, `firmware/src/stream.rs`; extend `core/tests/device_metrics.rs` projection coverage.

**Consumes:** Task 1's CACHE, Capture, Loss, project_encoder and publish methods.

**Produces:** First-touch before capture and numeric snapshots from existing observations only; original UART output and reset semantics preserved.

- [ ] Add failing projection tests using production encoder records, including each BoundaryReason and Window raw-read nested fields; compare exact expected scalar values. Extend counter-zero/wrapping fixtures: u32::MAX remains u32::MAX and subsequent zero is zero, with no synthesized delta/rate.
- [ ] Run the Task 1 host test command. Mapping cases already implemented by Task 1 are regression checks, not invented red tests; record which assertions exercise existing code. For any missing case, first observe the failing assertion before fixing its projection. ESP-IDF-only call sites require the target/live gates below; do not claim host projection tests execute log_capture.
- [ ] Declare `mod device_metrics` in lib.rs and call `device_metrics::CACHE.initialize()` beside `listener_telemetry::EVENTS.initialize()` and `encoder_telemetry::EVENTS.initialize()` before audio capture startup. Do not alter task ordering or stacks.
- [ ] In `audio_in::log_capture`, bind the existing log-expression swaps to locals exactly once: READ_SERVICE_DELAY_US, RAW_WORK_US, METER_WORK_US, STORE_WORK_US and `stream::take_raw_read_max_us()`. Use those same locals in existing log arguments and Capture. Map `frames -> read_frames`, `dropped -> software_dropped_frames`, `gaps -> discontinuities`, `free/largest -> internal_free/internal_largest`; copy other named locals and `counters.callbacks/queue_overflows` directly. Preserve original capture_begin_us/capture_end_us (heap samples follow those timestamps; they bound counter acquisition, not an invented atomic whole-system capture). Publish outside all source guards before logging; never second-swap any maximum. Other staging/runtime/deficit log fields remain untouched.
- [ ] At `stream::render_encoder_event` entry, call `CACHE.publish_encoder(project_encoder(record))` before rendering. This function runs after EVENTS.take() has released the queue guard; no changes to encoder/capture producers. Boundary/failure replaces prior window only on successful publication; contention leaves the old timestamp to age, never re-dates it.
- [ ] In existing listener and encoder loss receipt branches, capture the already-used `loss_occurred()` and `event_us()` into locals, use each same local in log and Loss publication, reuse the existing `stack_free_bytes` scan. Copy existing `dropped`; do not add polling-time queue reads, scans, counter swaps, or samples outside the existing receipt condition. No loss receipt yet means None, even if queue counters happen to be zero. Publish after source guards have gone; listener and encoder receipts remain separate.
- [ ] Run host tests, review diff for exactly-once swaps and absence of producer/ISR/cache calls. Parent reviews and commits `feat: cache existing firmware owner observations` after target gate below; host tests alone cannot prove ESP-IDF call-site correctness.

## Task 3: Serve the snapshot and verify integration

**Files:** Modify `firmware/src/web.rs`; create `core/tests/device_metrics_http.rs`; extend bounded response tests if needed.

**Consumes:** `prepare_response(&CACHE, served_device_us)` and ResponseError. Existing `web::start` retains server lifetime; no new shared state or serializer mutex.

**Produces:** `GET /api/metrics` registered on existing server. 200 uses JSON charset and `Cache-Control: no-store`; any preparation failure returns 503 fixed body `{"error":"metrics_unavailable"}` with same headers. No internal error details. Socket write errors propagate using existing handler convention.

- [ ] Write failing integration tests using a real Cache and loopback TCP server/client, production prepare_response and real JSON parsing: startup response, two reads of one family with advancing served times, maximal body, contention/poison 503, and successful follow-up after ordinary contention. Do not mock a Cache or serde result. Host harness tests production preparation, while live tests below verify actual EspHttpServer registration and response headers; describe this limit explicitly.
- [ ] Run `cargo test -p esp-shazam-core --test device_metrics_http`; preparation behavior may already pass from Task 1. Record that honestly; host sockets cannot provide a failing test of target-only route registration. The live real GET below is the route acceptance test, and is required before completion.
- [ ] Register the GET handler beside `/api/state`. Read `unsafe { esp_idf_svc::sys::esp_timer_get_time() }` once before preparing response, convert the established nonnegative uptime to u64, and pass it as served_device_us. This matches `stream::event_us`/`audio_in::micros` timer convention. No timer inside cache guard. Complete bounded preparation before entering response/write path. Do not read Store, Sonos, Config, ring or telemetry queues from this handler. Existing HTTP timeout/socket configuration is unchanged.
- [ ] Run both focused host test targets; require pass with no new warnings. Parent runs canonical `scripts/check` from repo root, retains `target/check-logs/run.*` evidence, and requires all applicable stages pass, including firmware-build. Canonical target build is `cd firmware` then `cargo +esp build --release` under the check script's tool activation; target is xtensa-esp32-espidf, IDF v5.5.5, locked by existing manifests/config, no dependency updates.
- [ ] Parent inspects generated target assembly for new metrics owner/HTTP frames and confirms no full encoder Window/probe copy or 4 KiB stack buffer. Follow gotchas.md's LLVM assembly approach rather than trusting GNU objdump's raw words; retain inspection evidence. Compile-time target size assertions must pass. Runtime stack high-water and heap observations remain mandatory live evidence, not something assembly proves.
- [ ] Parent uses the approved sole-owner device/network procedure to issue real GETs: verify route/headers/body <=4096, schema/identity nulls, independent acquisition timestamps/ages across faster-than-source polling, boundary/failure replacement, and stale samples after source inactivity. Exercise unavailable response if controllable without firmware fault injection; distinguish host poison tests from live coverage. Retain malformed/timeout/redirect/future/stale collector cases for the later collector plan, since there is no collector in this unit.
- [ ] Parent performs matched same-image collector-off/on controlled workload tests, including request saturation, capture/encoder counters, heap minima, metrics/HTTP stack headroom and known controlled event trace. Do not claim absolute HTTP latency or harmless overhead without measurements. Record any unexercised hardware case as an acceptance gap. Parent reviews and commits `feat: expose bounded cached device metrics` with exact paths.

## Self-review and follow-up boundary

Spec coverage: cache/synchronization/size/startup/freshness projection are Task 1; sole-owner source acquisition and boot ordering Task 2; endpoint and real acceptance Task 3. All five Review Focus cases have named tests. Host transport security/timeout/body validation, Prometheus, Grafana, verified boot/build metadata, missing stage/listener observations and deployment trust review remain separate work; this plan must not close amqe. Parent must confirm the new numeric LAN route fits the already approved transport/trust scope before implementing it; this document grants no deployment authority.

Known limits: no boot continuity proof; no capture counter rates; no build attestation; skipped cache updates and queue drops reduce completeness; loss families update on existing receipt conditions, not each poll; heap samples occur after capture counter acquisition; no current listener health. No unresolved schema decisions remain for this unit. A measured cache/body bound failure requires reducing allowlisted fields or revisiting the budget with Doctor Biz; do not silently raise either limit.

Execution authorization already exists in the parent finish-all workflow. The writing-plans default confirmation pause is superseded by that explicit instruction; parent continues implementation and review without another approval stop.
