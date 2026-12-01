// ABOUTME: Pure logic shared by the esp-shazam firmware and the Mac tools.
// ABOUTME: No ESP-IDF dependencies, so `cargo test` on the Mac covers all of it.

/// A buffer reserved with at least this many bytes lands in PSRAM on the board, where malloc
/// keeps anything up to `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` (4095) bytes in internal RAM.
/// The firmware asserts the pair at compile time (`firmware/src/tls_memory.rs`).
pub const PSRAM_SIZED_BYTES: usize = 8192;

pub mod appliance_health;
pub mod audio;
pub mod capture_buffer;
pub mod capture_health;
pub mod decimate;
pub mod encoder_health;
pub mod flac;
pub mod flac_ring;
pub mod hex_text;
pub mod improv;
pub mod improv_transport;
pub mod input_gain;
pub mod media_age;

/// Shazam signature generation, copied from songrec-lib 0.5.4 (GPL-3.0-or-later, by marin-m).
/// Kept as close to upstream as possible so the golden tests can demand identical bytes,
/// which is why clippy's style suggestions and rustfmt are switched off for it. See UPSTREAM.md.
#[allow(clippy::all)]
#[rustfmt::skip]
pub mod fingerprinting {
    pub mod algorithm;
    pub mod hanning;
    pub mod signature_format;
    pub mod user_agent;
}
pub mod network_lifecycle;
pub mod ota_auth;
pub mod ota_image;
pub mod policy;
pub mod provisioning;
pub mod shazam;
pub mod signal;
pub mod sonos;
pub mod sonos_queue;
pub mod sonos_web;
pub mod store;
pub mod stream_buffer;
pub mod stream_http;
pub mod stream_ring;
pub mod stream_wait;
pub mod stream_write;
pub mod task_observation;
pub mod time;
pub mod wav;
pub mod wifi_config;

pub mod sonos_upnp;
