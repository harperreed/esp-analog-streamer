// ABOUTME: Pins Sendspin's pairing token, PSK selection, the five stored records and the device's stored record text.
// ABOUTME: The token vector is pairing.md's own; the selection rules are connection.md's "Pre-Shared Key" and "Sentinel Fallback".

#[path = "support/sendspin_host.rs"]
mod host;

use esp_shazam_core::sendspin::crypto::Secret;
use esp_shazam_core::sendspin::pairing::{
    self, pairing_token, PskCategory, Resolved, Store, MAX_RECORDS, MAX_TEXT_BYTES,
};
use host::HostCrypto;
use proptest::prelude::*;

fn store(c: &HostCrypto) -> Store {
    Store::generate(c).unwrap()
}

#[test]
fn the_pairing_token_matches_pairing_mds_reference_vector() {
    let client_key: [u8; 32] = std::array::from_fn(|i| i as u8);
    let pairing_psk: [u8; 32] = std::array::from_fn(|i| 0xe0 + i as u8);
    assert_eq!(
        pairing_token(&client_key, &pairing_psk),
        "SP:0AAAQEAYEAUDAOCAJBIFQYDIOB4IBCEQTCQKRMFYYDENBWHA5DYP6BYPC4PSOLZXH5DU6V97M5XXO74HR6LZ7J5PW674PT6X37T6757Y"
    );
}

#[test]
fn a_new_store_is_off_with_fresh_keys_and_no_records() {
    let c = HostCrypto::new();
    let (a, b) = (store(&c), store(&c));
    assert!(!a.enabled);
    assert!(a.unpaired_access);
    assert!(a.records().is_empty());
    // pairing.md: "The client's pairing PSK MUST be drawn from a CSPRNG per device".
    assert_ne!(a.identity_private(), b.identity_private());
    assert_ne!(a.pairing_psk(), b.pairing_psk());
    assert_ne!(a.identity_private(), a.pairing_psk());
    assert!(a.token(&c).unwrap().starts_with("SP:0"));
    assert_eq!(a.token(&c).unwrap().len(), 4 + 103);
}

#[test]
fn debug_output_never_shows_a_key() {
    let c = HostCrypto::new();
    let mut s = store(&c);
    s.remember(&[7; 32], Secret::new([0x5a; 32]));
    let text = format!(
        "{s:?} {:?}",
        s.resolve(
            &c,
            &pairing::psk_id(&c, &[0x5a; 32]),
            PskCategory::LongTerm,
            &[7; 32]
        )
    );
    assert!(
        !text.contains("90") && !text.contains("5a") && !text.contains("0x5A"),
        "{text}"
    );
    assert!(text.contains("Secret(..)"));
}

#[test]
fn the_psk_named_in_message_1_is_selected_by_id_and_category() {
    let c = HostCrypto::new();
    let mut s = store(&c);
    let server = [1u8; 32];
    let long_term = [0x33u8; 32];
    s.remember(&server, Secret::new(long_term));
    let id = |psk: &[u8; 32]| pairing::psk_id(&c, psk);
    let sentinel = pairing::sentinel_psk(&c);
    let pairing_psk = *s.pairing_psk();

    assert_eq!(
        s.resolve(&c, &id(&long_term), PskCategory::LongTerm, &server),
        Resolved::Psk(Secret::new(long_term), PskCategory::LongTerm)
    );
    assert_eq!(
        s.resolve(&c, &id(&pairing_psk), PskCategory::Pairing, &server),
        Resolved::Psk(Secret::new(pairing_psk), PskCategory::Pairing)
    );
    assert_eq!(
        s.resolve(&c, &id(&sentinel), PskCategory::Sentinel, &server),
        Resolved::Psk(Secret::new(sentinel), PskCategory::Sentinel)
    );
    // "A psk_id the client holds only under a different category is a lookup miss".
    assert_eq!(
        s.resolve(&c, &id(&long_term), PskCategory::Pairing, &server),
        Resolved::Miss
    );
    assert_eq!(
        s.resolve(&c, &id(&pairing_psk), PskCategory::LongTerm, &server),
        Resolved::Miss
    );
    assert_eq!(
        s.resolve(&c, &id(&sentinel), PskCategory::LongTerm, &server),
        Resolved::Miss
    );
    assert_eq!(
        s.resolve(&c, &[0; 32], PskCategory::Sentinel, &server),
        Resolved::Miss
    );
    // "the client verifies that the matched PSK's stored server_id equals the one in server/init;
    // mismatch fails the handshake."
    assert_eq!(
        s.resolve(&c, &id(&long_term), PskCategory::LongTerm, &[2; 32]),
        Resolved::Misbound
    );
}

