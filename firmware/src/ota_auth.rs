// ABOUTME: The board's over-the-air update setting: loads it from NVS namespace `ota_setup`, adopts a build token once,
// ABOUTME: changes it for the USB commands with a token from the hardware generator, and judges each upload's token.

//! `core::ota_auth` owns the rules and the record's format. This module owns the storage, the
//! random numbers and the one copy of the setting in memory.
//!
//! # Who changes the setting
//!
//! Only the main task, through [`Updates`]: once at boot ([`Updates::start`], which applies the
//! build seed rule) and then for the USB commands ([`Updates::set`]). No HTTP handler can change
//! it or read the token: the web server gets [`status`] and [`authorize`] and nothing else.
//!
//! # Storage
//!
//! One string, written through `wifi_config::StringRecord`, the Wi-Fi record's no-erase path:
//! a rejected or interrupted write leaves the old setting or the whole new one. NVS is not
//! encrypted on this board, so someone holding the board can read the token from flash.
//!
//! # Random numbers
//!
//! `esp_fill_random` returns true random numbers while Wi-Fi is enabled
//! (`components/esp_hw_support/include/esp_random.h`, ESP-IDF v5.5.5). `net::open_station`
//! starts Wi-Fi before the serial service answers its first command and nothing stops it
//! afterwards, so every token is made with the radio on.

use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{anyhow, Result};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use esp_shazam_core::ota_auth::{
    Refusal, Setting, Status, MAX_TEXT_BYTES, MAX_TOKEN_BYTES, RANDOM_BYTES,
};

use crate::wifi_config::{Stored, StringRecord};

const NAMESPACE: &str = "ota_setup";

// A build token is adopted when it is at most MAX_TOKEN_BYTES long. Nothing longer than the
// server's header limit could have arrived in an upload, so no working token is turned away.
const _: () = assert!(sys::CONFIG_HTTPD_MAX_REQ_HDR_LEN as usize <= MAX_TOKEN_BYTES);

/// The setting in effect. Locked for a copy or one comparison, never across a flash write.
static CURRENT: Mutex<Setting> = Mutex::new(Setting::Undecided);

fn current() -> MutexGuard<'static, Setting> {
    CURRENT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the board accepts updates, without the token. For `GET /api/ota`.
pub fn status() -> Status {
    current().status()
}

/// Judges an upload by the `X-Ota-Token` it presented, if any.
pub fn authorize(presented: Option<&str>) -> Result<(), Refusal> {
    current().authorize(presented)
}

/// The stored setting and the right to change it. The main task holds the one instance.
pub struct Updates {
    /// `None` when the storage could not be opened: the setting then cannot change.
    record: Option<StringRecord>,
}

impl Updates {
    /// Loads the setting and puts it into effect. Call it once at boot, on the main task.
    ///
    /// A board with nothing stored adopts `build_token`, the build's `ota_token`, if that is a
    /// usable token, and stores it. From then on the stored setting is the only authority and
    /// later builds' tokens are ignored. Nothing here fails the boot: a setting that cannot be
    /// read is undecided, and an undecided board refuses uploads. That includes a board whose
    /// `ota_setup` namespace cannot be opened: it adopts nothing, because nobody can tell what
    /// it stored.
    pub fn start(partition: EspDefaultNvsPartition, build_token: &str) -> Self {
        let mut record = StringRecord::open(partition, NAMESPACE, true, "update setting")
            .inspect_err(|error| log::error!("updates: {error:#}; uploads are refused"))
            .ok();
        let stored = record
            .as_ref()
            .map(|record| record.read(MAX_TEXT_BYTES, Setting::from_text));
        let setting = match (stored, record.as_mut()) {
            (Some(Ok(Stored::Text(Ok(setting)))), _) => setting,
            // The build seed rule, for a board with nothing stored. That is every board coming
            // from firmware that compiled its token in, so those stay updatable without USB.
            (Some(Ok(Stored::Absent)), Some(record)) => Self::seed(record, build_token),
            // Something is stored that this firmware cannot read. It may be the person's
            // choice, written by a later layout, so no build token replaces it: the board is
            // undecided until USB sets it.
            (Some(Ok(Stored::Text(Err(error)))), _) => {
                log::warn!("updates: {error}; the board is undecided until USB sets it");
                Setting::Undecided
            }
            (Some(Ok(Stored::Foreign)), _) => {
                log::warn!("updates: the board is undecided until USB sets it");
                Setting::Undecided
            }
            (Some(Err(error)), _) => {
                log::error!("updates: {error:#}; uploads are refused");
                Setting::Undecided
            }
            (Some(Ok(Stored::Absent)), None) | (None, _) => Setting::Undecided,
        };
        log::info!("updates: {}", setting.status().as_str());
        *current() = setting;
        Self { record }
    }

    /// The setting for a board with nothing stored: the build's token, adopted and stored, or
    /// undecided when the build has none.
    fn seed(record: &mut StringRecord, build_token: &str) -> Setting {
        let Some(adopted) = Setting::Undecided.seeded(build_token) else {
            if !build_token.is_empty() {
                log::warn!("updates: this build's token is not usable (too long, or it holds a control character); not adopted");
            }
            return Setting::Undecided;
        };
        match adopted.to_text().map(|text| record.replace(text)) {
            Some(Ok(())) => log::info!("updates: adopted this build's token as the stored setting"),
            // Still in effect for this boot, so the board stays updatable; the next boot finds
            // nothing stored and tries again.
            _ => log::error!("updates: this build's token is in effect but was not stored"),
        }
        adopted
    }

    /// Turns updates on with a new random token, or off, and stores that before it takes
    /// effect. The returned setting carries the new token: it goes to the USB client and nowhere
    /// else. On an error the setting is what it was.
    pub fn set(&mut self, on: bool) -> Result<Setting> {
        let record = self
            .record
            .as_mut()
            .ok_or_else(|| anyhow!("the update setting's storage is unavailable"))?;
        let setting = if on {
            let mut random = [0u8; RANDOM_BYTES];
            // SAFETY: the buffer is writable for its length. See the module documentation for
            // why these bytes are true random numbers.
            unsafe { sys::esp_fill_random(random.as_mut_ptr().cast(), random.len()) };
            let setting = Setting::turned_on(random);
            random.fill(0);
            setting
        } else {
            Setting::Off
        };
        let text = setting
            .to_text()
            .ok_or_else(|| anyhow!("the update setting has no record"))?;
        record.replace(text)?;
        *current() = setting.clone();
        Ok(setting)
    }
}
