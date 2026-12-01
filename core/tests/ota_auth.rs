// ABOUTME: Pins the over-the-air update setting: token format and comparison, the stored record's text,
// ABOUTME: the build seed rule, the upload decision, and that nothing prints a token.

use esp_shazam_core::ota_auth::{
    RecordError, Refusal, Setting, Status, Token, GENERATED_TOKEN_CHARS, MAX_TEXT_BYTES,
    MAX_TOKEN_BYTES, RANDOM_BYTES,
};
use proptest::prelude::*;

const RANDOM: [u8; RANDOM_BYTES] = [
    0x00, 0x01, 0x0f, 0x10, 0x7f, 0x80, 0xa5, 0xff, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0,
];
const GENERATED: &str = "00010f107f80a5ff123456789abcdef0";
/// A token as a workstation build file may hold one: not hexadecimal, with a space inside.
const BUILD_TOKEN: &str = "correct horse battery";

fn generated() -> Token {
    Token::from_random(RANDOM)
}

fn on() -> Setting {
    Setting::On(generated())
}

#[test]
fn a_generated_token_is_32_lowercase_hex_characters_of_its_16_random_bytes() {
    assert_eq!(generated().expose_secret(), GENERATED);
    assert_eq!(GENERATED.len(), GENERATED_TOKEN_CHARS);
    assert_eq!(
        Token::from_random([0xAB; RANDOM_BYTES]).expose_secret(),
        "ab".repeat(16)
    );
}

#[test]
fn a_token_matches_only_the_whole_presented_value() {
    let token = generated();
    assert!(token.matches(GENERATED));
    assert!(!token.matches(&GENERATED[..31]));
    assert!(!token.matches(&format!("{GENERATED}0")));
    assert!(!token.matches(&GENERATED.to_uppercase()));
    assert!(!token.matches(""));
    assert!(!token.matches(&format!(" {GENERATED}")));
    let mut last_differs = GENERATED[..31].to_owned();
    last_differs.push('1');
    assert!(!token.matches(&last_differs));
}

#[test]
fn a_build_token_is_usable_when_it_is_bounded_text_without_control_characters() {
    for usable in [
        BUILD_TOKEN,
        GENERATED,
        "x",
        "caf\u{e9}-token",
        "tab\tinside",
        &"t".repeat(MAX_TOKEN_BYTES),
    ] {
        let token = Token::from_build(usable).expect("usable build token");
        assert!(token.matches(usable));
        assert_eq!(token.expose_secret(), usable);
    }
    for unusable in [
        "",
        &"t".repeat(MAX_TOKEN_BYTES + 1),
        "line\nbreak",
        "return\rinside",
        "nul\0inside",
        "delete\u{7f}",
        "c1\u{85}control",
    ] {
        assert!(Token::from_build(unusable).is_none());
    }
}

#[test]
fn the_status_names_are_the_words_the_usb_reply_and_the_page_use() {
    assert_eq!(Setting::Undecided.status(), Status::Undecided);
    assert_eq!(Setting::Off.status(), Status::Off);
    assert_eq!(on().status(), Status::On);
    assert_eq!(Status::Undecided.as_str(), "undecided");
    assert_eq!(Status::Off.as_str(), "off");
    assert_eq!(Status::On.as_str(), "on");
}

#[test]
fn turning_updates_on_always_takes_a_new_generated_token() {
    assert_eq!(Setting::turned_on(RANDOM), on());
    let Setting::On(token) = Setting::turned_on([0x5A; RANDOM_BYTES]) else {
        panic!("turning on gives On");
    };
    assert_eq!(token.expose_secret(), "5a".repeat(16));
    assert_ne!(Setting::turned_on([0x5A; RANDOM_BYTES]), on());
}

#[test]
fn only_a_board_with_updates_on_accepts_an_upload_and_only_with_its_token() {
    assert_eq!(on().authorize(Some(GENERATED)), Ok(()));
    assert_eq!(on().authorize(None), Err(Refusal::WrongToken));
    assert_eq!(on().authorize(Some("")), Err(Refusal::WrongToken));
    assert_eq!(on().authorize(Some(BUILD_TOKEN)), Err(Refusal::WrongToken));
    for closed in [Setting::Undecided, Setting::Off] {
        for presented in [None, Some(""), Some(GENERATED)] {
            assert_eq!(closed.authorize(presented), Err(Refusal::NotOn));
        }
    }
}

