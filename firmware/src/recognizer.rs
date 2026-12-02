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
        // SPIKE: core 0, at the main task's priority, so the MP3 encoder keeps core 1.
        core: Core::Core0,
        priority: 1,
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
    let signature = SignatureGenerator::make_signature_from_buffer(window);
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
    let answer = shazam_http::recognize(&request);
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
