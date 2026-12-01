// ABOUTME: The Sendspin JSON messages a source client sends and the ones it reads from a server, by the names the specification gives them.
// ABOUTME: Reads only what it needs: unknown fields and message types are ignored, nesting is bounded first, and a bad field in a known message is an error.

use super::json::{write_string, Kind, Malformed, Reader, Text};
use super::pairing::PskCategory;
use super::{base64_standard, base64url, base64url_decode, base64url_key};

/// messaging.md, `client/init`: "suite: '25519_ChaChaPoly_SHA256' | '25519_AESGCM_SHA256'".
/// This client picks the suite ESP-IDF's hardware AES serves.
pub const SUITE: &str = "25519_AESGCM_SHA256";
/// messaging.md: "version: integer (MUST be 1)".
pub const VERSION: i64 = 1;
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

impl From<Malformed> for MessageError {
    fn from(_: Malformed) -> Self {
        // Raised while reading a field of a message whose text was already checked.
        Self::Invalid
    }
}

/// Finds the `type` string and the `payload` object of a message, and checks the whole text.
fn envelope<'a>(reader: &mut Reader<'a>) -> Result<(Text<'a>, (usize, usize)), Malformed> {
    let (mut kind, mut payload) = (None, None);
    let mut wrong = false;
    reader.object(&mut |reader, name| {
        if name.is("type") {
            wrong |= kind.is_some() || reader.kind()? != Kind::String;
            if wrong {
                return reader.skip();
            }
            let text = reader.string()?;
            wrong |= text.lone_surrogate;
            kind = Some(text);
            Ok(())
        } else {
            if name.is("payload") {
                wrong |= payload.is_some() || reader.kind()? != Kind::Object;
                payload = Some(reader.position());
            }
            reader.skip()
        }
    })?;
    reader.end()?;
    match (wrong, kind, payload) {
        (false, Some(kind), Some(payload)) => Ok((kind, payload)),
        _ => Err(Malformed),
    }
}

/// Stores a field's value, refusing a second one.
fn set<T>(slot: &mut Option<T>, value: T) -> Result<(), MessageError> {
    match slot.replace(value) {
        None => Ok(()),
        Some(_) => Err(MessageError::Invalid),
    }
}

/// Reads an object's members: `member` reads the values it knows and returns `false` for a
/// name it does not, whose value is then skipped. messaging.md: "Clients and servers MUST
/// ignore unrecognized payload fields".
fn members<'a>(
    reader: &mut Reader<'a>,
    member: &mut dyn FnMut(&mut Reader<'a>, Text<'a>) -> Result<bool, MessageError>,
) -> Result<(), MessageError> {
    let mut failed = None;
    reader
        .object(&mut |reader, name| {
            if failed.is_none() {
                match member(reader, name) {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(error) => {
                        failed = Some(error);
                        // The text is known to be well formed; nothing more is read from it.
                        return Err(Malformed);
                    }
                }
            }
            reader.skip()
        })
        .map_err(|_| failed.unwrap_or(MessageError::Invalid))
}

/// A string, or an error when the value is anything else.
fn string<'a>(reader: &mut Reader<'a>) -> Result<Text<'a>, MessageError> {
    if reader.kind()? != Kind::String {
        return Err(MessageError::Invalid);
    }
    Ok(reader.string()?)
}

fn integer(reader: &mut Reader<'_>) -> Result<i64, MessageError> {
    if reader.kind()? != Kind::Number {
        return Err(MessageError::Invalid);
    }
    reader.number()?.ok_or(MessageError::Invalid)
}

/// An array of strings; `each` sees every one.
fn strings<'a>(
    reader: &mut Reader<'a>,
    each: &mut dyn FnMut(Text<'a>),
) -> Result<(), MessageError> {
    if reader.kind()? != Kind::Array {
        return Err(MessageError::Invalid);
    }
    let mut wrong = false;
    reader.array(&mut |reader| {
        if reader.kind()? == Kind::String {
            each(reader.string()?);
            Ok(())
        } else {
            wrong = true;
            reader.skip()
        }
    })?;
    if wrong {
        Err(MessageError::Invalid)
    } else {
        Ok(())
    }
}

