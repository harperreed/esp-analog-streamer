# Linecast: performance audit, 2026-12-02

An outside auditor wrote this report from `docs/performance-audit-brief.md`. Doctor Biz pasted it in on 2026-12-02. The text below is the auditor's. The paste lost its links and its charts; the numbers from the charts are kept as tables.

The maintainer checked five claims against the source on 2026-12-02. See "Maintainer's check" at the end.

Target: `integration/2026-12-01` at `7a3c213`.

## Executive summary

Linecast has reached the point where resource management matters more than general-purpose code optimization. You have built a small real-time audio appliance, and its background workloads are competing with workloads that have hard timing requirements.

I see five particularly promising opportunities:

| Opportunity | Potential impact | Confidence |
|---|---|---|
| Shrink SongRec's FFT history | Recover approximately 1.25 MiB of PSRAM | High, from static analysis |
| Optimize Shine's memory layout and arithmetic | Recover MP3 CPU headroom | High priority, gain unmeasured |
| Introduce workload-aware scheduling | Prevent recognition from interfering with streaming | High |
| Reduce internal RAM commitments | Improve stability under network load | High, exact savings unmeasured |
| Instrument Sendspin end-to-end | Identify otherwise invisible audio dropouts | High |

The most interesting discovery is that SongRec appears to retain substantially more FFT history than its algorithm actually needs. There is a plausible way to recover over a quarter of the board's usable PSRAM without reducing fingerprint quality or changing hardware.

I would pursue that before investing heavily in micro-optimizations.

This is a read-only source and recorded-evidence audit. I have verified the requested commit through GitHub, but cannot access your physical boards, workstation or private evidence directory from this session. No fresh hardware benchmarks have been run.

## 1. The current performance envelope

Using the December 1 measurements.

CPU consumption on core 1, as a percentage of one core during active work:

| Workload | Share of core 1 |
|---|---|
| FLAC encoding | 20-25% |
| MP3 encoding | 88-95% |
| Fingerprint, unconstrained | 100% |

Sendspin CPU consumption remains unmeasured. Fingerprinting is intermittent, not continuous.

Available internal RAM:

| Board and state | Free |
|---|---|
| Office, recognition idle | 49 KB |
| Office, lookup after optimization | 41 KB |
| Office, lookup with full song history | 33 KB |
| Home, Sendspin off | 30.9 KB |
| Home, Sendspin streaming | 20.1 KB |
| Home, streaming low-water mark | 13.5 KB |

Recorded measurements from different boards, builds and workloads. Not a controlled comparison.

The MP3 workload is CPU-constrained. Recognition is both CPU- and PSRAM-constrained. Sendspin is currently constrained by internal memory and uncharacterized delivery latency.

These are three different problems. Treating them as one optimization problem will waste time.

## 2. SongRec is your biggest untapped optimization

Priority: P0. PSRAM and CPU.

`core/src/fingerprinting/algorithm.rs` allocates two FFT history rings:

```rust
fft_outputs: vec![[0.0f32; 1025]; 256],
spread_fft_outputs: vec![[0.0f32; 1025]; 256],
```

Each consumes 1,049,600 bytes.

However, examining the actual history accesses reveals that the unspread FFT history looks back 46 entries. The spread FFT history looks back at most 91 entries, after interpreting its modulo-256 offsets as negative offsets.

There is no obvious requirement to retain 256 entries in either ring.

| Ring | Current rows | Proposed rows |
|---|---|---|
| Raw FFT history | 256 | 64 |
| Spread FFT history | 256 | 128 |
| Total memory | 2,099,200 B | 787,200 B |

This is a calculated saving of 1,312,000 bytes (62.5%, about 1.25 MiB), not a measured hardware result.

You cannot simply change the array lengths. You must translate the existing wrapped offsets, preserve zero-initialized startup behavior and validate wraparound semantics.

### Further fingerprint optimizations

| Optimization | Expected benefit | Risk |
|---|---|---|
| Smaller FFT history rings | Very high memory saving | Low to medium |
| Reuse one persistent generator | Eliminate repeated allocation and initialization | Low |
| Reuse FFT plans and scratch buffers | Reduce lookup setup time | Low |
| Improve peak-spreading memory locality | Reduce PSRAM traffic | Low |
| Replace chfft with ESP-DSP | Potentially faster FFTs | Medium |
| Fixed-point fingerprint processing | Potential CPU and memory savings | High |
| Incremental fingerprint computation | Eliminate large periodic CPU bursts | Medium to high |

