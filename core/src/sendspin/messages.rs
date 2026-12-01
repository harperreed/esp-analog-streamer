// ABOUTME: The Sendspin JSON messages a source client sends and the ones it reads from a server, by the names the specification gives them.
// ABOUTME: Reads only what it needs: unknown fields and message types are ignored, nesting is bounded first, and a bad field in a known message is an error.

use std::borrow::Cow;
use std::fmt;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::json;

use super::pairing::PskCategory;
use super::{base64url, base64url_key};

/// messaging.md, `client/init`: "suite: '25519_ChaChaPoly_SHA256' | '25519_AESGCM_SHA256'".
/// This client picks the suite ESP-IDF's hardware AES serves.
pub const SUITE: &str = "25519_AESGCM_SHA256";
/// messaging.md: "version: integer (MUST be 1)".
pub const VERSION: u64 = 1;
/// messaging.md, `client/hello`: "source@v1 - captures audio from a local input and streams it to the server".
pub const SOURCE_ROLE: &str = "source@v1";
/// Friendly names and device strings: "MUST be at most 64 bytes in UTF-8".
pub const MAX_NAME_BYTES: usize = 64;
/// How deep a message may nest. The parser recurses once per level on the device's 8 KiB
/// stack, so the depth is checked before it runs. No message this client acts on nests deeper
/// than three; the deepest the specification defines for a server, `stream/start`, nests five.
pub const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageError {
    /// Not "a valid JSON object with a `type` string and a `payload` object".
    Malformed,
    /// A message this client knows, with a missing, mistyped or out-of-range field.
    Invalid,
}

/// messaging.md, `server/command` source object: "command: 'start' | 'stop'".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceCommand {
    Start,
    Stop,
}

/// What a `server/activate` declares, reduced to what a source client acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activate {
    /// `'playback'` is in `activities`.
    pub playback: bool,
    /// `'pairing'` is in `activities`.
    pub pairing: bool,
    /// Whether `active_roles` lists `source@v1`; `None` when the field is omitted, which keeps
    /// the roles of the previous activation.
    pub source: Option<bool>,
    /// `active_roles` is present and lists at least one role.
    pub has_roles: bool,
    /// `pairing.method` is `pairing_psk`, the one method this client offers.
    pub pairing_psk_method: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    Init {
        server_id: [u8; 32],
    },
    /// `server/error`, sent in place of `server/init`.
    Error,
    NoiseHandshake {
        data: Vec<u8>,
    },
    /// Whether `source@v1_support.supported_codecs` lists `flac`.
    Hello {
        flac: bool,
    },
    Activate(Activate),
    Time {
        client_transmitted: i64,
        server_received: i64,
        server_transmitted: i64,
    },
    /// The source object's command, when there is one this client knows.
    Command(Option<SourceCommand>),
    PairFinalize,
    PairAbort,
    /// A pairing message of the code-based flows, which this client never starts.
    PairOutOfSequence,
    Unpair,
    /// A well-formed message this client has no use for.
    Ignored,
}

/// Whether `bytes`, read as JSON text, nests objects and arrays at most `max` deep.
pub fn within_depth(bytes: &[u8], max: usize) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &byte in bytes {
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max {
                    return false;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// Accepts any JSON object and keeps nothing of it.
struct AnyObject;

impl<'de> Deserialize<'de> for AnyObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = AnyObject;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AnyObject, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(AnyObject)
            }
        }
        deserializer.deserialize_map(Object)
    }
}

/// A structure read from a JSON object only. serde's derived structures also accept an array of
/// their fields in order, which no Sendspin message is.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Object<T>, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        deserializer.deserialize_map(Fields(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[allow(dead_code)]
    payload: AnyObject,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct Typed<T> {
    payload: Object<T>,
}

#[derive(Deserialize)]
struct InitPayload {
    server_id: String,
    version: u64,
}

#[derive(Deserialize)]
struct HandshakePayload {
    data: String,
}

#[derive(Deserialize)]
struct SourceSupport {
    supported_codecs: Vec<String>,
}

#[derive(Deserialize)]
struct HelloPayload {
    name: String,
    #[serde(rename = "source@v1_support")]
    source_support: Option<Object<SourceSupport>>,
}

#[derive(Deserialize)]
struct PairingPayload {
    method: String,
}

#[derive(Deserialize)]
struct ActivatePayload {
    activities: Vec<String>,
    active_roles: Option<Vec<String>>,
    pairing: Option<Object<PairingPayload>>,
}

#[derive(Deserialize)]
struct TimePayload {
    client_transmitted: i64,
    server_received: i64,
    server_transmitted: i64,
}

#[derive(Deserialize)]
struct SourceCommandPayload {
    command: String,
}

#[derive(Deserialize)]
struct CommandPayload {
    source: Option<Object<SourceCommandPayload>>,
}

