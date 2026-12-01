// ABOUTME: Pins the Sendspin JSON messages this client sends and reads, and the binary source audio chunk header.
// ABOUTME: Field names and values are quoted from messaging.md, pairing.md and roles/source/v1.md; unknown fields and types are ignored.

use esp_shazam_sendspin::chunk;
use esp_shazam_sendspin::messages::{
    self, parse, parse_handshake_payload, within_depth, Activate, Goodbye, HelloInfo, MessageError,
    PairAbort, Server, SourceCommand,
};
use esp_shazam_sendspin::pairing::PskCategory;
use proptest::prelude::*;
use serde_json::{json, Value};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn message(kind: &str, payload: Value) -> Vec<u8> {
    json!({"type": kind, "payload": payload})
        .to_string()
        .into_bytes()
}

#[test]
fn outgoing_messages_carry_exactly_the_specified_fields() {
    // messaging.md, "Client → Server: client/init".
    assert_eq!(
        value(&messages::client_init(&[0; 32])),
        json!({"type": "client/init", "payload": {
            "client_id": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "version": 1,
            "suite": "25519_AESGCM_SHA256",
        }})
    );
    // "data: string - base64url-encoded Noise handshake message bytes (no padding)".
    assert_eq!(
        value(&messages::noise_handshake(&[0xfb, 0xff, 0xfe])),
        json!({"type": "noise/handshake", "payload": {"data": "-__-"}})
    );
    let info = HelloInfo {
        name: "Linecast \"den\"".into(),
        product_name: "Linecast".into(),
        manufacturer: "Harper Reed".into(),
        software_version: "0.1.0".into(),
        mac_address: "aa:bb:cc:dd:ee:ff".into(),
    };
    assert_eq!(
        value(&messages::client_hello(&info, true)),
        json!({"type": "client/hello", "payload": {
            "name": "Linecast \"den\"",
            "device_info": {
                "product_name": "Linecast",
                "manufacturer": "Harper Reed",
                "software_version": "0.1.0",
                "mac_address": "aa:bb:cc:dd:ee:ff",
            },
            "supported_roles": ["source@v1"],
            "supported_pair_methods": {"pairing_psk": {}},
            "unpaired_access": {"enabled": true},
        }})
    );
    assert_eq!(
        value(&messages::client_time(-5)),
        json!({"type": "client/time", "payload": {"client_transmitted": -5}})
    );
    assert_eq!(
        value(&messages::client_state(true)),
        json!({"type": "client/state", "payload": {"available": true, "source": {"signal": "present"}}})
    );
    assert_eq!(
        value(&messages::client_state(false))["payload"]["source"]["signal"],
        "absent"
    );
    // roles/source/v1.md: "codec_header uses standard Base64 (RFC 4648 section 4, padding included)".
    assert_eq!(
        value(&messages::client_stream_start(
            &[0xfb, 0xff, 0xfe, 0x01],
            2,
            48_000,
            16
        )),
        json!({"type": "client-stream/start", "payload": {"source": {
            "codec": "flac", "channels": 2, "sample_rate": 48000, "bit_depth": 16, "codec_header": "+//+AQ==",
        }}})
    );
    assert_eq!(
        value(&messages::client_stream_end()),
        json!({"type": "client-stream/end", "payload": {}})
    );
    for (reason, text) in [
        (Goodbye::Shutdown, "shutdown"),
        (Goodbye::Restart, "restart"),
        (Goodbye::UserRequest, "user_request"),
        (Goodbye::Unauthorized, "unauthorized"),
        (Goodbye::PairingRequired, "pairing_required"),
        (Goodbye::Unpaired, "unpaired"),
    ] {
        assert_eq!(
            value(&messages::client_goodbye(reason)),
            json!({"type": "client/goodbye", "payload": {"reason": text}})
        );
    }
    assert_eq!(
        value(&messages::pair_init(3)),
        json!({"type": "client/pair-init", "payload": {"pairing_index": 3}})
    );
    assert_eq!(
        value(&messages::pair_finalize(&[0; 32])),
        json!({"type": "client/pair-finalize", "payload": {"long_term_psk": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}})
    );
    for (reason, text) in [
        (PairAbort::AttemptTimeout, "attempt_timeout"),
        (PairAbort::MethodNotSupported, "method_not_supported"),
    ] {
        assert_eq!(
            value(&messages::pair_abort(reason)),
            json!({"type": "pair/abort", "payload": {"reason": text}})
        );
    }
}

#[test]
fn a_long_name_is_cut_to_64_bytes_on_a_character_boundary() {
    let info = HelloInfo {
        name: "é".repeat(40),
        product_name: "p".repeat(70),
        manufacturer: String::new(),
        software_version: String::new(),
        mac_address: String::new(),
    };
    let hello = value(&messages::client_hello(&info, false));
    assert_eq!(hello["payload"]["name"], "é".repeat(32));
    assert_eq!(
        hello["payload"]["device_info"]["product_name"],
        "p".repeat(64)
    );
    assert_eq!(hello["payload"]["unpaired_access"]["enabled"], false);
}