Espressif provides optimized FFT implementations in ESP-DSP, including floating-point and fixed-point routines. These deserve a benchmark against chfft, not an assumption that they are faster in your particular pipeline.

### Should the fingerprint workspace be reserved at boot?

Yes.

The current implementation creates the large FFT histories through infallible `vec!` allocations during every fingerprint. This is inappropriate for an optional background feature on a memory-constrained appliance.

I would introduce a reusable, explicitly PSRAM-backed recognition workspace, initialized with fallible allocations. If allocation fails, recognition becomes unavailable while streaming continues.

There is also historical evidence that initializing those large buffers interferes with capture on the other CPU core. `audio_in.rs` records capture servicing delays of up to 31 ms during fingerprint initialization.

Preallocation and reuse address both fragmentation and recurring memory-bandwidth spikes.

Acceptance: compare serialized fingerprints byte-for-byte against the existing implementation across the song fixture corpus, including silence, noise, short windows and ring wraparound. Only then benchmark on hardware.

## 3. Core allocation and scheduling

Priority: P0. Architecture.

One correction to the supplied task table: the priority-11 core 1 task is the capture supervisor. The capture task itself also performs recognition-feed processing and metering on core 0.

Current task placement:

| Core 0: capture and system services | Priority |
|---|---|
| I2S capture | 24 |
| Wi-Fi and system services | |
| Sonos control | 2 |
| Main, health, USB | |

| Core 1: audio delivery and recognition | Priority |
|---|---|
| Capture supervisor | 11 |
| Shared encoder | 7-8 |
| HTTP stream workers | 7 |
| Sendspin | 6 |
| Recognizer | 5 |
| Metrics | 3 |

Some ESP-IDF tasks are not explicitly pinned by Linecast.

### Moving recognition to core 0 isn't enough

The December 1 experiment is particularly revealing:

- Same core as MP3: fingerprints take 100-300 seconds.
- Core 0 at priority 2: watchdog failures.
- Core 0 at priority 1: fingerprints finish normally, but the encoder repeatedly fails.

The third result suggests that contention extends beyond ordinary task scheduling. Shared PSRAM/cache bandwidth, memory initialization, and interactions with networking are plausible contributors. ⚠️ The experiment does not isolate which one.

Espressif explicitly documents that large PSRAM accesses can evict cached flash instructions and incur external-memory access penalties.

### Recommended scheduling architecture

Recognition should be opportunistic, not merely lower priority.

Break fingerprint processing into bounded batches. Between batches, inspect encoder backlog, capture service delay, sender latency and available memory. Suspend recognition work when audio deadlines are threatened.

| Workload | Scheduling policy |
|---|---|
| Capture | Never defer |
| Encoder | Deadline-sensitive |
| Network audio delivery | Deadline-sensitive |
| Health supervisor | Guaranteed periodic execution |
| Recognition | Budgeted and suspendable |
| Metrics | Best effort |
| Song history and UI | Background |

I would retain the current FLAC placement until the task-level profiling is complete. Then test moving output workers and Sendspin to core 0 independently.

Do not enable simultaneous MP3 and recognition simply because the memory now fits.

## 4. Why MP3 is so expensive

Priority: P1. CPU.

The problem is not Rust. It is the combination of Shine's algorithm, memory placement and the target architecture.

### The historical evidence is strong

The October 10 controlled experiment moved Shine's instructions into IRAM without changing the encoder settings.

| Instruction placement | Relative speed | Mean encode wall time |
|---|---|---|
| Flash | 0.725x | 29.8 ms |
| IRAM | 1.000x | 19.0 ms |

Each MP3 frame represents 24 ms of audio.

That is compelling evidence that memory placement matters. It doesn't establish that all remaining cost comes from cache misses.

### Three specific opportunities in Shine

**A. Shrink the quantization table.** `types.h` contains `int int2idx[10000];`. The table occupies 40 KB. Its values are generated using approximately x^(3/4), with a maximum around 1,000 over the table's domain. A `uint16_t` representation should preserve every table value exactly while reducing its size to 20 KB. That gives you a much better chance of keeping hot quantization data in internal RAM or cache. Source: `l3loop.c`.

