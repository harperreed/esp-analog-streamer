// ABOUTME: Bounds the small allocations one Shazam lookup makes, because the board serves those from internal RAM.
// ABOUTME: Counts allocations of at most 4095 bytes on the measuring thread; larger ones go to PSRAM on the board.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::Mutex;

use esp_shazam_core::fingerprinting::algorithm::SignatureGenerator;
use esp_shazam_core::shazam::{build_request, parse_response, RequestContext};
use esp_shazam_core::PSRAM_SIZED_BYTES;

/// The board's `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`: malloc serves up to this size from internal RAM.
const INTERNAL_CLASS_MAX_BYTES: usize = 4095;

struct Counting;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
}
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

fn counted(size: usize) -> bool {
    size <= INTERNAL_CLASS_MAX_BYTES && MEASURING.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: every call forwards to `System`; the counters never touch the returned memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if counted(layout.size()) {
            let live = LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
            PEAK.fetch_max(live + layout.size() as isize, Ordering::Relaxed);
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if counted(layout.size()) {
            LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        }
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// One measurement at a time: the counters are process-wide.
static ONE_MEASUREMENT: Mutex<()> = Mutex::new(());

#[derive(Debug)]
struct Profile {
    /// The most internal-class bytes live at once, above what was live at the start.
    peak_bytes: isize,
    allocations: usize,
}

fn measure<T>(work: impl FnOnce() -> T) -> (T, Profile) {
    let _guard = ONE_MEASUREMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    LIVE.store(0, Ordering::Relaxed);
    PEAK.store(0, Ordering::Relaxed);
    ALLOCATIONS.store(0, Ordering::Relaxed);
    MEASURING.with(|on| on.set(true));
    let result = work();
    MEASURING.with(|on| on.set(false));
    let profile = Profile {
        peak_bytes: PEAK.load(Ordering::Relaxed),
        allocations: ALLOCATIONS.load(Ordering::Relaxed),
    };
    (result, profile)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../test/fixtures/shazam/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e} (scripts/e2e-host creates it)"))
}

/// Twelve seconds of dense tones with a seeded noise floor: more peaks than quiet music gives.
fn busy_window() -> Vec<i16> {
    let mut state = 0x2545_f491u32;
    (0..12 * 16_000)
        .map(|n| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = (state >> 16) as i16 / 8;
            let t = n as f32 / 16_000.0;
            let tones: f32 = [220.0f32, 440.0, 1_250.0, 2_900.0, 4_700.0]
                .iter()
                .enumerate()
                .map(|(i, hz)| {
                    let wobble = 1.0 + 0.2 * (t * (0.7 + i as f32)).sin();
                    (std::f32::consts::TAU * hz * wobble * t).sin()
                })
                .sum();
            (tones * 3_000.0) as i16 + noise
        })
        .collect()
}

#[test]
fn parsing_a_real_match_keeps_only_the_song_in_small_allocations() {
    let body = fixture("match.json");
    let (parsed, profile) = measure(|| parse_response(&body));
    let song = parsed.expect("parses").expect("is a match");
    let kept: usize = [
        Some(&song.key),
        Some(&song.title),
        Some(&song.artist),
        song.album.as_ref(),
        song.cover_url.as_ref(),
        song.shazam_url.as_ref(),
    ]
    .into_iter()
    .flatten()
    .map(String::len)
    .sum();
    // A tree of the whole document took 307 allocations and 33.6 KB on a 64-bit host. Now the
    // song's own text stays, and a few section labels come and go.
    assert!(
        profile.allocations <= 16 && profile.peak_bytes <= kept as isize + 256,
        "{profile:?}, song text {kept} bytes"
    );
}

#[test]
fn a_request_body_is_one_psram_sized_allocation() {
    let uri = format!("data:audio/vnd.shazam.sig;base64,{}", "QUJD".repeat(1_200));
    let ctx = RequestContext {
        unix_ms: 1_700_000_000_123,
        uuid_a: "0f8fad5b-d9cb-469f-a165-70867728950e",
        uuid_b: "7c9e6679-7425-40de-944b-e07fc1f90ae7",
        user_agent: "Dalvik/2.1.0 (test)",
    };
    let (request, profile) = measure(|| build_request(&uri, 12_000, &ctx));
    assert!(request.body.capacity() >= PSRAM_SIZED_BYTES);
    assert!(request.body.len() > uri.len());
    // The URL and three header values; no copy of the 4.8 KB signature (29 allocations and
    // 12.3 KB when the body was built as a JSON tree).
    assert!(
        profile.allocations <= 8 && profile.peak_bytes <= 1_024,
        "{profile:?}"
    );
}

#[test]
fn a_fingerprint_keeps_its_peaks_and_uri_out_of_small_allocations() {
    let window = busy_window();
    let ((peaks, uri_bytes, uri_capacity), profile) = measure(|| {
        let signature = SignatureGenerator::make_signature_from_buffer(&window);
        let peaks: usize = signature
            .frequency_band_to_sound_peaks
            .values()
            .map(Vec::len)
            .sum();
        let uri = signature.encode_to_uri().expect("encodes");
        (peaks, uri.len(), uri.capacity())
    });
    println!("fingerprint: {peaks} peaks, URI {uri_bytes} bytes, {profile:?}");
    assert!(peaks > 500, "the window must be busy: {peaks} peaks");
    assert!(uri_capacity >= PSRAM_SIZED_BYTES);
    // Only the band map remains. Peak lists and encodings that grew from empty made it 78
    // allocations and 24.1 KB. This host count misses chfft's index and work tables: they are
    // 4,096 bytes each on the 32-bit board and larger here. The board measured them
    // (sdkconfig.defaults, CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL).
    assert!(
        profile.allocations <= 6 && profile.peak_bytes <= 1_024,
        "{profile:?}"
    );
}
