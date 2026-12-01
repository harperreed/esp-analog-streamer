// ABOUTME: Linecast as a Sendspin `source@v1` client: Noise KKpsk2, WebSocket framing, messages, clock filter, pairing and the session.
// ABOUTME: Pure logic over a small primitives trait; the firmware supplies mbedTLS, sockets, storage and FLAC frames.

//! Written from the Sendspin specification at commit 05a5142
//! (<https://github.com/Sendspin/spec>: `connection.md`, `messaging.md`, `pairing.md`,
//! `roles/source/v1.md`) and checked against aiosendspin 11.0.0, the server library in Music
//! Assistant 2.10.14. Each constant and field name cites the document it comes from.

pub mod chunk;
pub mod crypto;
pub mod messages;
pub mod noise;
pub mod pairing;
pub mod session;
pub mod settings;
pub mod time_filter;
pub mod ws;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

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

/// Base64url without padding, the encoding of keys, identifiers and handshake bytes
/// (connection.md, "Identities": "base64url-encoded (no padding)").
pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Exactly 32 bytes from their 43-character base64url form; anything else is `None`.
pub fn base64url_key(text: &str) -> Option<[u8; 32]> {
    if text.len() != 43 {
        return None;
    }
    let mut key = [0u8; 32];
    // 43 characters decode to at most 32 bytes, so the slice cannot be too small.
    match URL_SAFE_NO_PAD.decode_slice(text, &mut key) {
        Ok(32) => Some(key),
        _ => None,
    }
}
