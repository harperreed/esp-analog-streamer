// ABOUTME: Device side of appliance health: the boot record in RTC memory, the one restart path, the main
// ABOUTME: task's watchdog subscription and the boot deadline. The decisions live in core::appliance_health.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::Duration;

use esp_idf_svc::sys::{self, esp};
use esp_shazam_core::appliance_health::{
    classify_boot, BootRecord, Inputs, Mode, Reason, ResetReason, Supervisor, Verdict,
    BOOT_DEADLINE_MS, RECORD_BYTES,
};

use crate::net::{LinkSupervisor, WifiStation};

/// The encoded boot record. `.rtc_noinit` is RTC memory that the bootloader and ESP-IDF's startup
/// neither load nor clear, so it survives a software, panic or watchdog reset and is lost with
/// power. Its content before the first `begin` is whatever the memory held: `classify_boot` trusts
/// only a valid checksum. Four atomics give word-sized stores without a lock.
#[link_section = ".rtc_noinit"]
static RECORD: [AtomicU32; RECORD_BYTES / 4] = [const { AtomicU32::new(0) }; RECORD_BYTES / 4];
/// Set by the first `restart` call. From then on nobody feeds the watchdog or rewrites the record.
static RESTARTING: AtomicBool = AtomicBool::new(false);
static BOOT_DEADLINE: AtomicPtr<sys::esp_timer> = AtomicPtr::new(std::ptr::null_mut());

/// How often the main task looks at the appliance. The watchdog allows ten of these.
const POLL: Duration = Duration::from_secs(1);

fn load() -> [u8; RECORD_BYTES] {
    let mut bytes = [0; RECORD_BYTES];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(&RECORD) {
        chunk.copy_from_slice(&word.load(Ordering::Relaxed).to_le_bytes());
    }
    bytes
}

fn store(record: &BootRecord) {
    let bytes = record.encode();
    for (chunk, word) in bytes.chunks_exact(4).zip(&RECORD) {
        let value = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        word.store(value, Ordering::Relaxed);
    }
}

/// The record as `begin` or a later update left it.
fn current() -> BootRecord {
    BootRecord::decode(&load()).unwrap_or_else(|| BootRecord::fresh(ResetReason::Other))
}

fn reset_reason() -> ResetReason {
    // SAFETY: a read of state ESP-IDF's startup recorded; no arguments.
    match unsafe { sys::esp_reset_reason() } {
        sys::esp_reset_reason_t_ESP_RST_POWERON => ResetReason::PowerOn,
        sys::esp_reset_reason_t_ESP_RST_EXT => ResetReason::External,
        sys::esp_reset_reason_t_ESP_RST_SW => ResetReason::Software,
        sys::esp_reset_reason_t_ESP_RST_PANIC => ResetReason::Panic,
        sys::esp_reset_reason_t_ESP_RST_INT_WDT => ResetReason::IntWdt,
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT => ResetReason::TaskWdt,
        sys::esp_reset_reason_t_ESP_RST_WDT => ResetReason::OtherWdt,
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => ResetReason::Brownout,
        sys::esp_reset_reason_t_ESP_RST_CPU_LOCKUP => ResetReason::CpuLockup,
        _ => ResetReason::Other,
    }
}

/// Call once, first thing at boot. Classifies this boot from the kept record, stores the new
/// record, and arms the boot deadline.
pub fn begin() -> Mode {
    let (record, mode) = classify_boot(&load(), reset_reason());
    store(&record);
    log::info!(
        "health: boot mode={} boot_count={} consecutive_failures={} last_reset={} last_failure={}",
        mode.as_str(),
        record.boot_count,
        record.consecutive_failures,
        record.last_reset.as_str(),
        record.last_failure.map_or("none", Reason::as_str)
    );
    arm_boot_deadline();
    mode
}

/// The only way this firmware restarts the board. It records why, stops the main task from
/// feeding the watchdog, and restarts. `esp_restart` can wait on Wi-Fi and locks; if it hangs,
/// the watchdog resets the board within its timeout and the recorded reason still explains it.
/// It never logs: callers reach it from tasks where a UART lock could block recovery.
pub fn restart(reason: Reason) -> ! {
    // Only the first caller writes: a second reason must not be counted on top of the first.
    if !RESTARTING.swap(true, Ordering::SeqCst) {
        let mut record = current();
        record.request_restart(reason);
        store(&record);
    }
    // SAFETY: ESP-IDF is initialized; the call takes no arguments and never returns.
    unsafe { sys::esp_restart() }
}