#[derive(Deserialize)]
struct GroupPayload {
    group_id: String,
}

#[derive(Deserialize)]
struct AbortPayload {
    #[allow(dead_code)]
    reason: String,
}

#[derive(Deserialize)]
struct Message1Payload {
    psk_id: String,
    psk_category: String,
}

fn payload<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, MessageError> {
    serde_json::from_str::<Object<Typed<T>>>(text)
        .map(|typed| typed.0.payload.0)
        .map_err(|_| MessageError::Invalid)
}

/// Reads one complete JSON message from a server.
pub fn parse(bytes: &[u8]) -> Result<Server, MessageError> {
    let text = std::str::from_utf8(bytes).map_err(|_| MessageError::Malformed)?;
    if !within_depth(bytes, MAX_DEPTH) {
        return Err(MessageError::Malformed);
    }
    let Object(envelope): Object<Envelope> =
        serde_json::from_str(text).map_err(|_| MessageError::Malformed)?;
    Ok(match &*envelope.kind {
        "server/init" => {
            let init: InitPayload = payload(text)?;
            if init.version != VERSION {
                return Err(MessageError::Invalid);
            }
            Server::Init {
                server_id: base64url_key(&init.server_id).ok_or(MessageError::Invalid)?,
            }
        }
        "server/error" => Server::Error,
        "noise/handshake" => {
            let handshake: HandshakePayload = payload(text)?;
            Server::NoiseHandshake {
                data: URL_SAFE_NO_PAD
                    .decode(handshake.data)
                    .map_err(|_| MessageError::Invalid)?,
            }
        }
        "server/hello" => {
            let hello: HelloPayload = payload(text)?;
            if hello.name.len() > MAX_NAME_BYTES {
                return Err(MessageError::Invalid);
            }
            // roles/source/v1.md: "A source MUST ignore codec identifiers it does not recognize."
            Server::Hello {
                flac: hello
                    .source_support
                    .is_some_and(|support| support.0.supported_codecs.iter().any(|c| c == "flac")),
            }
        }
        "server/activate" => {
            let activate: ActivatePayload = payload(text)?;
            let has = |activity: &str| activate.activities.iter().any(|a| a == activity);
            let pairing = has("pairing");
            // "pairing?: object - ... Required when 'pairing' is in activities".
            if pairing && activate.pairing.is_none() {
                return Err(MessageError::Invalid);
            }
            Server::Activate(Activate {
                playback: has("playback"),
                pairing,
                has_roles: activate
                    .active_roles
                    .as_ref()
                    .is_some_and(|roles| !roles.is_empty()),
                source: activate
                    .active_roles
                    .map(|roles| roles.iter().any(|role| role == SOURCE_ROLE)),
                pairing_psk_method: pairing
                    && activate
                        .pairing
                        .is_some_and(|pairing| pairing.0.method == "pairing_psk"),
            })
        }
        "server/time" => {
            let time: TimePayload = payload(text)?;
            Server::Time {
                client_transmitted: time.client_transmitted,
                server_received: time.server_received,
                server_transmitted: time.server_transmitted,
            }
        }
        "server/command" => {
            let command: CommandPayload = payload(text)?;
            Server::Command(command.source.and_then(|source| match &*source.0.command {
                "start" => Some(SourceCommand::Start),
                "stop" => Some(SourceCommand::Stop),
                _ => None,
            }))
        }
        "group/update" => {
            // "A value that is not 43 base64url characters is a protocol error: the client MUST
            // close the connection."
            let group: GroupPayload = payload(text)?;
            base64url_key(&group.group_id).ok_or(MessageError::Invalid)?;
            Server::Ignored
        }
        "server/pair-finalize" => Server::PairFinalize,
        "pair/abort" => {
            let _: AbortPayload = payload(text)?;
            Server::PairAbort
        }
        "server/pair-init" | "server/pair-auth" | "server/pair-confirm" => {
            Server::PairOutOfSequence
        }
        "server/unpair" => Server::Unpair,
        _ => Server::Ignored,
    })
}

/// Reads the payload of Noise message 1: the PSK the server will use, by identifier and category.
pub fn parse_handshake_payload(bytes: &[u8]) -> Result<([u8; 32], PskCategory), MessageError> {
    // Checked here because the parser does not check the text of a value it skips.
    let text = std::str::from_utf8(bytes).map_err(|_| MessageError::Malformed)?;
    if !within_depth(bytes, MAX_DEPTH) {
        return Err(MessageError::Malformed);
    }
    let Object(payload): Object<Message1Payload> =
        serde_json::from_str(text).map_err(|_| MessageError::Malformed)?;
    Ok((
        base64url_key(&payload.psk_id).ok_or(MessageError::Invalid)?,
        PskCategory::from_code(&payload.psk_category).ok_or(MessageError::Invalid)?,
    ))
}

