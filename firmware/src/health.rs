// ABOUTME: Device side of appliance health: the boot record in RTC memory, the one restart path, the main
// ABOUTME: task's watchdog subscription, the boot deadline and the setup phase's exemption from it. Decisions live in core::appliance_health.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use esp_idf_svc::sys::{self, esp};
use esp_shazam_core::appliance_health::{
    self, classify_boot, BootRecord, Capture, Encoder, Inputs, Mode, Reason, ResetReason, Status,
    Supervisor, Verdict, BOOT_DEADLINE_MS, RECORD_BYTES,
};

use crate::net::{LinkSupervisor, WifiStation};
use crate::provisioning::Service;

/// The encoded boot record. `.rtc_noinit` is RTC memory that the bootloader and ESP-IDF's startup
/// neither load nor clear, so it survives a software, panic or watchdog reset and is lost with
/// power. Its content before the first `begin` is whatever the memory held: `classify_boot` trusts
/// only a valid checksum. Four atomics give word-sized stores without a lock.
#[link_section = ".rtc_noinit"]
static RECORD: [AtomicU32; RECORD_BYTES / 4] = [const { AtomicU32::new(0) }; RECORD_BYTES / 4];
/// Set by the first `restart` call. From then on nobody feeds the watchdog or rewrites the record.
static RESTARTING: AtomicBool = AtomicBool::new(false);
static BOOT_DEADLINE: AtomicPtr<sys::esp_timer> = AtomicPtr::new(std::ptr::null_mut());
/// This boot's mode: 0 normal, 1 safe, 2 setup.
static MODE: AtomicU8 = AtomicU8::new(0);
/// Whether Wi-Fi credentials are stored, as the provisioning controller last said. Improv
/// Serial's "current state" comes from the same controller, so the two reports agree.
static PROVISIONED: AtomicBool = AtomicBool::new(false);
/// The supervisor's last observation for `/api/health`: capture code, encoder code << 8,
/// network up << 16.
static OBSERVED: AtomicU32 = AtomicU32::new(0);
static HEALTHY_FOR_S: AtomicU32 = AtomicU32::new(0);
/// The operator asked safe mode to end; the main task restarts.
static RESUME: AtomicBool = AtomicBool::new(false);

/// Diagnostic requests from the `health-probe` routes: 1 hangs the main task, 2 restarts as a
/// counted failure, 3 reports the encoder as stopped. Absent from normal firmware.
#[cfg(feature = "health-probe")]
pub static PROBE: AtomicU8 = AtomicU8::new(0);

/// How often the main task looks at the appliance. The watchdog allows ten of these.
const POLL: Duration = Duration::from_secs(1);
/// How often the main task reads the console for Improv Serial. Nothing drains the UART's
/// 128-byte receive FIFO between reads, and a setup client gives up on a board that takes a
/// second to answer.
pub const SERIAL_POLL: Duration = Duration::from_millis(10);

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
    set_mode(mode);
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

pub fn mode() -> Mode {
    match MODE.load(Ordering::Relaxed) {
        0 => Mode::Normal,
        1 => Mode::Safe,
        _ => Mode::Setup,
    }
}

fn set_mode(mode: Mode) {
    let code = match mode {
        Mode::Normal => 0,
        Mode::Safe => 1,
        Mode::Setup => 2,
    };
    MODE.store(code, Ordering::Relaxed);
}

/// For the provisioning service, after each change to what the controller holds.
pub fn set_provisioned(provisioned: bool) {
    PROVISIONED.store(provisioned, Ordering::Relaxed);
}

/// Starts the serial setup phase on the calling (main) task. The phase may wait for a person,
/// so the boot deadline ends here and the task watchdog takes over: the phase's loop never
/// blocks, and `setup_tick` once a second proves it is alive. `mode` is `Setup` while no
/// credentials are stored. Nothing is recorded: waiting for setup is not a failed boot.
/// Returns the supervisor for `setup_tick`; its setup mode feeds for as long as the wait lasts.
pub fn begin_setup(mode: Mode) -> Supervisor {
    set_mode(mode);
    watch_main_task();
    cancel_boot_deadline();
    Supervisor::new(Mode::Setup, now_ms())
}

/// Call about once a second from the setup phase's loop: feeds the watchdog on the
/// supervisor's say-so.
pub fn setup_tick(supervisor: &mut Supervisor) {
    let waiting = Inputs {
        boot_complete: false,
        capture: Capture::Ok,
        encoder: Encoder::Healthy,
        network_up: false,
    };
    if supervisor.tick(now_ms(), waiting, &mut current()) == Verdict::Feed {
        feed_watchdog();
    }
}

/// Ends the serial setup phase: the rest of the boot runs under a fresh boot deadline, as a
/// boot without the phase does, and the main task leaves the watchdog until `supervise`.
pub fn end_setup(mode: Mode) {
    set_mode(mode);
    // SAFETY: NULL names the calling task, which `begin_setup` subscribed.
    if let Err(error) = esp!(unsafe { sys::esp_task_wdt_delete(std::ptr::null_mut()) }) {
        log::error!("health: main task still watched: {error}");
    }
    arm_boot_deadline();
}