#[test]
fn a_sixth_record_evicts_the_least_recently_stored_and_a_server_has_one_record() {
    let c = HostCrypto::new();
    let mut s = store(&c);
    for server in 1..=5u8 {
        s.remember(&[server; 32], Secret::new([server + 100; 32]));
    }
    assert_eq!(s.records().len(), MAX_RECORDS);
    // pairing.md: "replacing any record it already holds for the server".
    s.remember(&[2; 32], Secret::new([222; 32]));
    assert_eq!(s.records().len(), 5);
    assert_eq!(s.records()[0].server_id, [2; 32]);
    assert_eq!(s.records()[0].psk.bytes(), &[222; 32]);
    // "a pairing never fails for lack of record storage": server 1 is the oldest now.
    s.remember(&[9; 32], Secret::new([99; 32]));
    let servers: Vec<u8> = s
        .records()
        .iter()
        .map(|record| record.server_id[0])
        .collect();
    assert_eq!(servers, [9, 2, 5, 4, 3]);
    assert!(s.forget(&[4; 32]));
    assert!(!s.forget(&[4; 32]));
    assert_eq!(s.records().len(), 4);
}

#[test]
fn the_stored_text_round_trips_and_refuses_everything_else() {
    let c = HostCrypto::new();
    let mut s = store(&c);
    s.enabled = true;
    s.unpaired_access = false;
    for server in 1..=5u8 {
        s.remember(&[server; 32], Secret::new([server + 100; 32]));
    }
    let text = s.to_text();
    assert_eq!(text.len(), MAX_TEXT_BYTES);
    assert!(text.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(Store::from_text(&text).unwrap(), s);
    let empty = store(&c);
    assert_eq!(Store::from_text(&empty.to_text()).unwrap(), empty);

    for bad in [
        String::new(),
        "zz".repeat(67),
        text[..text.len() - 2].to_owned(),
        format!("{text}00"),
        format!("02{}", &text[2..]), // an unknown layout version
        format!("{}06{}", &text[..132], &text[134..]), // six records declared
        format!("{}04{}", &text[..132], &text[134..]), // four declared, five present
        format!("{}ff{}", &text[..2], &text[4..]), // unknown flag bits
    ] {
        assert!(Store::from_text(&bad).is_err(), "{bad}");
    }
}

#[test]
fn a_new_long_term_psk_is_never_the_sentinel_or_the_pairing_psk() {
    let c = HostCrypto::new();
    let s = store(&c);
    let sentinel = pairing::sentinel_psk(&c);
    // pairing.md, "Protocol Errors": "a delivered long-term PSK equal to the Sentinel PSK or to
    // the pairing PSK the connection is keyed by".
    c.script(&sentinel);
    c.script(s.pairing_psk());
    c.script(&[0x77; 32]);
    assert_eq!(
        pairing::new_long_term_psk(&c, s.pairing_psk())
            .unwrap()
            .bytes(),
        &[0x77; 32]
    );
}

proptest! {
    #[test]
    fn arbitrary_text_never_panics(text in ".{0,900}") {
        let _ = Store::from_text(&text);
    }

    #[test]
    fn arbitrary_hex_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let _ = Store::from_text(&esp_shazam_core::hex_text::encode(&bytes));
    }
}
