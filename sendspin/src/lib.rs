// ABOUTME: Linecast as a Sendspin `source@v1` client: Noise KKpsk2, WebSocket framing, messages, clock filter, pairing and the session.
// ABOUTME: Pure logic over a small primitives trait; the firmware supplies mbedTLS, sockets, storage and FLAC frames.

//! Written from the Sendspin specification at commit 05a5142
//! (<https://github.com/Sendspin/spec>: `connection.md`, `messaging.md`, `pairing.md`,
//! `roles/source/v1.md`) and checked against aiosendspin 11.0.0, the server library in Music
//! Assistant 2.10.14. Each constant and field name cites the document it comes from.

pub mod chunk;
pub mod crypto;
mod json;
pub mod messages;
pub mod noise;
pub mod pairing;
pub mod session;
pub mod settings;
pub mod time_filter;
pub mod ws;

/// The port a client listens on (connection.md, "Server Initiated Connections": "recommended: `8928`").
pub const PORT: u16 = 8928;
/// The WebSocket endpoint (connection.md: TXT `path`, "recommended value: `/sendspin`").
pub const PATH: &str = "/sendspin";
/// The mDNS service a client advertises (connection.md: "Service type: `_sendspin._tcp.local.`").
pub const MDNS_SERVICE: &str = "_sendspin";
pub const MDNS_PROTOCOL: &str = "_tcp";

/// The longest WebSocket message a session accepts from a server, and so the most it buffers.
/// Every message this client acts on is under 1 KiB; messaging.md lets a receiver choose its limit.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 4096;
/// The receive buffer for [`ws::Receiver`]: the longest message, one frame header, and room for
/// a full control frame (125 bytes and its header) to arrive between a message's fragments.
pub const RECEIVE_BUFFER_BYTES: usize = MAX_INBOUND_MESSAGE_BYTES + 14 + 131;

const STANDARD_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let word = group.iter().enumerate().fold(0u32, |word, (index, &byte)| {
            word | u32::from(byte) << (16 - 8 * index)
        });
        for index in 0..4 {
            if index <= group.len() {
                text.push(char::from(
                    alphabet[(word >> (18 - 6 * index)) as usize & 63],
                ));
            } else if pad {
                text.push('=');
            }
        }
    }
    text
}

/// Base64url without padding, the encoding of keys, identifiers and handshake bytes
/// (connection.md, "Identities": "base64url-encoded (no padding)").
pub fn base64url(bytes: &[u8]) -> String {
    base64(bytes, URL_ALPHABET, false)
}

/// Standard base64 with padding (RFC 4648 section 4), for `codec_header` and the WebSocket accept.
pub fn base64_standard(bytes: &[u8]) -> String {
    base64(bytes, STANDARD_ALPHABET, true)
}

fn sextet(character: u8, alphabet: &[u8; 64]) -> Option<u32> {
    alphabet
        .iter()
        .position(|&known| known == character)
        .map(|value| value as u32)
}

/// Decodes canonical base64 in `alphabet` without padding: every character from the alphabet,
/// no length that leaves six stray bits, and no bits set that belong to no byte.
fn base64_decode(text: &[u8], alphabet: &[u8; 64]) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    for group in text.chunks(4) {
        let mut word = 0u32;
        for (index, &character) in group.iter().enumerate() {
            word |= sextet(character, alphabet)? << (18 - 6 * index);
        }
        let whole = group.len() * 6 / 8;
        if word & ((1 << (24 - 8 * whole)) - 1) != 0 {
            return None;
        }
        bytes.extend_from_slice(&word.to_be_bytes()[1..1 + whole]);
    }
    Some(bytes)
}

/// The bytes of unpadded base64url text; `None` for anything else.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    base64_decode(text.as_bytes(), URL_ALPHABET)
}

/// Exactly 32 bytes from their 43-character base64url form; anything else is `None`.
pub fn base64url_key(text: &str) -> Option<[u8; 32]> {
    if text.len() != 43 {
        return None;
    }
    base64url_decode(text)?.try_into().ok()
}
