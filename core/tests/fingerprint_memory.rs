// ABOUTME: Bounds the memory one fingerprint holds at once, because the board takes it from 4 MB of PSRAM.
// ABOUTME: Counts every allocation on the measuring thread; the two FFT history rings are nearly all of it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use esp_shazam_core::fingerprinting::algorithm::SignatureGenerator;
use esp_shazam_core::signal::chord_and_chirp;

struct Counting;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
}
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn counted() -> bool {
    MEASURING.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: every call forwards to `System`; the counters never touch the returned memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if counted() {
            let live = LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
            PEAK.fetch_max(live + layout.size() as isize, Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if counted() {
            LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        }
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// The only test in this file: the counters are process-wide.
#[test]
fn a_fingerprint_holds_under_900_kb_at_once() {
    let window = chord_and_chirp(12);
    MEASURING.with(|on| on.set(true));
    let signature = SignatureGenerator::make_signature_from_buffer(&window);
    MEASURING.with(|on| on.set(false));
    let peak = PEAK.load(Ordering::Relaxed);
    assert!(signature.frequency_band_to_sound_peaks.len() > 1);
    // The rings are 64 and 128 rows of 4,100 bytes: 787,200 bytes. With 256 rows each they took
    // 2,099,200 bytes, which left about 63 KB of PSRAM spare during a lookup (board, 2026-12-01).
    assert!(peak <= 900_000, "peak {peak} bytes");
}
