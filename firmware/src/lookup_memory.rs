// ABOUTME: Records what a Shazam lookup leaves of internal RAM: how many ran, and the last one's low and largest block.
// ABOUTME: The capture log reports each 10 s heap window's low; the recognizer opens and closes the lookup.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

/// The one lookup at a time the recognizer runs. `/api/metrics` reads it.
pub static LOOKUPS: LookupMemory = LookupMemory::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// Lookups finished since boot, whatever their outcome.
    pub lookups: u32,
    /// The lowest free internal RAM in the heap windows that overlap the last lookup. A window
    /// lasts 10 s and can start before the lookup does, so this is at or below the lookup's own low.
    pub internal_low_bytes: u32,
    /// The largest free internal block right after the last lookup.
    pub internal_largest_bytes: u32,
}

pub struct LookupMemory {
    running: AtomicBool,
    low: AtomicU32,
    last: Mutex<Option<Report>>,
}

impl LookupMemory {
    pub const fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            low: AtomicU32::new(u32::MAX),
            last: Mutex::new(None),
        }
    }

    /// The recognizer is about to fingerprint and ask.
    pub fn begin(&self) {
        self.low.store(u32::MAX, Ordering::Relaxed);
        self.running.store(true, Ordering::Relaxed);
    }

    /// A heap window closed with this low. Any task may call; windows outside a lookup are ignored.
    pub fn window_closed(&self, window_low_bytes: usize) {
        if self.running.load(Ordering::Relaxed) {
            self.low
                .fetch_min(saturate(window_low_bytes), Ordering::Relaxed);
        }
    }

    /// The lookup is over. `window_low_bytes` is the low of the window still open.
    pub fn finish(&self, window_low_bytes: usize, largest_bytes: usize) {
        self.running.store(false, Ordering::Relaxed);
        let low = self
            .low
            .load(Ordering::Relaxed)
            .min(saturate(window_low_bytes));
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        *last = Some(Report {
            lookups: last.map_or(0, |report| report.lookups).saturating_add(1),
            internal_low_bytes: low,
            internal_largest_bytes: saturate(largest_bytes),
        });
    }

    /// The last finished lookup. `None` before the first one, and while a report is being written:
    /// the metrics handler never waits for the recognizer.
    pub fn report(&self) -> Option<Report> {
        match self.last.try_lock() {
            Ok(last) => *last,
            Err(_) => None,
        }
    }

    #[cfg(test)]
    pub fn while_writing(&self, read: impl FnOnce()) {
        let _writing = self.last.lock().unwrap();
        read();
    }
}

fn saturate(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}