/// What `client/hello` says about the device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelloInfo {
    pub name: String,
    pub product_name: String,
    pub manufacturer: String,
    pub software_version: String,
    /// "in lowercase colon-separated form (e.g., aa:bb:cc:dd:ee:ff)".
    pub mac_address: String,
}

/// The longest prefix of `text` that is at most 64 bytes and ends on a character boundary.
fn bounded(text: &str) -> &str {
    let mut end = text.len().min(MAX_NAME_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn message(kind: &str, payload: serde_json::Value) -> String {
    json!({"type": kind, "payload": payload}).to_string()
}

pub fn client_init(client_key: &[u8; 32]) -> String {
    message(
        "client/init",
        json!({"client_id": base64url(client_key), "version": VERSION, "suite": SUITE}),
    )
}

pub fn noise_handshake(noise_message: &[u8]) -> String {
    message("noise/handshake", json!({"data": base64url(noise_message)}))
}

/// messaging.md, `client/hello`. The source role defines no support object at this revision, and
/// the only pairing method offered is the Pairing PSK, with no `locations` hint.
pub fn client_hello(info: &HelloInfo, unpaired_access: bool) -> String {
    let mut device = serde_json::Map::new();
    for (key, value) in [
        ("product_name", &info.product_name),
        ("manufacturer", &info.manufacturer),
        ("software_version", &info.software_version),
        ("mac_address", &info.mac_address),
    ] {
        if !value.is_empty() {
            device.insert(key.to_owned(), bounded(value).into());
        }
    }
    message(
        "client/hello",
        json!({
            "name": bounded(&info.name),
            "device_info": device,
            "supported_roles": [SOURCE_ROLE],
            "supported_pair_methods": {"pairing_psk": {}},
            "unpaired_access": {"enabled": unpaired_access},
        }),
    )
}

pub fn client_time(client_transmitted: i64) -> String {
    message(
        "client/time",
        json!({"client_transmitted": client_transmitted}),
    )
}

/// roles/source/v1.md: "signal: 'present' | 'absent' - whether the source currently has input
/// audio to offer". This client is always `available`.
pub fn client_state(signal_present: bool) -> String {
    let signal = if signal_present { "present" } else { "absent" };
    message(
        "client/state",
        json!({"available": true, "source": {"signal": signal}}),
    )
}

/// roles/source/v1.md, `client-stream/start` source object, for FLAC: "`codec_header` is
/// required and carries the `fLaC` stream marker followed by the STREAMINFO metadata block."
pub fn client_stream_start(
    codec_header: &[u8],
    channels: u32,
    sample_rate: u32,
    bit_depth: u32,
) -> String {
    message(
        "client-stream/start",
        json!({"source": {
            "codec": "flac",
            "channels": channels,
            "sample_rate": sample_rate,
            "bit_depth": bit_depth,
            "codec_header": STANDARD.encode(codec_header),
        }}),
    )
}

/// "A client-stream/end that lists source or omits roles ends the current input stream."
pub fn client_stream_end() -> String {
    message("client-stream/end", json!({}))
}

/// messaging.md, `client/goodbye` reasons this client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goodbye {
    Shutdown,
    Restart,
    UserRequest,
    Unauthorized,
    PairingRequired,
    Unpaired,
}

pub fn client_goodbye(reason: Goodbye) -> String {
    let reason = match reason {
        Goodbye::Shutdown => "shutdown",
        Goodbye::Restart => "restart",
        Goodbye::UserRequest => "user_request",
        Goodbye::Unauthorized => "unauthorized",
        Goodbye::PairingRequired => "pairing_required",
        Goodbye::Unpaired => "unpaired",
    };
    message("client/goodbye", json!({"reason": reason}))
}

/// pairing.md, `client/pair-init`: "pairing_index - the number of pairing server/activate
/// messages received since the last Noise handshake".
pub fn pair_init(pairing_index: u32) -> String {
    message("client/pair-init", json!({"pairing_index": pairing_index}))
}

/// pairing.md, `client/pair-finalize`, Pairing PSK Flow: "long_term_psk: 43-character
/// base64url-encoded 32-byte long-term PSK (no padding)".
pub fn pair_finalize(long_term_psk: &[u8; 32]) -> String {
    message(
        "client/pair-finalize",
        json!({"long_term_psk": base64url(long_term_psk)}),
    )
}

/// pairing.md, `pair/abort` reasons this client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairAbort {
    AttemptTimeout,
    MethodNotSupported,
}

pub fn pair_abort(reason: PairAbort) -> String {
    let reason = match reason {
        PairAbort::AttemptTimeout => "attempt_timeout",
        PairAbort::MethodNotSupported => "method_not_supported",
    };
    message("pair/abort", json!({"reason": reason}))
}
