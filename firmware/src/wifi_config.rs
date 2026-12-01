// ABOUTME: The one stored Wi-Fi record: NVS namespace `wifi_setup`, key `config`, written without erasing first,
// ABOUTME: so a rejected or interrupted replacement leaves the old record or the whole new one. Core owns the format.

//! # Why this does not use `EspNvs::set_blob` or `set_str`
//!
//! esp-idf-svc 0.53.0 erases the key before it writes (`src/nvs.rs`: `set_blob` line 459,
//! `set_str` line 531, `set_raw` line 1004). A reset between its erase and its write leaves no
//! record at all. This module calls `nvs_set_str` itself and never erases.
//!
//! # Why the record is a string and not a blob
//!
//! Read from ESP-IDF v5.5.5 `components/nvs_flash/src`; not run under power loss here.
//!
//! A string takes `Storage::writeItem`'s single-item path (`nvs_storage.cpp` 500-530): the new
//! item is written first, and every error returns before the old item is touched. Only then is
//! the old item erased (534-590). `nvs_commit` does nothing (`nvs_handle_simple.cpp` 101-106):
//! the write is on flash when `nvs_set_str` returns.
//!
//! - A reset while the new item is being written: `Page::load` erases the half-written entry
//!   (`nvs_page.cpp` 613-646) or the item whose span is not all written, before it looks for
//!   duplicates (705-722). The old record stays.
//! - A reset after the new item, before the old one is erased: `Page::load` erases the earlier
//!   duplicate on the same page (702-731) and `PageManager::load` the one on an earlier page
//!   (`nvs_pagemanager.cpp` 59-80). The new record stays.
//!
//! A blob does not get that. It is written as data chunks and then an index
//! (`writeMultiPageBlob`, `nvs_storage.cpp` 273-378). After a reset between the two, the last
//! item on the page is the new data chunk, and `Page::load`'s last-item check (`nvs_page.cpp`
//! 734-747) searches for a duplicate with any chunk index (902-1031; the hash list is skipped
//! at 925). It finds the old version's data chunk on the same page and erases it. Storage
//! start-up then drops the old index for its missing data (`nvs_storage.cpp` 90-150) and the
//! new chunk as an orphan (154-180): neither record is left.
//!
//! The string holds the record as hexadecimal text (`core::wifi_config::to_text`), because the
//! record can contain a zero byte.

use std::ffi::CStr;

use anyhow::{Context, Result};
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use esp_idf_svc::sys::{self, esp};
use esp_shazam_core::provisioning::Credentials;
use esp_shazam_core::wifi_config::{from_text, to_text, MAX_TEXT_BYTES};

const NAMESPACE: &str = "wifi_setup";
const KEY: &str = "config";
const KEY_C: &CStr = c"config";

/// The stored record. Every other module gets its credentials from here.
pub struct Store {
    nvs: EspNvs<NvsDefault>,
}

impl Store {
    /// Opens the production record, creating its namespace on first use.
    pub fn open(partition: EspDefaultNvsPartition) -> Result<Self> {
        Self::open_namespace(partition, NAMESPACE, true)
    }

    /// For the on-device store check, which works in its own namespace. A store opened without
    /// `writable` refuses every commit; the namespace must exist already.
    pub fn open_namespace(
        partition: EspDefaultNvsPartition,
        namespace: &str,
        writable: bool,
    ) -> Result<Self> {
        let nvs = EspNvs::new(partition, namespace, writable).context("Wi-Fi record namespace")?;
        Ok(Self { nvs })
    }

    /// The stored credentials. `None` when nothing is stored, and also when what is stored is
    /// not a valid record: the board then waits for USB setup instead of failing every boot.
    /// An error means the storage could not be read.
    pub fn load(&self) -> Result<Option<Credentials>> {
        // One more than the longest text, for the terminator.
        let mut text = [0u8; MAX_TEXT_BYTES + 1];
        let stored = match self.nvs.get_str(KEY, &mut text) {
            Ok(stored) => stored,
            // Longer than any record, or not a string at all: not something this module wrote.
            Err(error)
                if matches!(
                    error.code(),
                    sys::ESP_ERR_NVS_INVALID_LENGTH | sys::ESP_ERR_NVS_TYPE_MISMATCH
                ) =>
            {
                log::warn!("wifi record: stored value is not a record ({error}); ignoring it");
                None
            }
            Err(error) => return Err(error).context("reading the Wi-Fi record"),
        };
        let credentials = stored.and_then(|text| match from_text(text) {
            Ok(credentials) => Some(credentials),
            Err(error) => {
                log::warn!("wifi record: {error}; ignoring it");
                None
            }
        });
        text.fill(0);
        Ok(credentials)
    }

    /// Replaces the record. On an error the old record is still the stored one. See the module
    /// documentation for what a reset during the call leaves.
    pub fn commit(&mut self, credentials: &Credentials) -> Result<()> {
        let mut text = to_text(credentials).into_bytes();
        text.push(0);
        // SAFETY: the handle is open for the life of `self.nvs`; the key and the value are
        // NUL-terminated and live across the call, which copies the value to flash.
        let written = esp!(unsafe {
            sys::nvs_set_str(self.nvs.handle(), KEY_C.as_ptr(), text.as_ptr().cast())
        })
        .and_then(|()| {
            // SAFETY: the same open handle.
            esp!(unsafe { sys::nvs_commit(self.nvs.handle()) })
        });
        text.fill(0);
        written.context("writing the Wi-Fi record")
    }
}
