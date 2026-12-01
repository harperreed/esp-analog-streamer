#![no_main]
// ABOUTME: Drives the real WebSocket receiver and upgrade judge with arbitrary bytes in arbitrary pieces.
// ABOUTME: Checks every message against an independent whole-stream reading, and that the buffer never stalls.
use esp_shazam_fuzz::sendspin::assert_ws_contract;
use libfuzzer_sys::fuzz_target;
fuzz_target!(|input: &[u8]| {
    assert_ws_contract(&input[..input.len().min(8192)]);
});
