// ABOUTME: The recognizer thread: every 250 ms it feeds loudness to the listen policy; when the policy says ask,
// ABOUTME: it fingerprints the last 12 s, asks Shazam, and applies the answer to the song store.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::sys;
use esp_shazam_core::fingerprinting::algorithm::SignatureGenerator;
use esp_shazam_core::policy::{Change, Decision, Outcome, Policy, PolicyConfig};
use esp_shazam_core::shazam::{self, RequestContext};
use esp_shazam_core::store::SongStore;
use esp_shazam_core::time::rfc3339_utc;

use crate::audio_in::{SharedRing, WINDOW_SAMPLES};
use crate::lookup_memory::LOOKUPS;
use crate::threads::ThreadSpec;
use crate::{net, shazam_http, task_stacks, tls_memory};

#[path = "recognition_admission.rs"]
mod recognition_admission;

pub type SharedStore = Arc<Mutex<SongStore>>;

const TICK: Duration = Duration::from_millis(250);

/// Runs on core 1, leaving core 0 to Wi-Fi and audio while a fingerprint takes seconds.
///
/// The stack and this thread's TLS state are in PSRAM, so nothing on this thread may start a
/// flash operation (`ThreadSpec::spawn_with_psram_stack`, `tls_memory`). It reads the ring and
/// the song store, computes, logs to the UART and talks to Shazam over sockets; settings and
/// OTA live on other tasks.
pub fn spawn(ring: SharedRing, store: SharedStore, config: PolicyConfig) -> Result<()> {
    ThreadSpec {
        name: c"recognizer",
        core: Core::Core1,
        priority: 5,
        // Fingerprint, JSON and the TLS handshake all run on this stack.
        stack_bytes: 32 * 1024,
    }
    .spawn_with_psram_stack(move || run(ring, store, config))
}

