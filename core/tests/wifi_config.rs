// ABOUTME: Pins the stored Wi-Fi record: its exact bytes, its size limits and every way a record can be damaged.
// ABOUTME: Checks that a rejected record never yields credentials and that no error prints stored bytes.

use esp_shazam_core::provisioning::{CredentialError, Credentials};
use esp_shazam_core::wifi_config::{
    carry_decode, carry_encode, decode, encode, from_text, to_text, ConfigError, CARRY_BYTES,
    MAX_RECORD_BYTES, MAX_TEXT_BYTES, VERSION,
};

const SSID: &str = "HomeNetwork-5f3a";
const PASSWORD: &str = "hunter2-very-secret";

fn record(version: u8, ssid: &[u8], password: &[u8]) -> Vec<u8> {
    let mut bytes = vec![version, u8::try_from(ssid.len()).unwrap()];
    bytes.extend_from_slice(ssid);
    bytes.push(u8::try_from(password.len()).unwrap());
    bytes.extend_from_slice(password);
    bytes
}

#[test]
fn the_record_is_a_version_byte_and_two_length_prefixed_fields() {
    let credentials = Credentials::new("net", "pass").unwrap();
    assert_eq!(VERSION, 1);
    assert_eq!(
        encode(&credentials),
        [1, 3, b'n', b'e', b't', 4, b'p', b'a', b's', b's']
    );
    assert_eq!(decode(&encode(&credentials)), Ok(credentials));
}

#[test]
fn credentials_at_every_byte_limit_round_trip() {
    assert_eq!(MAX_RECORD_BYTES, 1 + 1 + 32 + 1 + 64);
    for (ssid, password) in [
        ("s".to_string(), String::new()),
        ("s".repeat(32), String::new()),
        ("s".to_string(), "p".repeat(64)),
        ("s".repeat(32), "p".repeat(64)),
        // Multi-byte characters count as bytes: 8 x 4 = 32 and 16 x 4 = 64.
        ("\u{1F3B5}".repeat(8), "\u{1F3B5}".repeat(16)),
    ] {
        let credentials = Credentials::new(&ssid, &password).unwrap();
        let bytes = encode(&credentials);
        assert!(bytes.len() <= MAX_RECORD_BYTES);
        assert_eq!(bytes, record(VERSION, ssid.as_bytes(), password.as_bytes()));
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.ssid(), ssid);
        assert_eq!(decoded.password(), password);
    }
}

#[test]
fn every_truncation_of_a_record_is_rejected() {
    let bytes = encode(&Credentials::new(SSID, PASSWORD).unwrap());
    for length in 0..bytes.len() {
        assert_eq!(
            decode(&bytes[..length]),
            Err(ConfigError::Truncated),
            "length {length}"
        );
    }
}

#[test]
fn any_other_version_is_rejected() {
    for version in [0u8, 2, 3, 0x7F, 0xFF] {
        assert_eq!(
            decode(&record(version, SSID.as_bytes(), PASSWORD.as_bytes())),
            Err(ConfigError::UnsupportedVersion)
        );
    }
    // The version is judged first, whatever follows it.
    assert_eq!(decode(&[9]), Err(ConfigError::UnsupportedVersion));
}

#[test]
fn bytes_after_the_password_are_rejected() {
    let mut bytes = encode(&Credentials::new(SSID, PASSWORD).unwrap());
    bytes.push(0);
    assert_eq!(decode(&bytes), Err(ConfigError::TrailingData));
    bytes.extend_from_slice(&[0xFF; 300]);
    assert_eq!(decode(&bytes), Err(ConfigError::TrailingData));
}

#[test]
fn a_well_framed_record_with_invalid_credentials_is_rejected() {
    let cases: [(Vec<u8>, CredentialError); 6] = [
        (
            record(VERSION, b"", b"password"),
            CredentialError::EmptySsid,
        ),
        (
            record(VERSION, &[b's'; 33], b"password"),
            CredentialError::SsidTooLong,
        ),
        (
            record(VERSION, b"net", &[b'p'; 65]),
            CredentialError::PasswordTooLong,
        ),
        (
            record(VERSION, b"ne\0t", b"password"),
            CredentialError::ContainsNul,
        ),
        (
            record(VERSION, b"net\xff", b"password"),
            CredentialError::NotUtf8,
        ),
        (
            record(VERSION, b"net", b"pass\xc3\x28"),
            CredentialError::NotUtf8,
        ),
    ];
    for (bytes, reason) in cases {
        assert_eq!(decode(&bytes), Err(ConfigError::Invalid(reason)));
    }
}

#[test]
fn errors_never_print_stored_bytes() {
    let good = encode(&Credentials::new(SSID, PASSWORD).unwrap());
    let mut trailing = good.clone();
    trailing.extend_from_slice(PASSWORD.as_bytes());
    let mut wrong_version = good.clone();
    wrong_version[0] = b'h';
    let damaged: [(Vec<u8>, &str); 5] = [
        (
            good[..good.len() - 1].to_vec(),
            "stored Wi-Fi record is truncated",
        ),
        (
            wrong_version,
            "stored Wi-Fi record has an unsupported version",
        ),
        (trailing, "stored Wi-Fi record has trailing data"),
        (
            record(
                VERSION,
                SSID.as_bytes(),
                &[PASSWORD.as_bytes(), b"\0"].concat(),
            ),
            "stored Wi-Fi record is invalid: credentials contain a NUL byte",
        ),
        (
            record(VERSION, SSID.repeat(3).as_bytes(), PASSWORD.as_bytes()),
            "stored Wi-Fi record is invalid: network name exceeds 32 bytes",
        ),
    ];
    for (bytes, message) in damaged {
        let error = decode(&bytes).unwrap_err();
        assert_eq!(error.to_string(), message);
        let text = format!("{error:?} {error}");
        for secret in [SSID, PASSWORD] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}

#[test]
fn arbitrary_bytes_never_panic_and_never_exceed_the_limits() {
    // A small deterministic generator; every prefix of every pattern is tried.
    let mut seed = 0x2545_F491u32;
    for _ in 0..200 {
        let mut bytes = Vec::new();
        for _ in 0..120 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            bytes.push(if bytes.is_empty() {
                VERSION
            } else {
                seed as u8 % 70
            });
        }
        for length in 0..=bytes.len() {
            if let Ok(credentials) = decode(&bytes[..length]) {
                assert!((1..=32).contains(&credentials.ssid().len()));
                assert!(credentials.password().len() <= 64);
                assert_eq!(encode(&credentials), bytes[..length]);
            }
        }
    }
}