/// An optional member written as `null` reads as absent.
fn null(reader: &mut Reader<'_>) -> Result<bool, MessageError> {
    if reader.kind()? == Kind::Null {
        reader.skip()?;
        return Ok(true);
    }
    Ok(false)
}

/// An object member's value, or an error when the value is anything else.
fn object<'a>(
    reader: &mut Reader<'a>,
    member: &mut dyn FnMut(&mut Reader<'a>, Text<'a>) -> Result<bool, MessageError>,
) -> Result<(), MessageError> {
    if reader.kind()? != Kind::Object {
        return Err(MessageError::Invalid);
    }
    members(reader, member)
}

fn key(text: Text<'_>) -> Result<[u8; 32], MessageError> {
    text.plain()
        .and_then(base64url_key)
        .ok_or(MessageError::Invalid)
}

/// Reads one complete JSON message from a server.
pub fn parse(bytes: &[u8]) -> Result<Server, MessageError> {
    let text = std::str::from_utf8(bytes).map_err(|_| MessageError::Malformed)?;
    let mut reader = Reader::new(text, MAX_DEPTH);
    let (kind, payload) = envelope(&mut reader).map_err(|_| MessageError::Malformed)?;
    // The second pass reads the payload object alone, one level down.
    reader.rewind(payload);
    let reader = &mut reader;
    let Some(kind) = kind.plain() else {
        return Ok(Server::Ignored);
    };
    Ok(match kind {
        "server/init" => {
            let (mut server_id, mut version) = (None, None);
            members(reader, &mut |reader, name| {
                if name.is("server_id") {
                    set(&mut server_id, key(string(reader)?)?)?;
                } else if name.is("version") {
                    set(&mut version, integer(reader)?)?;
                } else {
                    return Ok(false);
                }
                Ok(true)
            })?;
            match (server_id, version) {
                (Some(server_id), Some(VERSION)) => Server::Init { server_id },
                _ => return Err(MessageError::Invalid),
            }
        }
        "server/error" => Server::Error,
        "noise/handshake" => {
            let mut data = None;
            members(reader, &mut |reader, name| {
                if !name.is("data") {
                    return Ok(false);
                }
                let decoded = string(reader)?.plain().and_then(base64url_decode);
                set(&mut data, decoded.ok_or(MessageError::Invalid)?)?;
                Ok(true)
            })?;
            Server::NoiseHandshake {
                data: data.ok_or(MessageError::Invalid)?,
            }
        }
        "server/hello" => {
            let (mut name_len, mut support) = (None, None);
            members(reader, &mut |reader, name| {
                if name.is("name") {
                    let text = string(reader)?;
                    if text.lone_surrogate {
                        return Err(MessageError::Invalid);
                    }
                    set(&mut name_len, text.decoded_len)?;
                } else if name.is("source@v1_support") {
                    if null(reader)? {
                        return Ok(true);
                    }
                    let mut codecs = None;
                    object(reader, &mut |reader, name| {
                        if !name.is("supported_codecs") {
                            return Ok(false);
                        }
                        // roles/source/v1.md: "A source MUST ignore codec identifiers it does
                        // not recognize."
                        let mut flac = false;
                        strings(reader, &mut |codec| flac |= codec.is("flac"))?;
                        set(&mut codecs, flac)?;
                        Ok(true)
                    })?;
                    set(&mut support, codecs.ok_or(MessageError::Invalid)?)?;
                } else {
                    return Ok(false);
                }
                Ok(true)
            })?;
            if name_len.is_none_or(|len| len > MAX_NAME_BYTES) {
                return Err(MessageError::Invalid);
            }
            Server::Hello {
                flac: support == Some(true),
            }
        }
        "server/activate" => {
            let (mut activities, mut roles, mut method) = (None, None, None);
            members(reader, &mut |reader, name| {
                if name.is("activities") {
                    let (mut playback, mut pairing) = (false, false);
                    strings(reader, &mut |activity| {
                        playback |= activity.is("playback");
                        pairing |= activity.is("pairing");
                    })?;
                    set(&mut activities, (playback, pairing))?;
                } else if name.is("active_roles") {
                    if null(reader)? {
                        return Ok(true);
                    }
                    let (mut source, mut any) = (false, false);
                    strings(reader, &mut |role| {
                        any = true;
                        source |= role.is(SOURCE_ROLE);
                    })?;
                    set(&mut roles, (source, any))?;
                } else if name.is("pairing") {
                    if null(reader)? {
                        return Ok(true);
                    }
                    let mut psk_method = None;
                    object(reader, &mut |reader, name| {
                        if !name.is("method") {
                            return Ok(false);
                        }
                        set(&mut psk_method, string(reader)?.is("pairing_psk"))?;
                        Ok(true)
                    })?;
                    set(&mut method, psk_method.ok_or(MessageError::Invalid)?)?;
                } else {
                    return Ok(false);
                }
                Ok(true)
            })?;
            let (playback, pairing) = activities.ok_or(MessageError::Invalid)?;
            // "pairing?: object - ... Required when 'pairing' is in activities".
            if pairing && method.is_none() {
                return Err(MessageError::Invalid);
            }
            Server::Activate(Activate {
                playback,
                pairing,
                source: roles.map(|(source, _)| source),
                has_roles: roles.is_some_and(|(_, any)| any),
                pairing_psk_method: pairing && method == Some(true),
            })
        }
        "server/time" => {
            let mut times = [None; 3];
            members(reader, &mut |reader, name| {
                let names = [
                    "client_transmitted",
                    "server_received",
                    "server_transmitted",
                ];
                let Some(index) = names.iter().position(|known| name.is(known)) else {
                    return Ok(false);
                };
                set(&mut times[index], integer(reader)?)?;
                Ok(true)
            })?;
            let [Some(client_transmitted), Some(server_received), Some(server_transmitted)] = times
            else {
                return Err(MessageError::Invalid);
            };
            Server::Time {
                client_transmitted,
                server_received,
                server_transmitted,
            }
        }
        "server/command" => {
            let mut source = None;
            members(reader, &mut |reader, name| {
                if !name.is("source") {
                    return Ok(false);
                }
                if null(reader)? {
                    return Ok(true);
                }
                let mut command = None;
                object(reader, &mut |reader, name| {
                    if !name.is("command") {
                        return Ok(false);
                    }
                    let text = string(reader)?;
                    let known = if text.is("start") {
                        Some(SourceCommand::Start)
                    } else if text.is("stop") {
                        Some(SourceCommand::Stop)
                    } else {
                        None
                    };
                    set(&mut command, known)?;
                    Ok(true)
                })?;
                set(&mut source, command.ok_or(MessageError::Invalid)?)?;
                Ok(true)
            })?;
            Server::Command(source.flatten())
        }
        "group/update" => {
            // "A value that is not 43 base64url characters is a protocol error: the client MUST
            // close the connection."
            let mut group = None;
            members(reader, &mut |reader, name| {
                if !name.is("group_id") {
                    return Ok(false);
                }
                set(&mut group, key(string(reader)?)?)?;
                Ok(true)
            })?;
            group.ok_or(MessageError::Invalid)?;
            Server::Ignored
        }
        "server/pair-finalize" => Server::PairFinalize,
        "pair/abort" => {
            let mut reason = None;
            members(reader, &mut |reader, name| {
                if !name.is("reason") {
                    return Ok(false);
                }
                set(&mut reason, string(reader)?)?;
                Ok(true)
            })?;
            reason.ok_or(MessageError::Invalid)?;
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
    let text = std::str::from_utf8(bytes).map_err(|_| MessageError::Malformed)?;
    // Checked whole first, so a payload that is not JSON is malformed whatever its fields say.
    let mut reader = Reader::new(text, MAX_DEPTH);
    if reader.kind() != Ok(Kind::Object) || reader.skip().is_err() || reader.end().is_err() {
        return Err(MessageError::Malformed);
    }
    let mut reader = Reader::new(text, MAX_DEPTH);
    let (mut id, mut category) = (None, None);
    members(&mut reader, &mut |reader, name| {
        if name.is("psk_id") {
            set(&mut id, key(string(reader)?)?)?;
        } else if name.is("psk_category") {
            let code = string(reader)?.plain().and_then(PskCategory::from_code);
            set(&mut category, code.ok_or(MessageError::Invalid)?)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    })?;
    match (id, category) {
        (Some(id), Some(category)) => Ok((id, category)),
        _ => Err(MessageError::Invalid),
    }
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

/// `{"type":"<kind>","payload":<payload>}`; `payload` is JSON text.
fn message(kind: &str, payload: &str) -> String {
    format!("{{\"type\":\"{kind}\",\"payload\":{payload}}}")
}

/// A JSON string for text that may hold any character.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    write_string(&mut out, text);
    out
}

pub fn client_init(client_key: &[u8; 32]) -> String {
    message(
        "client/init",
        &format!(
            "{{\"client_id\":\"{}\",\"version\":{VERSION},\"suite\":\"{SUITE}\"}}",
            base64url(client_key)
        ),
    )
}

pub fn noise_handshake(noise_message: &[u8]) -> String {
    message(
        "noise/handshake",
        &format!("{{\"data\":\"{}\"}}", base64url(noise_message)),
    )
}

/// messaging.md, `client/hello`. The source role defines no support object at this revision, and
/// the only pairing method offered is the Pairing PSK, with no `locations` hint.
pub fn client_hello(info: &HelloInfo, unpaired_access: bool) -> String {
    let mut device = String::new();
    for (key, value) in [
        ("product_name", &info.product_name),
        ("manufacturer", &info.manufacturer),
        ("software_version", &info.software_version),
        ("mac_address", &info.mac_address),
    ] {
        if !value.is_empty() {
            if !device.is_empty() {
                device.push(',');
            }
            device.push_str(&format!("\"{key}\":{}", quoted(bounded(value))));
        }
    }
    message(
        "client/hello",
        &format!(
            "{{\"name\":{},\"device_info\":{{{device}}},\"supported_roles\":[\"{SOURCE_ROLE}\"],\"supported_pair_methods\":{{\"pairing_psk\":{{}}}},\"unpaired_access\":{{\"enabled\":{unpaired_access}}}}}",
            quoted(bounded(&info.name))
        ),
    )
}

pub fn client_time(client_transmitted: i64) -> String {
    message(
        "client/time",
        &format!("{{\"client_transmitted\":{client_transmitted}}}"),
    )
}

/// roles/source/v1.md: "signal: 'present' | 'absent' - whether the source currently has input
/// audio to offer". This client is always `available`.
pub fn client_state(signal_present: bool) -> String {
    let signal = if signal_present { "present" } else { "absent" };
    message(
        "client/state",
        &format!("{{\"available\":true,\"source\":{{\"signal\":\"{signal}\"}}}}"),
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
        &format!(
            "{{\"source\":{{\"codec\":\"flac\",\"channels\":{channels},\"sample_rate\":{sample_rate},\"bit_depth\":{bit_depth},\"codec_header\":\"{}\"}}}}",
            base64_standard(codec_header)
        ),
    )
}

/// "A client-stream/end that lists source or omits roles ends the current input stream."
pub fn client_stream_end() -> String {
    message("client-stream/end", "{}")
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
    message("client/goodbye", &format!("{{\"reason\":\"{reason}\"}}"))
}

/// pairing.md, `client/pair-init`: "pairing_index - the number of pairing server/activate
/// messages received since the last Noise handshake".
pub fn pair_init(pairing_index: u32) -> String {
    message(
        "client/pair-init",
        &format!("{{\"pairing_index\":{pairing_index}}}"),
    )
}

/// pairing.md, `client/pair-finalize`, Pairing PSK Flow: "long_term_psk: 43-character
/// base64url-encoded 32-byte long-term PSK (no padding)".
pub fn pair_finalize(long_term_psk: &[u8; 32]) -> String {
    message(
        "client/pair-finalize",
        &format!("{{\"long_term_psk\":\"{}\"}}", base64url(long_term_psk)),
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
    message("pair/abort", &format!("{{\"reason\":\"{reason}\"}}"))
}
