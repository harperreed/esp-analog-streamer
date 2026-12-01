#![no_main]
// ABOUTME: Drives the real Improv Serial decoder and provisioning controller with arbitrary bytes.
// ABOUTME: Checks every frame against an independent whole-stream reading, and recovery after a pause.
use esp_shazam_fuzz::assert_improv_contract;
use libfuzzer_sys::fuzz_target;
fuzz_target!(|input: &[u8]| {
    assert_improv_contract(&input[..input.len().min(1024)]);
});
