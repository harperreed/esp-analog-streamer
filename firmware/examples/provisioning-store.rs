// ABOUTME: On-device check of the Wi-Fi record store: real NVS writes, a refused write, replacement, a reboot,
// ABOUTME: and restarts cut into replacements. Works only in the `wifi_test` namespace with made-up credentials.

// Hardware check, not production firmware. Keep ONE serial session open from flash to the
// result, because opening the UART resets this board and that restarts the check:
//
//   scripts/flash --example provisioning-store --monitor
//
// It reboots itself about 22 times and ends with `provisioning-store: RESULT PASS` or
// `RESULT FAIL case=...`. Flash the production firmware again afterwards.
//
// What it proves: the store's real read and write path; that a refused write keeps the old
// record; and that a restart landing between the flash operations of a replacement leaves the
// old record or the whole new one, never nothing. What it does not prove: a power cut in the
// middle of one flash program operation. `esp_restart` cannot interrupt that; only a switched
// supply can (plan Task 7).
//
// It never opens the `wifi_setup` namespace, never erases the partition, and checks at the end
// that every other namespace still lists the same keys.

use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::{self, esp};
use esp_shazam_core::provisioning::Credentials;
use esp_shazam_firmware::wifi_config::Store;

const NAMESPACE: &str = "wifi_test";
const NAMESPACE_C: &CStr = c"wifi_test";
/// Restarts cut into this many runs of replacements.
const CUT_BOOTS: u32 = 20;
const MAGIC: u32 = 0x5053_5431; // "PST1"

/// Kept across the check's own restarts; lost with power, which starts the check again.
#[link_section = ".rtc_noinit"]
static STATE: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];
const AT_MAGIC: usize = 0;
/// 1: verify the record after a plain reboot. 2: verify after a cut replacement.
const AT_PHASE: usize = 1;
/// The newest generation whose write returned success.
const AT_CONFIRMED: usize = 2;
const AT_CUT_BOOTS: usize = 3;
const AT_INVENTORY: usize = 4;
/// The sum of the words before it, so that power-on noise is not taken for a state.
const AT_SUM: usize = 5;

fn get(at: usize) -> u32 {
    STATE[at].load(Ordering::Relaxed)
}

fn set(at: usize, value: u32) {
    STATE[at].store(value, Ordering::Relaxed);
    let sum = (0..AT_SUM).fold(0u32, |sum, at| sum.wrapping_add(get(at)));
    STATE[AT_SUM].store(sum, Ordering::Relaxed);
}

fn state_is_ours() -> bool {
    let sum = (0..AT_SUM).fold(0u32, |sum, at| sum.wrapping_add(get(at)));
    // SAFETY: a read of state ESP-IDF's startup recorded; no arguments.
    let software = unsafe { sys::esp_reset_reason() } == sys::esp_reset_reason_t_ESP_RST_SW;
    software && get(AT_MAGIC) == MAGIC && get(AT_SUM) == sum
}

/// Made-up credentials that name their generation, at the longest password the store takes.
fn record(generation: u32) -> Credentials {
    let password = format!("{generation:010}-{}", "x".repeat(53));
    Credentials::new("store-check-not-a-network", &password).expect("valid test credentials")
}

fn generation(credentials: &Credentials) -> Option<u32> {
    credentials.password().get(..10)?.parse().ok()
}

/// A checksum of every namespace, key and type outside the test namespace. The entries are
/// sorted first: NVS lists them in flash order, and its page reclaim moves entries that this
/// check never wrote, so the listing order changes while the settings do not.
fn inventory() -> Result<u32> {
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut iterator: sys::nvs_iterator_t = std::ptr::null_mut();
    // SAFETY: the partition name is the NUL-terminated default; a null namespace lists all;
    // the iterator out-pointer is valid, and the iterator is released below.
    let mut found = unsafe {
        sys::nvs_entry_find(
            sys::NVS_DEFAULT_PART_NAME.as_ptr().cast(),
            std::ptr::null(),
            sys::nvs_type_t_NVS_TYPE_ANY,
            &mut iterator,
        )
    };
    while found == sys::ESP_OK {
        let mut info = sys::nvs_entry_info_t::default();
        // SAFETY: the iterator is valid while `found` is ESP_OK; info is writable.
        unsafe {
            esp!(sys::nvs_entry_info(iterator, &mut info))?;
            let namespace = CStr::from_ptr(info.namespace_name.as_ptr());
            if namespace != NAMESPACE_C {
                let mut entry = namespace.to_bytes_with_nul().to_vec();
                entry.extend_from_slice(CStr::from_ptr(info.key.as_ptr()).to_bytes_with_nul());
                entry.extend_from_slice(&info.type_.to_le_bytes());
                entries.push(entry);
            }
            found = sys::nvs_entry_next(&mut iterator);
        }
    }
    // SAFETY: releasing a null or finished iterator is allowed.
    unsafe { sys::nvs_release_iterator(iterator) };
    ensure!(
        found == sys::ESP_ERR_NVS_NOT_FOUND,
        "listing NVS entries failed: {found}"
    );
    entries.sort();
    let hasher_input = entries.concat();
    // SAFETY: the buffer is readable for its length.
    Ok(unsafe { sys::esp_rom_crc32_le(0, hasher_input.as_ptr(), hasher_input.len() as u32) })
}

