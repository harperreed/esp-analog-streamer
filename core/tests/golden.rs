// ABOUTME: Golden tests: our copy of SongRec's fingerprint code must match songrec-lib 0.5.4 byte for byte.
// ABOUTME: Synthetic audio always runs; the real song clip runs with `cargo test -- --ignored`.

use esp_shazam_core::fingerprinting::algorithm::SignatureGenerator;
use esp_shazam_core::signal::chord_and_chirp;

fn ours(pcm: &[i16]) -> Vec<u8> {
    SignatureGenerator::make_signature_from_buffer(pcm)
        .encode_to_binary()
        .expect("our encoder failed")
}

// The songrec-lib package names its library target `songrec`, so that is the crate path here.
fn upstream(pcm: &[i16]) -> Vec<u8> {
    songrec::SignatureGenerator::make_signature_from_buffer(pcm)
        .encode_to_binary()
        .expect("upstream encoder failed")
}

#[test]
fn synthetic_audio_matches_upstream_byte_for_byte() {
    let pcm = chord_and_chirp(12);
    let ours = ours(&pcm);
    assert!(
        ours.len() > 200,
        "suspiciously small signature: {} bytes",
        ours.len()
    );
    assert_eq!(ours, upstream(&pcm));
}

/// Seeded noise at `amplitude`: peaks in every band on every FFT.
fn noise(samples: usize, amplitude: i16) -> Vec<i16> {
    let mut state = 0x2545_f491u32;
    (0..samples)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            ((state >> 16) as i16 / (i16::MAX / amplitude)).clamp(-amplitude, amplitude)
        })
        .collect()
}

// Our history rings are shorter than upstream's 256 rows (UPSTREAM.md, change 5). Each case
// below reads the rings in a different state: never filled, read before any write reaches the
// row (zeros), and wrapped many times.
#[test]
fn every_ring_state_matches_upstream_byte_for_byte() {
    let ffts = |count: usize| count * 128;
    let cases: [(&str, Vec<i16>); 9] = [
        ("empty", Vec::new()),
        ("under one FFT", noise(100, 8_000)),
        ("45 FFTs, no peak search yet", noise(ffts(45), 8_000)),
        ("46 FFTs, first peak search", noise(ffts(46), 8_000)),
        ("63 to 65 FFTs, raw ring wraps", noise(ffts(65), 8_000)),
        ("91 to 92 FFTs, deepest look back", noise(ffts(92), 8_000)),
        (
            "127 to 129 FFTs, spread ring wraps",
            noise(ffts(129), 8_000),
        ),
        (
            "255 to 257 FFTs, upstream rings wrap",
            noise(ffts(257), 8_000),
        ),
        ("12 s of loud noise", noise(12 * 16_000, 30_000)),
    ];
    for (name, pcm) in &cases {
        assert_eq!(ours(pcm), upstream(pcm), "{name}");
    }
    let silence = vec![0i16; 12 * 16_000];
    assert_eq!(ours(&silence), upstream(&silence), "silence");
    // Music after silence: the peak search compares against rows that still hold the floor value.
    let mut late = vec![0i16; 3 * 16_000];
    late.extend(chord_and_chirp(9));
    assert_eq!(ours(&late), upstream(&late), "music after silence");
}

#[test]
fn our_encoding_decodes_with_upstream_decoder() {
    let pcm = chord_and_chirp(12);
    let signature = SignatureGenerator::make_signature_from_buffer(&pcm);
    let uri = signature.encode_to_uri().expect("encode_to_uri failed");
    assert!(uri.starts_with("data:audio/vnd.shazam.sig;base64,"));
    let decoded = songrec::DecodedSignature::decode_from_uri(&uri).expect("upstream decode failed");
    assert_eq!(decoded.sample_rate_hz, 16_000);
    assert_eq!(decoded.number_samples, pcm.len() as u32);
    // Identical re-encoding means every peak survived the round trip.
    assert_eq!(
        decoded.encode_to_binary().unwrap(),
        signature.encode_to_binary().unwrap()
    );
}

#[test]
#[ignore = "needs test/fixtures/songs/clip.wav; scripts/e2e-host creates it and runs this"]
fn song_clip_matches_upstream_byte_for_byte() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test/fixtures/songs/clip.wav"
    );
    let mut reader = hound::WavReader::open(path).expect("open clip.wav");
    let spec = reader.spec();
    assert_eq!(
        (spec.channels, spec.sample_rate, spec.bits_per_sample),
        (1, 16_000, 16)
    );
    let pcm: Vec<i16> = reader
        .samples::<i16>()
        .map(|s| s.expect("bad sample"))
        .collect();
    assert_eq!(ours(&pcm), upstream(&pcm));
}
