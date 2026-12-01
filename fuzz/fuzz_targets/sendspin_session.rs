#![no_main]
// ABOUTME: Drives a real Sendspin session from a real Noise server with arbitrary events and messages.
// ABOUTME: Checks that Close is final and announced, client messages decrypt, and chunks fit their buffer.
use esp_shazam_fuzz::sendspin::assert_session_contract;
use libfuzzer_sys::fuzz_target;
fuzz_target!(|input: &[u8]| {
    let _ = assert_session_contract(&input[..input.len().min(2048)]);
});