fn restart() -> ! {
    // SAFETY: public IDF reboot API takes no pointers and never returns.
    unsafe { sys::esp_restart() }
}

unsafe extern "C" fn cut(_: *mut c_void) {
    restart()
}

/// Restarts the board from the timer task after `delay_us`, whatever the main task is doing.
fn arm_cut(delay_us: u64) -> Result<()> {
    let args = sys::esp_timer_create_args_t {
        callback: Some(cut),
        arg: std::ptr::null_mut(),
        dispatch_method: sys::esp_timer_dispatch_t_ESP_TIMER_TASK,
        name: c"store-cut".as_ptr(),
        skip_unhandled_events: false,
    };
    let mut timer = std::ptr::null_mut();
    // SAFETY: args and the out-pointer live for the calls; IDF copies the arguments.
    unsafe {
        esp!(sys::esp_timer_create(&args, &mut timer))?;
        esp!(sys::esp_timer_start_once(timer, delay_us))?;
    }
    Ok(())
}

fn case(name: &str) {
    log::info!("provisioning-store: CASE {name} ok");
}

fn first_boot(partition: EspDefaultNvsPartition) -> Result<()> {
    let before = inventory()?;
    let mut store = Store::open_namespace(partition.clone(), NAMESPACE, true)?;
    store.commit(&record(1)).context("first write")?;
    ensure!(
        store.load()? == Some(record(1)),
        "first write not read back"
    );
    case("write-read");

    store.commit(&record(2)).context("replacement")?;
    ensure!(
        store.load()? == Some(record(2)),
        "replacement not read back"
    );
    // Writing what is stored is not a change and not an error.
    store.commit(&record(2)).context("same record again")?;
    case("replace");

    // Real storage refuses a write through a read-only handle.
    let mut read_only = Store::open_namespace(partition, NAMESPACE, false)?;
    ensure!(
        read_only.commit(&record(3)).is_err(),
        "a read-only handle accepted a write"
    );
    ensure!(
        read_only.load()? == Some(record(2)) && store.load()? == Some(record(2)),
        "the refused write changed the record"
    );
    case("refused-write");

    set(AT_MAGIC, MAGIC);
    set(AT_PHASE, 1);
    set(AT_CONFIRMED, 2);
    set(AT_CUT_BOOTS, 0);
    set(AT_INVENTORY, before);
    log::info!("provisioning-store: restarting to read the record after a reboot");
    std::thread::sleep(Duration::from_millis(200));
    restart()
}

fn later_boot(partition: EspDefaultNvsPartition) -> Result<()> {
    let mut store = Store::open_namespace(partition, NAMESPACE, true)?;
    let confirmed = get(AT_CONFIRMED);
    let stored = store.load()?.context("no valid record after the restart")?;
    let found = generation(&stored).context("the stored record is not one this check wrote")?;
    ensure!(stored == record(found), "the stored record is damaged");
    if get(AT_PHASE) == 1 {
        ensure!(
            found == confirmed,
            "generation {found} after a plain reboot, wrote {confirmed}"
        );
        case("reboot");
        set(AT_PHASE, 2);
    } else {
        // The cut landed before the write, inside it or after it: old or new, nothing else.
        ensure!(
            found == confirmed || found == confirmed + 1,
            "generation {found} after a cut replacement, last confirmed {confirmed}"
        );
        log::info!(
            "provisioning-store: cut {} left generation {found} (confirmed {confirmed})",
            get(AT_CUT_BOOTS)
        );
        set(AT_CONFIRMED, found);
    }
    if get(AT_CUT_BOOTS) >= CUT_BOOTS {
        case("cut-replacement");
        return finish(store);
    }
    let cuts = get(AT_CUT_BOOTS);
    set(AT_CUT_BOOTS, cuts + 1);
    // 0.7 ms to 60 ms: before the first write, inside one, and across several.
    arm_cut(700 + u64::from(cuts) * 3_100)?;
    loop {
        let next = get(AT_CONFIRMED) + 1;
        store.commit(&record(next))?;
        set(AT_CONFIRMED, next);
    }
}

fn finish(store: Store) -> Result<()> {
    drop(store);
    let mut handle = 0;
    // SAFETY: the namespace is this check's own; the handle is closed below. Erasing through
    // it removes this namespace's keys only.
    unsafe {
        esp!(sys::nvs_open(
            NAMESPACE_C.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle
        ))?;
        let erased = esp!(sys::nvs_erase_all(handle)).and_then(|()| esp!(sys::nvs_commit(handle)));
        sys::nvs_close(handle);
        erased?;
    }
    ensure!(
        inventory()? == get(AT_INVENTORY),
        "another namespace's keys changed during the check"
    );
    case("other-settings-kept");
    set(AT_MAGIC, 0);
    Ok(())
}

fn main() {
    sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    let outcome = EspDefaultNvsPartition::take()
        .map_err(anyhow::Error::from)
        .and_then(|partition| {
            if state_is_ours() {
                later_boot(partition)
            } else {
                first_boot(partition)
            }
        });
    match outcome {
        Ok(()) => log::info!("provisioning-store: RESULT PASS"),
        Err(error) => {
            set(AT_MAGIC, 0);
            log::error!("provisioning-store: RESULT FAIL case={error:#}");
        }
    }
    // Stay up so the result is the last thing on the wire.
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}
