// ABOUTME: The header of a Sendspin source audio chunk: message type 12, then the capture time on the server's clock.
// ABOUTME: One chunk carries one of the stream's FLAC frames, whose length the format's limits are checked against here.

use esp_shazam_core::flac;

/// roles/source/v1.md, "Source Audio Chunks (Binary)": "Byte 0: message type `12` (uint8)".
pub const SOURCE_AUDIO_CHUNK: u8 = 12;
/// The type byte and "Bytes 1-8: timestamp (big-endian int64)".
pub const HEADER_LEN: usize = 9;
/// How much audio one FLAC frame, and so one chunk, holds.
pub const FRAME_MS: u64 = flac::BLOCK_FRAMES as u64 * 1_000 / flac::SAMPLE_RATE_HZ as u64;
// "A source MUST NOT send a chunk longer than 150 ms, and SHOULD NOT send one shorter than 5 ms".
const _: () = assert!(FRAME_MS >= 5 && FRAME_MS <= 150);

/// Writes the header into the first [`HEADER_LEN`] bytes of `buffer`, which must be that long.
/// `server_time_us` is "server clock time in microseconds when the first sample was captured".
pub fn write_header(buffer: &mut [u8], server_time_us: i64) {
    buffer[0] = SOURCE_AUDIO_CHUNK;
    buffer[1..HEADER_LEN].copy_from_slice(&server_time_us.to_be_bytes());
}