#[test]
fn an_undecided_board_adopts_a_usable_build_token_and_nothing_else_does() {
    let adopted = Setting::Undecided.seeded(BUILD_TOKEN).expect("adopted");
    assert_eq!(adopted.authorize(Some(BUILD_TOKEN)), Ok(()));
    assert_eq!(adopted.status(), Status::On);

    // An empty build token is the public build: the person chooses over USB.
    assert!(Setting::Undecided.seeded("").is_none());
    assert!(Setting::Undecided.seeded("bad\ntoken").is_none());
    // A stored choice is the only authority: the build's token is never consulted again.
    assert!(Setting::Off.seeded(BUILD_TOKEN).is_none());
    assert!(on().seeded(BUILD_TOKEN).is_none());
    assert!(adopted.seeded("another build's token").is_none());
}

#[test]
fn the_record_is_hexadecimal_text_of_a_version_the_choice_and_the_token() {
    assert_eq!(Setting::Off.to_text().as_deref(), Some("0100"));
    let text = on().to_text().expect("On has a record");
    // Version 1, choice 1, then the token's 32 characters as bytes.
    assert_eq!(
        text,
        "0101303030313066313037663830613566663132333435363738396162636465\
         6630"
    );
    // No record means undecided, so undecided has no record.
    assert_eq!(Setting::Undecided.to_text(), None);
}

#[test]
fn every_stored_setting_reads_back_as_itself() {
    let build = Setting::Undecided.seeded(BUILD_TOKEN).unwrap();
    let longest = Setting::On(Token::from_build(&"t".repeat(MAX_TOKEN_BYTES)).unwrap());
    for setting in [Setting::Off, on(), build, longest] {
        let text = setting.to_text().unwrap();
        assert!(text.len() <= MAX_TEXT_BYTES);
        assert_eq!(Setting::from_text(&text), Ok(setting.clone()));
        assert_eq!(Setting::from_text(&text.to_uppercase()), Ok(setting));
    }
}

#[test]
fn text_that_is_not_a_record_is_refused_with_its_reason() {
    let too_long = "0101".to_owned() + &"74".repeat(MAX_TOKEN_BYTES + 1);
    let cases: [(&str, RecordError); 11] = [
        ("", RecordError::Truncated),
        ("01", RecordError::Truncated),
        ("010", RecordError::NotHex),
        ("01zz", RecordError::NotHex),
        ("0200", RecordError::UnsupportedVersion),
        ("0102", RecordError::UnknownChoice),
        ("01ff", RecordError::UnknownChoice),
        ("010000", RecordError::TrailingData),
        ("0101", RecordError::InvalidToken),
        ("01010a", RecordError::InvalidToken),
        (&too_long, RecordError::TooLong),
    ];
    for (text, expected) in cases {
        assert_eq!(Setting::from_text(text), Err(expected), "{text:.12}");
    }
    // Bytes that are not UTF-8 are not a token either.
    assert_eq!(
        Setting::from_text("0101fffe"),
        Err(RecordError::InvalidToken)
    );
}

#[test]
fn nothing_formats_a_token() {
    let build = Setting::Undecided.seeded(BUILD_TOKEN).unwrap();
    let printed = format!(
        "{:?} {:?} {:?} {:?} {:?}",
        generated(),
        on(),
        build,
        Setting::from_text(&on().to_text().unwrap()),
        on().authorize(Some("wrong-guess")),
    );
    for secret in [GENERATED, BUILD_TOKEN, "wrong-guess"] {
        assert!(!printed.contains(secret), "{printed}");
    }
    assert!(printed.contains("<redacted>"));
    for error in [
        RecordError::Truncated,
        RecordError::NotHex,
        RecordError::UnsupportedVersion,
        RecordError::UnknownChoice,
        RecordError::TrailingData,
        RecordError::InvalidToken,
        RecordError::TooLong,
    ] {
        assert!(error.to_string().starts_with("stored update setting"));
    }
}

proptest! {
    #[test]
    fn any_random_bytes_make_a_token_that_survives_the_record(random in any::<[u8; RANDOM_BYTES]>()) {
        let setting = Setting::turned_on(random);
        let Setting::On(token) = &setting else { panic!("turning on gives On") };
        let secret = token.expose_secret();
        prop_assert_eq!(secret.len(), GENERATED_TOKEN_CHARS);
        prop_assert!(secret.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        prop_assert!(Token::from_build(secret).is_some());
        prop_assert_eq!(Setting::from_text(&setting.to_text().unwrap()), Ok(setting.clone()));
    }

    #[test]
    fn arbitrary_text_reads_as_a_setting_or_a_reason_and_never_panics(text in ".{0,80}") {
        let _ = Setting::from_text(&text);
    }

    #[test]
    fn arbitrary_hex_reads_as_a_setting_or_a_reason_and_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
        let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        if let Ok(setting) = Setting::from_text(&text) {
            prop_assert_eq!(setting.to_text(), Some(text));
        }
    }
}