fn run(ring: SharedRing, store: SharedStore, config: PolicyConfig) {
    let stack_probe = 0u8;
    // SAFETY: classifies an address; the pointer is not dereferenced.
    let in_psram = unsafe { sys::esp_ptr_external_ram(std::ptr::from_ref(&stack_probe).cast()) };
    log::info!("recognizer: stack in PSRAM: {in_psram}");
    tls_memory::use_psram_on_this_thread();
    task_stacks::record_recognizer();
    let boot = Instant::now();
    let now_ms = || boot.elapsed().as_millis() as u64;
    let mut policy = Policy::new(config);
    let mut window = Vec::with_capacity(WINDOW_SAMPLES);
    let mut clock_was_synced = false;
    loop {
        std::thread::sleep(TICK);
        // The audio thread meters the level into the store, so the policy and the page read one number.
        let (level, has_now) = {
            let store = store.lock().expect("store lock");
            (store.level_dbfs(), store.has_now())
        };
        let clock_synced = net::clock_synced();
        if clock_synced && !clock_was_synced {
            // The policy holds every ask until now; a board that never logs this never got SNTP time.
            log::info!("clock: synced ({})", rfc3339_utc(net::unix_secs()));
            clock_was_synced = true;
        }
        match policy.tick(now_ms(), level, clock_synced, has_now) {
            Decision::Idle => {}
            Decision::ClearNow => {
                if store.lock().expect("store lock").clear_now() {
                    log::info!("now playing: cleared after quiet");
                }
            }
            Decision::Ask => {
                let snapshot_ms = snapshot(&ring, &mut window);
                if recognition_admission::admit(&mut policy, config, window.len()) {
                    let outcome = ask_shazam(&window, snapshot_ms);
                    // Once per ask, not per tick: the scan walks the unused stack in PSRAM.
                    task_stacks::record_recognizer();
                    let current_key = store
                        .lock()
                        .expect("store lock")
                        .now_key()
                        .map(str::to_owned);
                    let change = policy.on_outcome(now_ms(), &outcome, current_key.as_deref());
                    match (change, outcome) {
                        (Change::SetNow, Outcome::Match(song)) => {
                            let playing = format!("{} — {}", song.title, song.artist);
                            let identified_at = rfc3339_utc(net::unix_secs());
                            if store
                                .lock()
                                .expect("store lock")
                                .set_now(song, identified_at)
                            {
                                log::info!("now playing: {playing}");
                            }
                        }
                        (Change::ClearNow, _) => {
                            if store.lock().expect("store lock").clear_now() {
                                log::info!("now playing: cleared after misses");
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let now = now_ms();
        let mut guard = store.lock().expect("store lock");
        // Add in milliseconds and round once, so the end time stays put from tick to tick.
        let rate_limited_until = policy
            .rate_limited_until(now)
            .map(|until| rfc3339_utc((net::unix_ms() + (until - now)) / 1_000));
        let state = policy.state(now, guard.has_now());
        guard.set_status(state, rate_limited_until);
    }
}

/// Copies the last 12 s into `window` and returns how many ms that held the ring lock. The audio
/// thread doesn't wait for the lock: it keeps its new samples and pushes them once the lock is free.
fn snapshot(ring: &SharedRing, window: &mut Vec<i16>) -> u128 {
    let ring = ring.lock().expect("audio ring lock");
    let started = Instant::now();
    ring.copy_latest(WINDOW_SAMPLES, window);
    started.elapsed().as_millis()
}

fn ask_shazam(window: &[i16], snapshot_ms: u128) -> Outcome {
    LOOKUPS.begin();
    let answer = fingerprint_and_ask(window, snapshot_ms);
    let internal = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;
    // SAFETY: both calls read heap statistics. The first is the open heap window's low, as the
    // capture log reports it (audio_in.rs); the second walks the internal heaps once per lookup.
    let (window_low, largest) = unsafe {
        (
            sys::heap_caps_get_minimum_free_size(internal),
            sys::heap_caps_get_largest_free_block(internal),
        )
    };
    LOOKUPS.finish(window_low, largest);
    answer
}

fn fingerprint_and_ask(window: &[i16], snapshot_ms: u128) -> Outcome {
    let started = Instant::now();
    static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let trace = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3;
    if trace { spike::arm(); }
    let signature = SignatureGenerator::make_signature_from_buffer(window);
    if trace { spike::report("fingerprint"); }
    let uri = match signature.encode_to_uri() {
        Ok(uri) => uri,
        Err(e) => {
            log::error!("shazam: encoding the signature failed: {e}");
            return Outcome::Failed;
        }
    };
    let fingerprint_ms = started.elapsed().as_millis();
    let uuid_a = shazam::uuid_v4(random_bytes());
    let uuid_b = shazam::uuid_v4(random_bytes());
    let ctx = RequestContext {
        unix_ms: net::unix_ms(),
        uuid_a: &uuid_a,
        uuid_b: &uuid_b,
        user_agent: shazam::user_agent(usize::from(random_bytes()[0])),
    };
    let request = shazam::build_request(
        &uri,
        shazam::sample_ms(signature.number_samples, signature.sample_rate_hz),
        &ctx,
    );
    // The request holds its own copy of the URI; the peak lists and the URI are done.
    drop(signature);
    drop(uri);
    if trace { spike::arm(); }
    let answer = shazam_http::recognize(&request);
    if trace { spike::report("request"); }
    // The key alone identifies a match; the song's other fields are the "now playing:" line's job.
    let label = match &answer {
        Outcome::Match(song) => format!("Match {{ key: {:?} }}", song.key),
        other => format!("{other:?}"),
    };
    log::info!(
        "shazam: {label} (snapshot {snapshot_ms} ms, fingerprint {fingerprint_ms} ms, total {} ms)",
        started.elapsed().as_millis()
    );
    answer
}

fn random_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    // SAFETY: esp_fill_random writes exactly `len` bytes into the buffer.
    unsafe { sys::esp_fill_random(bytes.as_mut_ptr().cast(), bytes.len()) };
    bytes
}

// THROWAWAY (spike/lookup-heap-trace): records internal allocations of 256 bytes and up while armed.
mod spike {
    use esp_idf_svc::sys;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering::Relaxed};
    pub const SLOTS: usize = 600;
    pub static ARMED: AtomicBool = AtomicBool::new(false);
    pub static NEXT: AtomicUsize = AtomicUsize::new(0);
    pub static NET: AtomicI32 = AtomicI32::new(0);
    pub static PEAK: AtomicI32 = AtomicI32::new(0);
    pub static SIZE: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
    pub static NAME: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
    pub static NAME2: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
    pub static NET_AT: [AtomicI32; SLOTS] = [const { AtomicI32::new(0) }; SLOTS];

    #[no_mangle]
    unsafe extern "C" fn esp_heap_trace_alloc_hook(ptr: *mut core::ffi::c_void, size: usize, _caps: u32) {
        if !ARMED.load(Relaxed) || ptr.is_null() || sys::esp_ptr_external_ram(ptr.cast()) {
            return;
        }
        let net = NET.fetch_add(size as i32, Relaxed) + size as i32;
        PEAK.fetch_max(net, Relaxed);
        if size >= 256 {
            let slot = NEXT.fetch_add(1, Relaxed);
            if slot < SLOTS {
                let name = sys::pcTaskGetName(core::ptr::null_mut()).cast::<u8>();
                let mut bytes = [0u8; 8];
                for (i, b) in bytes.iter_mut().enumerate() {
                    *b = *name.add(i);
                    if *b == 0 { break; }
                }
                SIZE[slot].store(size as u32, Relaxed);
                NAME[slot].store(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]), Relaxed);
                NAME2[slot].store(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]), Relaxed);
                NET_AT[slot].store(net, Relaxed);
            }
        }
    }

    #[no_mangle]
    unsafe extern "C" fn esp_heap_trace_free_hook(ptr: *mut core::ffi::c_void) {
        if !ARMED.load(Relaxed) || ptr.is_null() || sys::esp_ptr_external_ram(ptr.cast()) {
            return;
        }
        NET.fetch_sub(sys::heap_caps_get_allocated_size(ptr) as i32, Relaxed);
    }

    pub fn arm() {
        NEXT.store(0, Relaxed);
        NET.store(0, Relaxed);
        PEAK.store(0, Relaxed);
        ARMED.store(true, Relaxed);
    }

    pub fn report(phase: &str) {
        ARMED.store(false, Relaxed);
        let count = NEXT.load(Relaxed);
        println!("SPIKE {phase} peak-net {} end-net {} big-allocs {count}", PEAK.load(Relaxed), NET.load(Relaxed));
        for slot in 0..count.min(SLOTS) {
            let mut name = [0u8; 8];
            name[..4].copy_from_slice(&NAME[slot].load(Relaxed).to_le_bytes());
            name[4..].copy_from_slice(&NAME2[slot].load(Relaxed).to_le_bytes());
            let text: String = name.iter().take_while(|b| **b != 0).map(|b| *b as char).collect();
            println!("SP {phase} {slot} {} {text} net {}", SIZE[slot].load(Relaxed), NET_AT[slot].load(Relaxed));
        }
    }
}
