#![no_main]
// ABOUTME: Drives the real Sendspin message, handshake-payload and stored-record readers with arbitrary bytes.
// ABOUTME: Checks the nesting guard, repeatability and that a stored record writes back as it was read.
use esp_shazam_fuzz::sendspin::assert_json_contract;
use libfuzzer_sys::fuzz_target;
fuzz_target!(|input: &[u8]| {
    assert_json_contract(&input[..input.len().min(4096)]);
});