**B. Separate hot and cold encoder allocations.** The entire Shine encoder state is allocated in PSRAM. This includes repeatedly accessed transform matrices, sample history and quantization tables. Move selected hot structures into internal RAM after reclaiming sufficient internal memory. I would benchmark these placements separately:

| Structure | Size |
|---|---|
| Subband filter matrix | 8 KiB |
| Subband sample history | 4 KiB |
| MDCT cosine table | 2.5 KiB |
| Compressed quantization table | 19.5 KiB |

Do not move the entire encoder into internal RAM.

**C. Investigate Xtensa arithmetic.** Shine contains specialized multiplication implementations for ARM and MIPS, but not Xtensa. The ESP32 currently uses the generic C implementation involving 64-bit arithmetic (`mult_noarch_gcc.h`, `types.h`). Inspect the generated assembly first. GCC may already emit efficient native instructions for some operations. Only replace the operations where the disassembly and cycle measurements justify it.

### Would a cheaper MP3 setting help?

Potentially, but lowering the bitrate alone is not guaranteed to reduce CPU. The transform workload remains, and Shine's quantization and Huffman search loops depend on the available bit budget.

| Configuration | Assessment |
|---|---|
| 48 kHz stereo, 320 kbps | Current baseline |
| 48 kHz stereo, 256 kbps | First candidate |
| 48 kHz stereo, 192 kbps | Second candidate |
| 44.1 kHz stereo | Small transform-rate reduction, requires resampling |
| 32 kHz stereo | Larger transform-rate reduction, sacrifices bandwidth |
| Mono | Significant potential savings, unsuitable as normal hi-fi output |

The current Rust/C bridge explicitly requires 320 kbps, 48 kHz stereo, 960-byte independent frames and particular MPEG headers. A bitrate change touches more than one configuration constant. See `bridge.c`.

My proposed target: sustained MP3 encoding below 65-70% of one core, including difficult musical material and noise, before reconsidering concurrent recognition.

⚠️ No available benchmark establishes whether the proposed optimizations can achieve that target.

## 5. Sendspin: where are the dropouts?

Priority: P0. Audio integrity.

I found several concrete weaknesses.

### A. The timestamps are not actual capture timestamps

In `sendspin.rs`, the sender derives each audio chunk timestamp from `receipt.metadata.source.oldest_accepted_us`. But `stream_ring.rs` explicitly documents these timestamps as software acceptance observations, not ADC timestamps. They are assigned after I2S reads and sample conversion.

The Sendspin specification expects the timestamp to approximate when the chunk's first sample reached the ADC. It also expects receivers to tolerate some timestamp variation rather than treating every chunk boundary as a cut point.

This is a semantic mismatch. Under uneven DMA servicing, an uninterrupted sample stream could acquire irregular timestamps.

⚠️ It is a credible dropout hypothesis, not proof of the observed audible failure.

Recommended correction: maintain a capture timeline anchored to DMA timing and sample position, including estimated actual sample rate. Derive chunk timestamps from their first sample index. Explicitly reset the timeline when capture generation changes.

### B. Zero skipped frames does not mean zero audio loss

The current counter misses at least one explicit discontinuity path:

```rust
Err(ReadError::GenerationChanged) => {
    self.cursor = ring.cursor_now();
    return Fed::Skipped(0);
}
```

A generation change resets the cursor without increasing the skipped-frame count. Other possible failure points exist after successful socket submission.

The 142 skipped FLAC frames represent approximately 12.1 seconds of audio. The subsequent minute with no counted skips but audible dropouts requires measurements beyond this counter.

### C. The socket sender can block the whole protocol loop

The Sendspin thread performs frame retrieval, renumbering, encryption, socket writes, incoming messages, clock synchronization and settings handling. It permits a write deadline of five seconds and sends up to three frames before returning to receive processing.

This means a slow TCP peer can delay clock synchronization and session control as well as audio delivery.

I would prefer an event-driven loop with a bounded pending-write buffer, explicit audio-delivery deadlines and regular receive processing even during backpressure.

### D. Consider bypassing FLAC entirely

This may be the most interesting Sendspin performance optimization. The protocol supports PCM audio.

