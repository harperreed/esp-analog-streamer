// ABOUTME: Holds the Sendspin crate's own JSON reader and base64 to serde_json and the base64 crate, input by input.
// ABOUTME: The device links neither library for this protocol, so these tests are what says the small replacements agree with them.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use esp_shazam_sendspin::messages::{parse, MessageError, MAX_DEPTH};
use esp_shazam_sendspin::{base64_standard, base64url, base64url_decode};
use proptest::prelude::*;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// What makes a message well formed, decided by serde_json: valid JSON, an object, exactly one
/// `type` that is a string and exactly one `payload` that is an object.
fn well_formed(bytes: &[u8]) -> bool {
    struct Envelope;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Kind {
        Text(#[allow(dead_code)] String),
        Other(#[allow(dead_code)] IgnoredAny),
    }
    struct Object;
    impl<'de> Deserialize<'de> for Object {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Object;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("an object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Object, A::Error> {
                    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                    Ok(Object)
                }
            }
            d.deserialize_map(V)
        }
    }
    impl<'de> Deserialize<'de> for Envelope {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Envelope;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a message")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Envelope, A::Error> {
                    let (mut kinds, mut payloads) = (0, 0);
                    while let Some(key) = map.next_key::<String>()? {
                        match key.as_str() {
                            "type" => {
                                kinds += 1;
                                if !matches!(map.next_value::<Kind>()?, Kind::Text(_)) {
                                    return Err(serde::de::Error::custom("type"));
                                }
                            }
                            "payload" => {
                                payloads += 1;
                                map.next_value::<Object>()?;
                            }
                            _ => {
                                map.next_value::<IgnoredAny>()?;
                            }
                        }
                    }
                    if kinds == 1 && payloads == 1 {
                        Ok(Envelope)
                    } else {
                        Err(serde::de::Error::custom("members"))
                    }
                }
            }
            d.deserialize_map(V)
        }
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    esp_shazam_sendspin::messages::within_depth(bytes, MAX_DEPTH)
        && serde_json::from_str::<Envelope>(text).is_ok()
}

fn agrees(bytes: &[u8]) -> Result<(), TestCaseError> {
    let malformed = parse(bytes) == Err(MessageError::Malformed);
    prop_assert_eq!(
        malformed,
        !well_formed(bytes),
        "{}",
        String::from_utf8_lossy(bytes)
    );
    Ok(())
}

/// JSON text, valid and nearly valid, built from the pieces a grammar mistake would show in.
fn value(depth: u32) -> BoxedStrategy<String> {
    let leaf = prop_oneof![
        Just("null".to_owned()),
        Just("true".to_owned()),
        Just("false".to_owned()),
        Just("nul".to_owned()),
        "-?(0|[1-9][0-9]{0,20})(\\.[0-9]{1,3})?([eE][-+]?[0-9]{1,3})?",
        "(-|01|1\\.|\\.5|1e|\\+1|0x1|--1|1e\\+)",
        "\"([ -!#-\\[\\]-~]|\\\\[\"\\\\/bfnrt]|\\\\u[0-9a-fA-F]{4}|é|😀){0,6}\"",
        "\"(\\\\x|\\\\u12|\\\\u12G4|\\x01|\\\\)\"",
    ]
    .boxed();
    if depth == 0 {
        return leaf;
    }
    let inner = value(depth - 1);
    let space = "[ \\t\\n\\r]{0,2}";
    prop_oneof![
        3 => leaf,
        2 => (prop::collection::vec(inner.clone(), 0..4), space, "(,|,,)?").prop_map(|(items, s, tail)| {
            format!("[{s}{}{tail}]", items.join(&format!("{s},{s}")))
        }),
        3 => (prop::collection::vec(("\"(type|payload|a|b)\"", inner), 0..4), space).prop_map(|(members, s)| {
            let members: Vec<String> = members.iter().map(|(k, v)| format!("{k}{s}:{s}{v}")).collect();
            format!("{{{s}{}{s}}}", members.join(","))
        }),
    ]
    .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]
    #[test]
    fn the_reader_and_serde_json_agree_on_what_is_a_message(text in value(3), prefix in "[ \\n]{0,1}", suffix in "( |x|\\}|,)?") {
        agrees(format!("{prefix}{text}{suffix}").as_bytes())?;
    }

    #[test]
    fn the_reader_and_serde_json_agree_on_typed_envelopes(payload in value(3), kind in value(0), extra in value(1), order in 0u8..6) {
        let members = [format!("\"type\":{kind}"), format!("\"payload\":{payload}"), format!("\"x\":{extra}")];
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]][order as usize];
        let text = format!("{{{},{},{}}}", members[orders[0]], members[orders[1]], members[orders[2]]);
        agrees(text.as_bytes())?;
    }

    #[test]
    fn the_reader_and_serde_json_agree_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..80)) {
        agrees(&bytes)?;
    }

    #[test]
    fn mutated_messages_agree(index in 0usize..200, byte in any::<u8>(), which in 0usize..4) {
        let messages = [
            r#"{"payload":{"activities":["playback"],"active_roles":["source@v1"]},"type":"server/activate"}"#,
            r#"{"type":"server/time","payload":{"client_transmitted":1,"server_received":-2,"server_transmitted":3e0}}"#,
            r#"{"type":"server/hello","payload":{"name":"Mé😀","source@v1_support":{"supported_codecs":["flac"]}}}"#,
            r#"{"type":"x","payload":{"a":[1,2.5,{"b":null}],"c":"\\\"\/\b\f\n\r\t"}}"#,
        ];
        let mut bytes = messages[which].as_bytes().to_vec();
        let at = index % bytes.len();
        bytes[at] = byte;
        agrees(&bytes)?;
    }

    #[test]
    fn base64_matches_the_base64_crate(bytes in prop::collection::vec(any::<u8>(), 0..100)) {
        prop_assert_eq!(base64url(&bytes), URL_SAFE_NO_PAD.encode(&bytes));
        prop_assert_eq!(base64_standard(&bytes), STANDARD.encode(&bytes));
        prop_assert_eq!(base64url_decode(&URL_SAFE_NO_PAD.encode(&bytes)), Some(bytes));
    }

    #[test]
    fn base64url_decoding_accepts_exactly_what_the_base64_crate_accepts(text in "[A-Za-z0-9_\\-]{0,12}[A-Za-z0-9_\\-=+/ ]{0,3}") {
        prop_assert_eq!(base64url_decode(&text), URL_SAFE_NO_PAD.decode(&text).ok());
    }
}

#[test]
fn duplicate_envelope_members_are_malformed() {
    for text in [
        r#"{"type":"x","type":"y","payload":{}}"#,
        r#"{"type":"x","payload":{},"payload":{}}"#,
    ] {
        assert_eq!(parse(text.as_bytes()), Err(MessageError::Malformed));
        assert!(!well_formed(text.as_bytes()));
    }
}