#[test]
fn the_text_form_is_the_record_in_lowercase_hex() {
    let credentials = Credentials::new("net", "pass").unwrap();
    // 01, 03 "net", 04 "pass".
    assert_eq!(to_text(&credentials), "01036e65740470617373");
    assert_eq!(from_text("01036e65740470617373"), Ok(credentials));
    // An open network's zero length byte is two digits, never a terminator.
    let open = Credentials::new("net", "").unwrap();
    assert_eq!(to_text(&open), "01036e657400");
    assert_eq!(from_text(&to_text(&open)), Ok(open));
}

#[test]
fn the_text_form_round_trips_at_the_limits_and_holds_no_nul() {
    assert_eq!(MAX_TEXT_BYTES, 2 * MAX_RECORD_BYTES);
    let largest = Credentials::new(&"\u{1F3B5}".repeat(8), &"\u{1F3B5}".repeat(16)).unwrap();
    let text = to_text(&largest);
    assert_eq!(text.len(), MAX_TEXT_BYTES);
    assert!(text.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(from_text(&text), Ok(largest));
}

#[test]
fn text_that_is_not_one_whole_hex_record_is_rejected() {
    let good = to_text(&Credentials::new(SSID, PASSWORD).unwrap());
    assert_eq!(from_text(""), Err(ConfigError::Truncated));
    assert_eq!(from_text(&good[..good.len() - 1]), Err(ConfigError::NotHex));
    assert_eq!(
        from_text(&good[..good.len() - 2]),
        Err(ConfigError::Truncated)
    );
    assert_eq!(
        from_text(&good.to_uppercase()),
        Ok(Credentials::new(SSID, PASSWORD).unwrap())
    );
    for bad in ["zz", "0g", " 01", "01 ", "+1", "0\u{1F3B5}"] {
        assert_eq!(from_text(bad), Err(ConfigError::NotHex), "{bad:?}");
    }
    // Oversized text is refused by its length, before any digit is read.
    assert_eq!(
        from_text(&"0".repeat(MAX_TEXT_BYTES + 2)),
        Err(ConfigError::TrailingData)
    );
    assert_eq!(
        format!("{}", ConfigError::NotHex),
        "stored Wi-Fi record is not hexadecimal"
    );
    assert_eq!(
        from_text(&format!("{good}00")),
        Err(ConfigError::TrailingData)
    );
}

#[test]
fn carried_credentials_round_trip_in_a_fixed_checked_block() {
    assert_eq!(CARRY_BYTES, 108);
    assert_eq!(CARRY_BYTES % 4, 0);
    for (ssid, password) in [
        ("s".to_string(), String::new()),
        (SSID.to_string(), PASSWORD.to_string()),
        ("s".repeat(32), "p".repeat(64)),
    ] {
        let credentials = Credentials::new(&ssid, &password).unwrap();
        let block = carry_encode(&credentials);
        assert_eq!(&block[..4], b"WCR1");
        assert_eq!(carry_decode(&block), Some(credentials));
    }
}

#[test]
fn memory_that_carry_encode_did_not_write_holds_no_credentials() {
    // Erased, wiped and power-on patterns.
    for fill in [0x00u8, 0xFF, 0xA5] {
        assert_eq!(carry_decode(&[fill; CARRY_BYTES]), None);
    }
    let block = carry_encode(&Credentials::new(SSID, PASSWORD).unwrap());
    // Any single flipped bit fails the checksum or the magic.
    for index in 0..CARRY_BYTES {
        for bit in 0..8 {
            let mut damaged = block;
            damaged[index] ^= 1 << bit;
            assert_eq!(carry_decode(&damaged), None, "byte {index} bit {bit}");
        }
    }
}

#[test]
fn a_checked_block_with_a_bad_record_holds_no_credentials() {
    // A valid magic and checksum around a record that breaks the rules: wrong length, wrong
    // version, an empty network name.
    let good = encode(&Credentials::new(SSID, PASSWORD).unwrap());
    let mut wrong_version = good.clone();
    wrong_version[0] = 2;
    let cases = [
        (good.len() as u8 - 1, good.clone()),
        (good.len() as u8 + 1, good.clone()),
        (0xFFu8, good.clone()),
        (wrong_version.len() as u8, wrong_version),
        (3, vec![VERSION, 0, 0]),
    ];
    for (length, record) in cases {
        let mut block = [0u8; CARRY_BYTES];
        block[..4].copy_from_slice(b"WCR1");
        block[4] = length;
        block[5..5 + record.len()].copy_from_slice(&record);
        let checksum = crc32fast::hash(&block[..CARRY_BYTES - 4]);
        block[CARRY_BYTES - 4..].copy_from_slice(&checksum.to_le_bytes());
        assert_eq!(carry_decode(&block), None, "length {length}");
    }
}