If Music Assistant is the exclusive destination, why encode FLAC on the ESP32 only to have Music Assistant decode and re-encode the audio?

48 kHz, 16-bit stereo PCM requires 48,000 x 2 x 2 = 192,000 bytes/s. That is 1.536 Mbps, before network and protocol overhead.

You trade compression for considerably less processing. The current FLAC implementation can approach that data rate on incompressible audio anyway.

PCM mode could also use shorter chunks than the current 85.3 ms FLAC block and avoid FLAC frame renumbering, CRC recalculation and the encoded history ring.

⚠️ Music Assistant compatibility with this particular source configuration, additional network demand and actual end-to-end improvement need testing.

### What Sendspin needs to measure

| Metric | Purpose |
|---|---|
| Sender task CPU runtime | Establish actual CPU cost |
| Capture sample index and timestamp | Identify missing samples |
| Capture generation changes | Identify discontinuities |
| Chunk interarrival time | Detect delivery jitter |
| Frame age at socket submission | Identify backlog |
| Socket write p95/p99/max | Detect network backpressure |
| Encryption duration | Isolate crypto overhead |
| Clock offset and drift | Detect timing instability |
| Server-side late/discarded chunks | Identify downstream loss |
| Playback buffer underruns | Explain audible dropouts |

The recorded 60-second office interop test is a useful protocol test. It used silent input and an aiosendspin server library, not the complete Music Assistant-to-Sonos playback chain. The home run exercises that complete chain, but has not yet explained its failures.

## 6. Internal RAM and the mysterious home board

Priority: P0. Memory.

I would not yet attribute the difference to hardware.

The recorded idle values are approximately 49 KB on the office board and 31 KB at home. That comparison is confounded by different firmware revisions, settings, network conditions and a stale build stamp on the home image.

| Suspect | Why investigate |
|---|---|
| Different firmware image | Different static allocations and platform configuration |
| Sonos worker lifecycle | Can allocate a 12 KiB internal stack |
| Wi-Fi buffer occupancy | Network-dependent allocation pressure |
| lwIP sockets and queues | Connection-dependent heap consumption |
| Provisioning and NVS state | Different initialization paths |
| Heap fragmentation | Total free space can conceal allocation constraints |

⚠️ None of these explanations is confirmed for the home board.

### Compare the boards with an allocation ledger

Collect identical snapshots containing firmware ELF identity, enabled features, task names and stack commitments, socket counts, internal free and largest contiguous block, DMA-capable free memory, PSRAM free and largest block, boot age and Wi-Fi conditions.

Group allocations into categories, rather than generating an enormous heap dump. In particular, distinguish reserved memory, live allocations and transient peaks.

### Remaining internal RAM optimization opportunities

| Change | Potential saving |
|---|---|
| Shrink or replace 16 KiB main stack | 4-8 KiB, provisional |
| Reduce two 4 KiB idle stacks | Up to 5 KiB, provisional |
| Move song history into PSRAM | Approximately 7 KB |
| Capture using 16-bit DMA slots | 9,600 B |
| Reduce static Wi-Fi TX buffers from 16 to 8 | Approximately 12.8 KB, before overhead |

These savings are not additive guarantees. All but the directly calculated buffer sizes require board measurements.

The Wi-Fi buffer experiment is particularly interesting. Espressif documents memory-saving PSRAM profiles with fewer static TX buffers than Linecast currently reserves. There is a throughput tradeoff, so test actual audio delivery rather than optimizing heap numbers alone.

The main stack also deserves attention, but the November recommendation to simply let main return is no longer sufficient. It now owns health supervision, watchdog feeding and USB provisioning polling. Those responsibilities must migrate together (`health.rs`).

### Stack headroom

| Task | Allocated | Recorded minimum free | Recommendation |
|---|---|---|---|
| Sendspin | 8 KiB | 3,592 B | Leave unchanged initially |
| Stream listener | 5 KiB | As low as 1,044 B historically | Do not shrink |
| Sonos worker | 12 KiB | New allocation needs validation | Re-measure |
| Main | 16 KiB | Insufficient current evidence | Investigate |
| Recognizer | 32 KiB PSRAM | Insufficient current evidence | Low priority |

