// ABOUTME: The no-erase NVS string record, and the one stored Wi-Fi record kept in it: namespace `wifi_setup`, key `config`.
// ABOUTME: A rejected or interrupted replacement leaves the old record or the whole new one. Core owns the formats; ota_auth.rs stores the update setting the same way.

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

/// What [`StringRecord::read`] found.
pub enum Stored<T> {
    /// Nothing is stored under the key.
    Absent,
    /// Something is stored that this code did not write: it is longer than any record, or it
    /// is not a string.
    Foreign,
    /// The stored text, as the caller's parser read it.
    Text(T),
}

/// One NVS string, key `config` in a namespace of its own, replaced without an erase. The
/// module documentation says what a rejected or interrupted replacement leaves.
pub struct StringRecord {
    nvs: EspNvs<NvsDefault>,
    /// Names the record in log lines and errors.
    what: &'static str,
}

impl StringRecord {
    /// A record opened without `writable` refuses every replacement, and its namespace must
    /// exist already. A writable one creates the namespace on first use.
    pub fn open(
        partition: EspDefaultNvsPartition,
        namespace: &str,
        writable: bool,
        what: &'static str,
    ) -> Result<Self> {
        let nvs = EspNvs::new(partition, namespace, writable)
            .with_context(|| format!("{what} namespace"))?;
        Ok(Self { nvs, what })
    }

    /// Hands the stored text to `parse` and returns its answer; the text is wiped afterwards.
    /// A stored value longer than `max_text_bytes`, or one that is not a string, is
    /// [`Stored::Foreign`]. An error means the storage could not be read.
    pub fn read<T>(
        &self,
        max_text_bytes: usize,
        parse: impl FnOnce(&str) -> T,
    ) -> Result<Stored<T>> {
        // One more than the longest text, for the terminator.
        let mut text = vec![0u8; max_text_bytes + 1];
        let stored = match self.nvs.get_str(KEY, &mut text) {
            Ok(Some(stored)) => Stored::Text(parse(stored)),
            Ok(None) => Stored::Absent,
            Err(error)
                if matches!(
                    error.code(),
                    sys::ESP_ERR_NVS_INVALID_LENGTH | sys::ESP_ERR_NVS_TYPE_MISMATCH
                ) =>
            {
                log::warn!(
                    "{}: stored value is not a record ({error}); ignoring it",
                    self.what
                );
                Stored::Foreign
            }
            Err(error) => return Err(error).with_context(|| format!("reading the {}", self.what)),
        };
        text.fill(0);
        Ok(stored)
    }

    /// Replaces the record with `text`, which is wiped afterwards. On an error the old record
    /// is still the stored one.
    pub fn replace(&mut self, text: String) -> Result<()> {
        // Copied once into a buffer of the final size: pushing the terminator onto the text
        // itself could move it and leave the first copy behind, unwiped.
        let mut original = text.into_bytes();
        let mut text = Vec::with_capacity(original.len() + 1);
        text.extend_from_slice(&original);
        text.push(0);
        original.fill(0);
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
        written.with_context(|| format!("writing the {}", self.what))
    }
}

/// The stored record. Every other module gets its credentials from here.
pub struct Store {
    record: StringRecord,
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
        let record = StringRecord::open(partition, namespace, writable, "Wi-Fi record")?;
        Ok(Self { record })
    }

    /// The stored credentials. `None` when nothing is stored, and also when what is stored is
    /// not a valid record: the board then waits for USB setup instead of failing every boot.
    /// An error means the storage could not be read.
    pub fn load(&self) -> Result<Option<Credentials>> {
        Ok(match self.record.read(MAX_TEXT_BYTES, from_text)? {
            Stored::Text(Ok(credentials)) => Some(credentials),
            Stored::Text(Err(error)) => {
                log::warn!("wifi record: {error}; ignoring it");
                None
            }
            Stored::Absent | Stored::Foreign => None,
        })
    }

    /// Replaces the record. On an error the old record is still the stored one. See the module
    /// documentation for what a reset during the call leaves.
    pub fn commit(&mut self, credentials: &Credentials) -> Result<()> {
        self.record.replace(to_text(credentials))
    }
}
