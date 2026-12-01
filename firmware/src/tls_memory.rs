// ABOUTME: Sends mbedTLS's allocations on the recognizer's thread to PSRAM and every other task's to internal RAM.
// ABOUTME: The Shazam lookup is the only TLS session; the Wi-Fi supplicant's big numbers and ciphers use mbedTLS on other tasks.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};

use esp_idf_svc::sys;

// Buffers that core reserves "PSRAM-sized" land in PSRAM only above malloc's internal limit.
const _: () =
    assert!(esp_shazam_core::PSRAM_SIZED_BYTES > sys::CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL as usize);

/// The task whose mbedTLS allocations go to PSRAM. Null until the recognizer starts, and for
/// good when recognition is off: then every allocation is internal, as with
/// `CONFIG_MBEDTLS_INTERNAL_MEM_ALLOC`.
static PSRAM_TASK: AtomicPtr<sys::tskTaskControlBlock> = AtomicPtr::new(std::ptr::null_mut());

/// Call once, before Wi-Fi starts. `CONFIG_MBEDTLS_CUSTOM_MEM_ALLOC` leaves mbedTLS on plain
/// calloc until this runs (`mbedtls/port/include/mbedtls/esp_config.h:133`,
/// `mbedtls/library/platform.c:43`).
pub fn install() {
    // SAFETY: both functions are `extern "C"` with mbedTLS's signatures and live for the
    // program. The call stores two pointers and cannot fail (`platform.c:56-62`). Blocks that
    // calloc handed out earlier are heap blocks too, so `heap_caps_free` frees them.
    unsafe { sys::mbedtls_platform_set_calloc_free(Some(calloc), Some(sys::heap_caps_free)) };
}

/// Sends the calling thread's mbedTLS allocations to PSRAM from now on. One thread only.
///
/// That thread's TLS state is then unreachable while the flash cache is off, like a PSRAM
/// stack (`ThreadSpec::spawn_with_psram_stack`), and the same rules keep it safe: the thread
/// starts no flash operation, and nothing but that thread touches the blocks. The ESP32's
/// AES, SHA and big-number hardware has no interrupt and no DMA here: ESP-IDF copies operands
/// into registers on the calling task (`mbedtls/port/aes/block/esp_aes.c`,
/// `sha/parallel_engine/sha.c`, `bignum/esp_bignum.c`). mbedTLS holds no lock or atomic in its
/// blocks (`CONFIG_MBEDTLS_THREADING_C` is off).
///
/// Security: PSRAM is on an external SPI bus a probe can read. Session keys and decrypted
/// records of this thread's TLS sessions are there, which Doctor Biz accepted for the Shazam
/// lookup on 2026-11-30. Do not call this from a thread whose TLS carries a secret.
pub fn use_psram_on_this_thread() {
    // SAFETY: returns the calling task's handle; no arguments.
    PSRAM_TASK.store(
        unsafe { sys::xTaskGetCurrentTaskHandle() },
        Ordering::Relaxed,
    );
}

/// mbedTLS's calloc. No fallback either way: the recognizer's TLS must not eat internal RAM
/// when PSRAM is short, and other tasks' mbedTLS state must not leave the chip when internal
/// RAM is. This covers what mbedTLS allocates (big numbers, curve points, cipher contexts).
/// The supplicant's own buffers use plain malloc (`wpa_supplicant/port/include/os.h:215-225`),
/// which falls back to PSRAM when internal RAM is short, as it does on main.
unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    // Both reads are a few instructions; mbedTLS never allocates from an interrupt.
    let psram = sys::xTaskGetCurrentTaskHandle() == PSRAM_TASK.load(Ordering::Relaxed);
    let pool = if psram {
        sys::MALLOC_CAP_SPIRAM
    } else {
        sys::MALLOC_CAP_INTERNAL
    };
    sys::heap_caps_calloc(count, size, pool | sys::MALLOC_CAP_8BIT)
}