Sendspin's stack looks like a reasonable candidate for an eventual reduction to 6 KiB, but only after measuring pairing, reconnects, encryption failures and other deeper call paths. It writes pairing state to NVS, so blindly moving its stack into PSRAM would violate the firmware's existing flash-access safety rules.

## 7. The streaming buffer architecture

Priority: P1. PSRAM efficiency.

The encoded FLAC ring reserves maximum-size slots for every retained frame, irrespective of actual compressed size. The current implementation uses 16,399 bytes of maximum FLAC payload, plus metadata and slot-length storage.

| FLAC history | Frame slots | Approximate allocation |
|---|---|---|
| Recognition enabled | 24 | 386 KiB |
| Four seconds | 47 | 755 KiB |
| Eight seconds | 94 | 1.48 MiB |
| Recognition disabled | 141 | 2.21 MiB |

Source: `stream_buffer.rs`, `flac_ring.rs`.

The fixed-size design is predictable and easy to reason about. It is also expensive.

### Better options

- **Variable-size byte ring.** Store compressed payloads in a byte arena with a separate frame-descriptor ring. Preserve whole-frame eviction and generation validation.
- **Mode-specific allocation.** The December 1 direction of supporting one output at a time makes it possible to allocate memory according to the selected destination rather than maintaining resources for every possible destination.
- **Quantized raw storage.** Store packed stereo i16 PCM when 24-bit diagnostic capture is not needed. For the existing two-second raw ring, that reduces sample payload storage from 768,000 to 384,000 bytes. Since the capture publisher relies on atomic storage and validated reads, a packed stereo `AtomicU32` is worth investigating. Do not replace the existing concurrency design with an ordinary unsynchronized byte buffer.

### Recognition and Sonos buffers

The smaller fingerprint rings would theoretically recover enough memory to make larger Sonos buffers feasible.

There is an evidence discrepancy, however: the latest committed notes describe approximately 0.54 MB of spare PSRAM in one recognition experiment, whereas your brief reports 63 KB during a lookup. Those may describe different configurations or different heap metrics.

Additionally, the current production admission logic disables startup buffering when recognition is enabled. The one-second result is experimental, not a currently supported combination (`stream_runtime.rs`).

⚠️ Larger simultaneous buffers must be validated against peak allocations, including overlapping old and new stream epochs during mode transitions.

## 8. ESP-IDF platform optimization

Priority: P1. Controlled experiments.

The November P3 finding remains largely open. The current `sdkconfig.defaults` has meaningful explicit tuning, but several other platform options remain untested. I would run these experiments in this order.

| Setting | Proposed experiment | Main tradeoff |
|---|---|---|
| FreeRTOS tick rate | 100 to 1,000 Hz | Increased scheduler overhead |
| IDF optimization | -Os to -O2 | Larger firmware |
| Static Wi-Fi TX buffers | 16 to 8 | Reduced buffering capacity |
| TCP/IP core affinity | Pin to core 0 | Potential interference with capture |
| TCP/IP core locking | Enable | Changed locking behavior |
| Flash mode | DIO to QIO, if supported | Hardware compatibility |
| lwIP IRAM optimization | Enable selectively | Scarce IRAM |
| Console telemetry | Reduced logging | Less live diagnostic information |
| TCP send batching | Multiple MP3 frames per write | Added delivery latency |

Espressif specifically recommends testing performance optimization and quad-I/O flash modes where hardware supports them.

Two cautions. First, the existing MP3 IRAM placement experiment left only 14,460 bytes of IRAM available on that October build. Enabling more IRAM optimization could consume most of the remaining margin. Second, the first Sendspin-enabled office test image was 1,760,240 bytes. Flash capacity is also a scarce resource because you maintain dual OTA slots.

Generate a fresh linker map and generated sdkconfig for every candidate. Reject changes that improve CPU but compromise OTA capacity, internal RAM or reliable capture.

Sendspin already enables TCP_NODELAY. The socket-tuning experiment should distinguish it from the HTTP streaming paths.

## 9. Reduce the workload instead of accelerating it

Priority: P1. Product architecture.

The decision to support one output at a time is probably the biggest architectural simplification available.

The existing encoder runs even without active listeners. This is useful for continuous startup history but unnecessary in several operating modes.

