// ABOUTME: Stack headroom of the main task and the recognizer thread for `/api/metrics`.
// ABOUTME: The main task is sampled by handle on request; the recognizer samples its own PSRAM stack.

use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use esp_idf_svc::sys;

static MAIN: AtomicPtr<sys::tskTaskControlBlock> = AtomicPtr::new(std::ptr::null_mut());
/// `u32::MAX` until the recognizer first reports.
static RECOGNIZER_FREE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Call once, on the main task. The main task never returns (`run` ends in a restart), so the
/// handle stays valid for the life of the boot.
pub fn watch_main() {
    // SAFETY: returns the calling task's handle; no arguments.
    MAIN.store(
        unsafe { sys::xTaskGetCurrentTaskHandle() },
        Ordering::Relaxed,
    );
}

/// The main task's lowest free stack since boot, in bytes. The scan reads at most the 16 KiB
/// of internal RAM below the mark and takes no lock, so any task may ask.
pub fn main_free_bytes() -> Option<u32> {
    let main = MAIN.load(Ordering::Relaxed);
    // SAFETY: the handle is the live main task's (see `watch_main`).
    (!main.is_null()).then(|| unsafe { sys::uxTaskGetStackHighWaterMark(main) })
}

/// Records the calling task's lowest free stack as the recognizer's. The recognizer calls this
/// itself, on core 1: its stack is in PSRAM, and a scan from the web server's task would pull
/// kilobytes of it through that core's cache on every request.
pub fn record_recognizer() {
    // SAFETY: NULL measures the calling task.
    let free = unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
    RECOGNIZER_FREE.store(free, Ordering::Relaxed);
}

/// The recognizer's lowest free stack as of its last report; `None` with recognition off.
pub fn recognizer_free_bytes() -> Option<u32> {
    match RECOGNIZER_FREE.load(Ordering::Relaxed) {
        u32::MAX => None,
        free => Some(free),
    }
}
