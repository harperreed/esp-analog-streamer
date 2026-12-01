// ABOUTME: Throwaway spike: starts sendspin-cpp's source role through the C shim and feeds it silence.
// ABOUTME: Exists to measure the library's flash and RAM cost; it is not wired to the capture path.

use std::ffi::CStr;
use std::time::Duration;

use anyhow::Result;
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::sys::sendspin_spike as api;

use crate::threads::ThreadSpec;

const LOOP_THREAD: ThreadSpec = ThreadSpec {
    name: c"sendspin-loop",
    core: Core::Core0,
    priority: 3,
    stack_bytes: 6 * 1024,
};

/// 20 ms of 48 kHz stereo 16-bit silence: one default source chunk.
const SILENCE: [u8; 3840] = [0; 3840];

/// `flac` selects the library's own FLAC encoder; otherwise it sends PCM.
pub fn spawn(name: &'static CStr, flac: bool) -> Result<()> {
    LOOP_THREAD.spawn(move || {
        // SAFETY: `name` is a NUL-terminated static string; the shim copies it.
        if !unsafe { api::sendspin_spike_start(name.as_ptr(), i32::from(flac)) } {
            log::error!("sendspin-spike: the client refused to start");
            return;
        }
        // SAFETY: the shim's client exists from here on and this is its only loop thread.
        unsafe { api::sendspin_spike_set_signal(true) };
        loop {
            // SAFETY: as above; the buffer outlives the call and holds whole frames.
            unsafe {
                api::sendspin_spike_loop();
                if api::sendspin_spike_is_streaming() {
                    api::sendspin_spike_write_pcm(SILENCE.as_ptr(), SILENCE.len(), 0);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}