I would make Linecast explicitly mode-driven: shared capture and signal detection, an optional recognition workspace, then one of Sonos mode (FLAC or MP3, startup history, Sonos control), Sendspin mode (PCM or FLAC, one sender, clock sync) or HTTP mode (shared encoder, bounded listeners, on-demand output). Allocate and run only the components required by the selected mode.

| Mode | Optimization |
|---|---|
| Idle | Suspend encoding after a suitable grace period |
| Recognition only | No encoded ring or stream encoder |
| Sendspin PCM | No compressed encoder or FLAC history ring |
| Sendspin FLAC | Small live delivery ring rather than Sonos history |
| Sonos FLAC | Allocate the selected startup history |
| Sonos MP3 | Reserve CPU for encoding |
| HTTP streaming | Allocate resources according to active consumers |

The health supervisor must understand intentionally suspended components so it doesn't interpret an idle encoder as a failed encoder.

This is a better abstraction than accumulating feature flags and hoping their combinations fit.

## 10. Which historical measurements remain trustworthy?

The historical engineering work is unusually thorough. The weakness is not that the old results are bad; it is that their experimental conditions are no longer representative of the integration build.

| Historical finding | Status |
|---|---|
| 240 MHz CPU and 80 MHz PSRAM benefits | Retain |
| IRAM placement substantially improves MP3 | Strong controlled evidence |
| Atomic capture publication correctness | Retain design and regression tests |
| FLAC quantization and decoder correctness | Retain and rerun |
| October MP3 CPU utilization | Re-measure |
| October listener CPU utilization | Re-measure |
| Six-hour two-listener endurance | Re-run on integration |
| October memory budgets | Superseded |
| October stack watermarks | Re-measure |
| Network stall recovery performance | Re-measure |
| Health supervisor watchdog recovery | November hardware acceptance exists |
| OTA/NVS erase effects on capture | Unproven |
| Sendspin protocol interop | Limited acceptance exists |
| Sendspin audible continuity | Not established |

The October endurance soak demonstrated six hours of uninterrupted delivery to two MP3 listeners, but used quiet line input and predates the current integration.

The October stall soak demonstrated socket survival during 71 injected interruptions. However, a four-second interruption cost approximately eight seconds of skipped audio per listener.

The November health supervisor evidence demonstrates watchdog recovery and safe-mode behavior, followed by a successful two-listener FLAC soak.

### A significant observability defect

CPU runtime telemetry deliberately becomes invalid after approximately 71.6 minutes of uptime because its runtime counters are 32-bit microsecond values (`encoder_telemetry.rs`).

This makes the existing telemetry insufficient for evaluating long-running CPU regressions.

Use validated wrap-aware interval accounting or wider runtime counters if supported by the pinned SDK. Track task creation and reset identities.

A six-hour performance soak should provide six hours of performance data.

## 11. Proposed performance acceptance gates

These are engineering targets I would establish, not currently achieved or independently measured results.

| Metric | Proposed target |
|---|---|
| FLAC encoder CPU | Below 20% of one core |
| MP3 encoder CPU | Below 70% of one core |
| Sendspin CPU | Below 10% of one core |
| Fingerprint computation | Below 5 s CPU time |
| Capture servicing delay | Below 15 ms at p99 |
| Internal RAM under worst supported workload | At least 30 KiB free |
| Largest internal free block | At least 16 KiB |
| Remaining PSRAM during recognition | At least 256 KiB |
| Capture discontinuities under normal use | Zero |
| Encoder resets under normal use | Zero |
| Receiver audio gaps under normal use | Zero |
| Continuous stress soak | 24 hours |

The most important measurement is not average CPU usage. It is meeting audio deadlines under worst-case simultaneous load.

The benchmark matrix should include quiet input, ordinary music, dense music, full-scale noise, an active lookup, reconnects, HTTP polling, pairing and settings changes, as well as permitted receiver-side network stalls.

Every result needs a firmware SHA, ELF hash, generated sdkconfig, board identity, configuration and workload identity.

## 12. Prioritized engineering roadmap

**Phase 1: establish a trustworthy baseline**

- [ ] Per-task CPU and stack census
- [ ] Repair long-uptime runtime telemetry
- [ ] Measure Sendspin timing and receiver-side gaps
- [ ] Explain home/office heap difference
- [ ] Reproduce baseline on the integration commit

**Phase 2: recover memory**