/// Feeds the calling task's watchdog, unless a restart has begun: then the watchdog is what
/// resets the board if `esp_restart` hangs.
fn feed_watchdog() {
    if !RESTARTING.load(Ordering::SeqCst) {
        // SAFETY: resets the calling task's own subscription.
        unsafe { sys::esp_task_wdt_reset() };
    }
}

fn watch_main_task() {
    // SAFETY: NULL subscribes the calling task; ESP-IDF's startup initialized the watchdog.
    if let Err(error) = esp!(unsafe { sys::esp_task_wdt_add(std::ptr::null_mut()) }) {
        log::error!("health: main task not watched: {error}");
    }
}

/// Asks the main task to leave safe mode. For an httpd handler: it returns at once, and the
/// restart follows a poll later so the handler's answer gets out first.
pub fn request_resume() {
    RESUME.store(true, Ordering::Relaxed);
}

/// The `GET /api/health` body. Reads atomics and the record only: safe on httpd's task.
pub fn status_json() -> String {
    let observed = OBSERVED.load(Ordering::Relaxed);
    let mode = mode();
    appliance_health::status_json(&Status {
        mode,
        record: current(),
        healthy_for_s: u64::from(HEALTHY_FOR_S.load(Ordering::Relaxed)),
        media: (mode == Mode::Normal).then(|| {
            (
                Capture::from_code(observed as u8),
                Encoder::from_code((observed >> 8) as u8),
            )
        }),
        network_up: observed >> 16 != 0,
        provisioned: PROVISIONED.load(Ordering::Relaxed),
    })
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

pub fn now_ms() -> u64 {
    // SAFETY: reads the monotonic microsecond clock; no arguments.
    (unsafe { sys::esp_timer_get_time() }) as u64 / 1_000
}

/// Never returns. The boot is complete when this is called: the main task joins the task
/// watchdog, which panics and resets the board when it is not fed for its timeout
/// (CONFIG_ESP_TASK_WDT_TIMEOUT_S), and the boot deadline ends. Once a second it keeps the link
/// up, asks the supervisor about capture, the encoder and the network, and feeds the watchdog
/// only on its say-so. In safe mode capture and the encoder do not run and are not judged.
/// Between those looks it serves Improv Serial every `SERIAL_POLL`, so USB repair answers while
/// the stored network is out of reach. Nothing in the loop may block for seconds: every read is
/// an atomic or a non-blocking driver or console query.
///
/// The station has one owner, this task: `LinkSupervisor` reconnects it, and the Improv service
/// borrows it between polls to scan.
pub fn supervise(station: WifiStation, mode: Mode, mut service: Service) -> ! {
    let mut link = LinkSupervisor::new(station);
    let mut supervisor = Supervisor::new(mode, now_ms());
    let mut resume_seen = false;
    watch_main_task();
    cancel_boot_deadline();
    let mut looked = Instant::now();
    loop {
        std::thread::sleep(SERIAL_POLL);
        service.poll(link.station_mut(), now_ms());
        if looked.elapsed() < POLL {
            continue;
        }
        looked = Instant::now();
        let (capture, encoder) = match mode {
            Mode::Normal => (
                crate::audio_in::capture_state(),
                crate::stream::encoder_state(),
            ),
            Mode::Safe | Mode::Setup => (Capture::Ok, Encoder::Healthy),
        };
        #[cfg(feature = "health-probe")]
        let encoder = match PROBE.load(Ordering::Relaxed) {
            1 => {
                log::error!(
                    "health-probe: hanging the main task; the watchdog must reset the board"
                );
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                }
            }
            2 => {
                log::error!("health-probe: forced capture_stalled restart");
                restart(Reason::CaptureStalled)
            }
            3 => Encoder::Stopped,
            _ => encoder,
        };
        let inputs = Inputs {
            boot_complete: true,
            capture,
            encoder,
            network_up: link.poll(),
        };
        service.link(link.station_mut().address());
        OBSERVED.store(
            u32::from(capture.code())
                | u32::from(encoder.code()) << 8
                | u32::from(inputs.network_up) << 16,
            Ordering::Relaxed,
        );
        // Another task is inside `restart`: starve the watchdog so a hung esp_restart still resets.
        if RESTARTING.load(Ordering::SeqCst) {
            continue;
        }
        if RESUME.load(Ordering::Relaxed) {
            // One poll after the request, so the handler's answer has left the board.
            if resume_seen {
                log::warn!("health: leaving safe mode on request");
                restart(Reason::SafeModeRetry)
            }
            resume_seen = true;
        }
        let kept = current();
        let mut record = kept;
        let now = now_ms();
        let verdict = supervisor.tick(now, inputs, &mut record);
        HEALTHY_FOR_S.store(
            (supervisor.healthy_for_ms(now) / 1_000) as u32,
            Ordering::Relaxed,
        );
        match verdict {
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