unsafe extern "C" fn boot_deadline_passed(_: *mut c_void) {
    restart(Reason::BootTimeout)
}

/// A boot that hangs before the supervise loop has no watchdog yet: this one-shot is its bound.
/// It runs on the esp_timer task, which a blocked main task cannot hold up.
fn arm_boot_deadline() {
    let args = sys::esp_timer_create_args_t {
        callback: Some(boot_deadline_passed),
        arg: std::ptr::null_mut(),
        dispatch_method: sys::esp_timer_dispatch_t_ESP_TIMER_TASK,
        name: c"boot-deadline".as_ptr(),
        skip_unhandled_events: false,
    };
    let mut timer = std::ptr::null_mut();
    // SAFETY: args and the out-pointer live for the call; IDF copies the arguments.
    let armed = esp!(unsafe { sys::esp_timer_create(&args, &mut timer) }).and_then(|()| {
        // SAFETY: timer was just created and is not running.
        esp!(unsafe { sys::esp_timer_start_once(timer, BOOT_DEADLINE_MS * 1_000) })
    });
    match armed {
        Ok(()) => BOOT_DEADLINE.store(timer, Ordering::Release),
        Err(error) => log::error!("health: boot deadline not armed: {error}"),
    }
}

fn cancel_boot_deadline() {
    let timer = BOOT_DEADLINE.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if timer.is_null() {
        return;
    }
    // SAFETY: the handle came from esp_timer_create and is deleted only here, once.
    // Stop fails only when the timer already fired, and then the restart is under way.
    unsafe {
        sys::esp_timer_stop(timer);
        sys::esp_timer_delete(timer);
    }
}

fn now_ms() -> u64 {
    // SAFETY: reads the monotonic microsecond clock; no arguments.
    (unsafe { sys::esp_timer_get_time() }) as u64 / 1_000
}

/// Never returns. The boot is complete when this is called: the main task joins the task
/// watchdog, which panics and resets the board when it is not fed for its timeout
/// (CONFIG_ESP_TASK_WDT_TIMEOUT_S), and the boot deadline ends. Once a second it keeps the link
/// up, asks the supervisor about capture, the encoder and the network, and feeds the watchdog
/// only on its say-so. Nothing in the loop may block for seconds: every read is an atomic or a
/// non-blocking driver query.
pub fn supervise(station: WifiStation) -> ! {
    let mut link = LinkSupervisor::new(station);
    let mut supervisor = Supervisor::new(Mode::Normal, now_ms());
    // SAFETY: NULL subscribes the calling task; ESP-IDF's startup initialized the watchdog.
    if let Err(error) = esp!(unsafe { sys::esp_task_wdt_add(std::ptr::null_mut()) }) {
        log::error!("health: main task not watched: {error}");
    }
    cancel_boot_deadline();
    loop {
        std::thread::sleep(POLL);
        let inputs = Inputs {
            boot_complete: true,
            capture: crate::audio_in::capture_state(),
            encoder: crate::stream::encoder_state(),
            network_up: link.poll(),
        };
        // Another task is inside `restart`: starve the watchdog so a hung esp_restart still resets.
        if RESTARTING.load(Ordering::SeqCst) {
            continue;
        }
        let kept = current();
        let mut record = kept;
        match supervisor.tick(now_ms(), inputs, &mut record) {
            Verdict::Feed => {
                // `restart` on another task owns the record once it has begun. A store that
                // slips into the instant after this check could drop that restart's reason;
                // the reset then reads as a plain software reset, which is not counted.
                if record != kept && !RESTARTING.load(Ordering::SeqCst) {
                    store(&record);
                    log::info!("health: healthy; consecutive failures cleared");
                }
                // SAFETY: resets the calling task's own subscription.
                unsafe { sys::esp_task_wdt_reset() };
            }
            Verdict::Restart(reason) => {
                log::error!("health: restarting: {}", reason.as_str());
                restart(reason)
            }
        }
    }
}