- [ ] Shrink SongRec FFT history rings
- [ ] Reserve reusable recognition workspace
- [ ] Move song history to PSRAM
- [ ] Test 16-bit raw storage and DMA

**Phase 3: accelerate computation**

- [ ] Reduce Shine quantization-table width
- [ ] Separate hot encoder allocations
- [ ] Benchmark Xtensa arithmetic
- [ ] Benchmark 192/256/320 kbps MP3
- [ ] Benchmark optimized FFT implementation

**Phase 4: simplify architecture**

- [ ] Implement capture-derived Sendspin timestamps
- [ ] Benchmark PCM-only Sendspin
- [ ] Introduce exclusive output modes
- [ ] Introduce budgeted recognition
- [ ] A/B test ESP-IDF settings

**Phase 5: prove performance**

- [ ] Run 24-hour workload soaks
- [ ] Exercise capture during flash operations
- [ ] Validate memory and deadline acceptance gates

## 13. Should you just move to an ESP32-S3?

Not yet.

An S3 configuration with more PSRAM and flash would be an attractive next hardware platform, particularly for simultaneous workloads. But I would use the existing ESP32 to establish the efficient architecture first.

A faster chip would not automatically correct Sendspin timestamps, incomplete discontinuity accounting, blocking network delivery or unnecessary work. Those improvements will benefit both platforms.

## Final verdict

The four changes I would bet on are:

- Shrink and reuse SongRec's fingerprint workspace. This is the clearest substantial memory-saving opportunity.
- Make Sendspin optionally PCM-native. Stop performing compression when the destination doesn't need it.
- Optimize Shine's data layout and Xtensa arithmetic. Attack the actual encoder bottleneck rather than endlessly rearranging tasks.
- Make Linecast workload-aware. Exclusive output modes, bounded recognition work and explicit resource admission.

The interesting challenge here is not getting Rust to run faster on an ESP32. It is turning Linecast into a small, deterministic audio operating system: one that understands its resource budget and protects real-time delivery from everything else.

## Evidence and limitations

I inspected the pinned GitHub commit, relevant firmware and codec implementations, historical audit documents, hardware acceptance reports and external platform documentation. This was a targeted performance review, not an exhaustive line-by-line inspection of all 526 commits or every evidence artifact.

No code was modified, no throwaway branches were merged, and neither physical board nor any network or Sonos settings were touched.

The following material questions remain unresolved:

| | Claim | Missing evidence |
|---|---|---|
| ⚠️ | Smaller SongRec rings preserve fingerprints | Golden-output regression tests |
| ⚠️ | Shine optimizations achieve CPU targets | Hardware A/B benchmarks |
| ⚠️ | Shared-memory contention causes MP3 failures | Isolated scheduling and memory experiments |
| ⚠️ | Sendspin timestamp errors cause audible gaps | Correlated sender/receiver traces |
| ⚠️ | Home board's lower heap | Matched allocation census |
| ⚠️ | Larger buffers fit with recognition | Peak allocation testing and conflicting measurements |
| ⚠️ | Platform tuning and PCM mode improve performance | Hardware acceptance |

Verification: source-backed findings checked against Linecast 7a3c213, historical audit evidence, ESP-IDF documentation and the Sendspin specification. Seven material performance hypotheses remain open.

## Maintainer's check (2026-12-02)

Checked against the source at `f865b2e`:

- **Confirmed.** The raw FFT ring is read 1 and 46 rows back. The spread ring is read 91 rows back at most (`core/src/fingerprinting/algorithm.rs`).
- **Confirmed.** A capture restart makes the Sendspin sender report zero skipped frames (`firmware/src/sendspin.rs`, `ReadError::GenerationChanged`).
- **Confirmed.** Sendspin chunk timestamps come from `oldest_accepted_us`.
- **Confirmed.** `int2idx` is `int[10000]` (`mp3/vendor/shine/types.h`). The claim that every value fits 16 bits is not checked.
- **Confirmed.** Encoder runtime telemetry is valid only while uptime fits 32 bits of microseconds (`firmware/src/encoder_telemetry.rs`).
- **Probably not a discrepancy.** The 0.54 MB figure matches a fresh boot and the 63 KB figure matches the board after an hour, when the largest free PSRAM block had shrunk. This is from notes, not a new measurement.