#[test]
fn server_messages_parse_and_unknown_fields_are_ignored() {
    assert_eq!(
        parse(&message(
            "server/init",
            json!({"server_id": KEY, "version": 1, "later": [1, {"x": 2}]})
        )),
        Ok(Server::Init {
            server_id: std::array::from_fn(|i| i as u8)
        })
    );
    assert_eq!(
        parse(&message(
            "server/error",
            json!({"reason": "unsupported_suite"})
        )),
        Ok(Server::Error)
    );
    assert_eq!(
        parse(&message("noise/handshake", json!({"data": "-__-"}))),
        Ok(Server::NoiseHandshake {
            data: vec![0xfb, 0xff, 0xfe]
        })
    );
    assert_eq!(
        parse(&message(
            "server/hello",
            json!({"name": "Music Assistant", "languages": ["en"], "source@v1_support": {"supported_codecs": ["opus", "flac", "pcm", "future"]}})
        )),
        Ok(Server::Hello { flac: true })
    );
    assert_eq!(
        parse(&message("server/hello", json!({"name": "old"}))),
        Ok(Server::Hello { flac: false })
    );
    assert_eq!(
        parse(&message(
            "server/activate",
            json!({"activities": ["playback", "pairing", "later"], "active_roles": ["player@v1", "source@v1"], "pairing": {"method": "pairing_psk"}})
        )),
        Ok(Server::Activate(Activate {
            playback: true,
            pairing: true,
            source: Some(true),
            has_roles: true,
            pairing_psk_method: true
        }))
    );
    assert_eq!(
        parse(&message("server/activate", json!({"activities": []}))),
        Ok(Server::Activate(Activate {
            playback: false,
            pairing: false,
            source: None,
            has_roles: false,
            pairing_psk_method: false
        }))
    );
    assert_eq!(
        parse(&message(
            "server/activate",
            json!({"activities": ["pairing"], "active_roles": [], "pairing": {"method": "dynamic_pairing_code", "format": "digits"}})
        )),
        Ok(Server::Activate(Activate {
            playback: false,
            pairing: true,
            source: Some(false),
            has_roles: false,
            pairing_psk_method: false
        }))
    );
    assert_eq!(
        parse(&message(
            "server/time",
            json!({"client_transmitted": 1, "server_received": -2, "server_transmitted": 9007199254740993i64})
        )),
        Ok(Server::Time {
            client_transmitted: 1,
            server_received: -2,
            server_transmitted: 9007199254740993
        })
    );
    assert_eq!(
        parse(&message(
            "server/command",
            json!({"source": {"command": "start"}})
        )),
        Ok(Server::Command(Some(SourceCommand::Start)))
    );
    assert_eq!(
        parse(&message(
            "server/command",
            json!({"source": {"command": "stop"}, "player": {"command": "volume", "volume": 3}})
        )),
        Ok(Server::Command(Some(SourceCommand::Stop)))
    );
    assert_eq!(
        parse(&message(
            "server/command",
            json!({"player": {"command": "mute"}})
        )),
        Ok(Server::Command(None))
    );
    assert_eq!(
        parse(&message(
            "server/command",
            json!({"source": {"command": "later"}})
        )),
        Ok(Server::Command(None))
    );
    assert_eq!(
        parse(&message(
            "group/update",
            json!({"playback_state": "stopped", "group_id": KEY, "group_name": "Den"})
        )),
        Ok(Server::Ignored)
    );
    assert_eq!(
        parse(&message("server/pair-finalize", json!({}))),
        Ok(Server::PairFinalize)
    );
    assert_eq!(
        parse(&message("pair/abort", json!({"reason": "user_cancelled"}))),
        Ok(Server::PairAbort)
    );
    assert_eq!(
        parse(&message("server/pair-init", json!({}))),
        Ok(Server::PairOutOfSequence)
    );
    assert_eq!(
        parse(&message("server/pair-auth", json!({"pake_msg_1": KEY}))),
        Ok(Server::PairOutOfSequence)
    );
    assert_eq!(
        parse(&message("server/pair-confirm", json!({"server_kc": "x"}))),
        Ok(Server::PairOutOfSequence)
    );
    assert_eq!(
        parse(&message("server/unpair", json!({}))),
        Ok(Server::Unpair)
    );
    assert_eq!(
        parse(&message(
            "server/activate",
            json!({"activities": ["playback"], "active_roles": ["player@v9"]})
        )),
        Ok(Server::Activate(Activate {
            playback: true,
            pairing: false,
            source: Some(false),
            has_roles: true,
            pairing_psk_method: false
        }))
    );
    // messaging.md: "Clients and servers MUST ignore JSON messages with an unrecognized type,
    // provided the message is a valid JSON object with a type string and a payload object."
    assert_eq!(
        parse(&message(
            "server/state",
            json!({"metadata": {"title": "x"}})
        )),
        Ok(Server::Ignored)
    );
    assert_eq!(
        parse(&message("future/thing", json!({"a": [1, 2, {"b": null}]}))),
        Ok(Server::Ignored)
    );
    assert_eq!(
        parse(br#"{"payload":{},"extra":1,"type":"stream/end"}"#),
        Ok(Server::Ignored)
    );
}

#[test]
fn a_message_that_is_not_a_typed_object_is_malformed() {
    for bad in [
        &b""[..],
        b"null",
        b"[]",
        b"{}",
        br#"["server/unpair",{}]"#,
        br#"{"type":"server/time"}"#,
        br#"{"type":7,"payload":{}}"#,
        br#"{"type":"server/time","payload":[]}"#,
        br#"{"type":"server/time","payload":null}"#,
        br#"{"type":"x","payload":{}} trailing"#,
        b"{\"type\":\"x\",\"payload\":{\"a\":\"\xff\"}}",
    ] {
        assert_eq!(
            parse(bad),
            Err(MessageError::Malformed),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn a_recognized_message_with_a_bad_field_is_invalid() {
    for (kind, payload) in [
        ("server/init", json!({"server_id": KEY, "version": 2})),
        ("server/init", json!({"server_id": KEY, "version": true})),
        ("server/init", json!({"server_id": KEY})),
        (
            "server/init",
            json!({"server_id": &KEY[..42], "version": 1}),
        ),
        (
            "server/init",
            json!({"server_id": format!("{KEY}A"), "version": 1}),
        ),
        (
            "server/init",
            json!({"server_id": KEY.replace('A', "+"), "version": 1}),
        ),
        ("server/init", json!({"version": 1})),
        ("noise/handshake", json!({})),
        ("noise/handshake", json!({"data": "not base64url!"})),
        ("noise/handshake", json!({"data": 5})),
        ("server/hello", json!({})),
        ("server/hello", json!({"name": "n".repeat(65)})),
        ("server/hello", json!({"name": "é".repeat(33)})),
        (
            "server/hello",
            json!({"name": "ok", "source@v1_support": {"supported_codecs": "flac"}}),
        ),
        ("server/activate", json!({})),
        ("server/activate", json!({"activities": "playback"})),
        (
            "server/activate",
            json!({"activities": [], "active_roles": "source@v1"}),
        ),
        ("server/activate", json!({"activities": ["pairing"]})),
        (
            "server/activate",
            json!({"activities": ["pairing"], "pairing": {}}),
        ),
        (
            "server/time",
            json!({"client_transmitted": 1, "server_received": 2}),
        ),
        (
            "server/time",
            json!({"client_transmitted": 1.5, "server_received": 2, "server_transmitted": 3}),
        ),
        (
            "server/time",
            json!({"client_transmitted": "1", "server_received": 2, "server_transmitted": 3}),
        ),
        ("server/command", json!({"source": {}})),
        ("server/command", json!({"source": "start"})),
        ("server/command", json!({"source": ["start"]})),
        (
            "server/activate",
            json!({"activities": ["pairing"], "pairing": ["pairing_psk"]}),
        ),
        (
            "server/hello",
            json!({"name": "ok", "source@v1_support": [["flac"]]}),
        ),
        (
            "group/update",
            json!({"playback_state": "stopped", "group_id": "short", "group_name": "Den"}),
        ),
        ("pair/abort", json!({})),
    ] {
        assert_eq!(
            parse(&message(kind, payload.clone())),
            Err(MessageError::Invalid),
            "{kind} {payload}"
        );
    }
}

#[test]
fn nesting_is_bounded_before_the_parser_sees_it() {
    assert!(within_depth(br#"{"a":[{"b":"]]]]{{{{\"[["}]}"#, 3));
    assert!(!within_depth(br#"{"a":[{"b":[]}]}"#, 3));
    let deep = format!(
        "{{\"type\":\"x\",\"payload\":{{\"a\":{}{}}}}}",
        "[".repeat(200),
        "]".repeat(200)
    );
    assert_eq!(parse(deep.as_bytes()), Err(MessageError::Malformed));
    let shallow = format!(
        "{{\"type\":\"x\",\"payload\":{{\"a\":{}{}}}}}",
        "[".repeat(6),
        "]".repeat(6)
    );
    assert_eq!(parse(shallow.as_bytes()), Ok(Server::Ignored));
    // One level more than MAX_DEPTH allows.
    let over = shallow
        .replace("[[[[[[", "[[[[[[[")
        .replace("]]]]]]", "]]]]]]]");
    assert_eq!(parse(over.as_bytes()), Err(MessageError::Malformed));
}

#[test]
fn the_noise_message_1_payload_names_a_psk_and_its_category() {
    // messaging.md: psk_category 'lt' | 'pr' | 'sn'.
    for (code, category) in [
        ("lt", PskCategory::LongTerm),
        ("pr", PskCategory::Pairing),
        ("sn", PskCategory::Sentinel),
    ] {
        let payload = json!({"psk_id": KEY, "psk_category": code, "later": 1}).to_string();
        assert_eq!(
            parse_handshake_payload(payload.as_bytes()),
            Ok((std::array::from_fn(|i| i as u8), category))
        );
    }
    for bad in [
        json!({"psk_id": KEY, "psk_category": "xx"}),
        json!({"psk_id": KEY}),
        json!({"psk_category": "lt"}),
        json!({"psk_id": "short", "psk_category": "lt"}),
        json!([KEY, "lt"]),
    ] {
        assert!(
            parse_handshake_payload(bad.to_string().as_bytes()).is_err(),
            "{bad}"
        );
    }
    assert!(parse_handshake_payload(b"").is_err());
    // "not valid UTF-8 JSON of the shape above": also in a field this client does not read.
    let mut invalid =
        format!("{{\"psk_id\":\"{KEY}\",\"psk_category\":\"lt\",\"later\":\"?\"}}").into_bytes();
    let at = invalid.iter().rposition(|&byte| byte == b'?').unwrap();
    invalid[at] = 0xd5;
    assert_eq!(
        parse_handshake_payload(&invalid),
        Err(MessageError::Malformed)
    );
}

#[test]
fn a_source_audio_chunk_is_type_12_then_a_big_endian_timestamp() {
    // roles/source/v1.md: "Byte 0: message type 12 (uint8)"; "Bytes 1-8: timestamp (big-endian int64)".
    let mut buffer = [0xeeu8; 12];
    chunk::write_header(&mut buffer, 0x0102030405060708);
    assert_eq!(buffer, [12, 1, 2, 3, 4, 5, 6, 7, 8, 0xee, 0xee, 0xee]);
    chunk::write_header(&mut buffer, -2);
    assert_eq!(
        &buffer[..9],
        &[12, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe]
    );
    assert_eq!(chunk::HEADER_LEN, 9);
    // "A source MUST NOT send a chunk longer than 150 ms, and SHOULD NOT send one shorter than 5 ms".
    const { assert!(chunk::FRAME_MS >= 5 && chunk::FRAME_MS <= 150) };
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_the_parsers(bytes in prop::collection::vec(any::<u8>(), 0..600)) {
        let _ = parse(&bytes);
        let _ = parse_handshake_payload(&bytes);
        let _ = within_depth(&bytes, 4);
    }

    #[test]
    fn arbitrary_json_never_panics_the_parsers(kind in "(server/(init|hello|activate|time|command|unpair|pair-finalize)|noise/handshake|group/update|pair/abort|x)", payload in "\\{(\"(server_id|version|data|name|activities|active_roles|pairing|method|source|command|client_transmitted|reason|group_id)\":(1|-1|\"a\"|true|null|\\[\\]|\\[\"playback\"\\]|\\{\\}|1e99|\\{\"command\":\"start\"\\}),?){0,5}\\}") {
        let text = format!("{{\"type\":\"{kind}\",\"payload\":{payload}}}");
        let _ = parse(text.as_bytes());
    }
}

#[test]
fn escapes_in_strings_are_counted_and_half_a_surrogate_pair_is_not_a_name() {
    // 64 bytes once decoded: 30 two-byte letters and one four-byte emoji, all written as escapes.
    let name = format!("{}{}", "\\u00e9".repeat(30), "\\ud83d\\ude00");
    let hello =
        |name: &str| format!("{{\"type\":\"server/hello\",\"payload\":{{\"name\":\"{name}\"}}}}");
    assert_eq!(
        parse(hello(&name).as_bytes()),
        Ok(Server::Hello { flac: false })
    );
    assert_eq!(
        parse(hello(&format!("{name}a")).as_bytes()),
        Err(MessageError::Invalid)
    );
    assert_eq!(
        parse(hello("\\ud83d").as_bytes()),
        Err(MessageError::Invalid)
    );
    assert_eq!(
        parse(hello("\\ude00").as_bytes()),
        Err(MessageError::Invalid)
    );
    // In a member this client does not read, the same escape is only skipped.
    assert_eq!(
        parse(br#"{"type":"server/unpair","payload":{"later":"\ud83d"}}"#),
        Ok(Server::Unpair)
    );
    assert_eq!(
        parse(br#"{"type":"\ud83d","payload":{}}"#),
        Err(MessageError::Malformed)
    );
}
