// ABOUTME: The server side of RFC 6455 for the Sendspin endpoint: judges the upgrade request, decodes client frames, builds server frame headers.
// ABOUTME: Works in a buffer the caller owns, bounds every length before using it, and joins fragments into whole messages.

use std::ops::Range;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// RFC 6455 section 1.3: the value appended to the key before hashing.
const ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// A request head has at most this many header lines; aiohttp sends about eight.
const MAX_HEADERS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeError {
    /// Not a complete, parseable HTTP/1.1 request head.
    Malformed,
    Method,
    Path,
    /// connection.md: "The client MUST reject a WebSocket upgrade request to its Sendspin
    /// endpoint that carries an `Origin` header."
    Origin,
    /// A header the WebSocket handshake needs is missing or wrong.
    NotWebSocket,
}

impl UpgradeError {
    pub fn status(self) -> u16 {
        match self {
            Self::Malformed | Self::NotWebSocket => 400,
            Self::Method => 405,
            Self::Path => 404,
            Self::Origin => 403,
        }
    }
}

/// The index just past the blank line that ends a request head, when `bytes` holds one.
pub fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

/// A response that refuses the request and closes the connection.
pub fn refusal(status: u16) -> String {
    let reason = match status {
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
}

fn has_token(value: &[u8], token: &str) -> bool {
    value
        .split(|&byte| byte == b',')
        .any(|part| part.trim_ascii().eq_ignore_ascii_case(token.as_bytes()))
}

/// Judges a complete request head for the endpoint at `path` and returns the 101 response.
pub fn upgrade(head: &[u8], path: &str) -> Result<String, UpgradeError> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(UpgradeError::Malformed),
    }
    if request.method != Some("GET") {
        return Err(UpgradeError::Method);
    }
    let target = request.path.ok_or(UpgradeError::Malformed)?;
    if target.split('?').next() != Some(path) {
        return Err(UpgradeError::Path);
    }
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value)
    };
    if header("Origin").is_some() {
        return Err(UpgradeError::Origin);
    }
    let websocket = header("Upgrade").is_some_and(|value| has_token(value, "websocket"))
        && header("Connection").is_some_and(|value| has_token(value, "upgrade"))
        && header("Sec-WebSocket-Version").is_some_and(|value| value.trim_ascii() == b"13");
    let key = header("Sec-WebSocket-Key").map(<[u8]>::trim_ascii);
    // RFC 6455 section 4.1: the key is the base64 of 16 bytes, which is 24 characters.
    let mut nonce = [0u8; 18];
    let key = key.filter(|key| key.len() == 24 && STANDARD.decode_slice(key, &mut nonce) == Ok(16));
    let (true, Some(key)) = (websocket, key) else {
        return Err(UpgradeError::NotWebSocket);
    };
    let mut input = [0u8; 24 + ACCEPT_GUID.len()];
    input[..24].copy_from_slice(key);
    input[24..].copy_from_slice(ACCEPT_GUID);
    Ok(format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        STANDARD.encode(sha1(&input))
    ))
}

/// SHA-1 (FIPS 180-4), which RFC 6455 uses only to prove the server read the key. Not a
/// security primitive here, so it is plain Rust and not part of the `Crypto` trait.
pub fn sha1(message: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut block = [0u8; 64];
    let mut chunks = message.chunks_exact(64);
    for chunk in &mut chunks {
        block.copy_from_slice(chunk);
        sha1_block(&mut state, &block);
    }
    let rest = chunks.remainder();
    block = [0; 64];
    block[..rest.len()].copy_from_slice(rest);
    block[rest.len()] = 0x80;
    if rest.len() >= 56 {
        sha1_block(&mut state, &block);
        block = [0; 64];
    }
    block[56..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    sha1_block(&mut state, &block);
    let mut digest = [0u8; 20];
    for (out, word) in digest.chunks_exact_mut(4).zip(state) {
        out.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes(bytes.try_into().expect("four bytes"));
    }
    for t in 16..80 {
        w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (t, word) in w.iter().enumerate() {
        let (f, k) = match t / 20 {
            0 => ((b & c) | (!b & d), 0x5a827999),
            1 => (b ^ c ^ d, 0x6ed9eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(*word);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    for (value, add) in state.iter_mut().zip([a, b, c, d, e]) {
        *value = value.wrapping_add(add);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    Continuation = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

/// The header of one unmasked, unfragmented server frame, and how many of its bytes are used.
pub fn frame_header(opcode: Opcode, len: usize) -> ([u8; 10], usize) {
    let mut header = [0u8; 10];
    header[0] = 0x80 | opcode as u8;
    match len {
        0..=125 => {
            header[1] = len as u8;
            (header, 2)
        }
        126..=65535 => {
            header[1] = 126;
            header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
            (header, 4)
        }
        _ => {
            header[1] = 127;
            header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
            (header, 10)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsError {
    /// A reserved bit is set; no extension was negotiated.
    Reserved,
    /// An opcode RFC 6455 does not define.
    Opcode,
    /// RFC 6455 section 5.1: a client frame must be masked.
    Unmasked,
    /// A control frame that is fragmented, longer than 125 bytes, or a close with one byte.
    Control,
    /// A continuation with no message to continue, or a new message inside another.
    Sequence,
    /// A length with its top bit set, or not in its shortest form (section 5.2).
    Length,
    /// The message does not fit the buffer.
    TooLarge,
}

/// What a complete frame or message was. A range indexes the caller's buffer and holds until
/// the next call to [`Receiver::next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    Text(Range<usize>),
    Binary(Range<usize>),
    Ping(Range<usize>),
    Pong,
    Close(Option<u16>),
}

/// Decodes the client's byte stream in a buffer the caller owns. The buffer holds the message
/// being joined at its start, then the bytes not yet decoded; its length is the longest message
/// plus one frame header that fits.
#[derive(Debug, Default)]
pub struct Receiver {
    /// Bytes of the message joined so far, at the start of the buffer.
    message_len: usize,
    /// Text or binary, while a fragmented message is open.
    message_text: Option<bool>,
    /// The last call returned the joined message; the next one drops it.
    delivered: bool,
    /// The undecoded stream is `buffer[start..end]`.
    start: usize,
    end: usize,
}

struct Header {
    fin: bool,
    opcode: u8,
    mask: [u8; 4],
    header_len: usize,
    payload_len: usize,
}

impl Receiver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Where the caller puts the next bytes from the socket. Empty only when the buffer is
    /// full of a frame that [`Self::next`] is about to report or refuse.
    pub fn space<'a>(&self, buffer: &'a mut [u8]) -> &'a mut [u8] {
        let end = self.end.min(buffer.len());
        &mut buffer[end..]
    }

    /// Records that the caller wrote `n` bytes into [`Self::space`].
    pub fn advance(&mut self, n: usize) {
        self.end = self.end.saturating_add(n);
    }

    /// The next complete frame or message, `None` when more bytes are needed.
    pub fn next(&mut self, buffer: &mut [u8]) -> Result<Option<Incoming>, WsError> {
        // A caller that reports more bytes than the buffer holds gets a refusal, not a panic.
        if self.end > buffer.len() || self.start > self.end || self.message_len > self.start {
            return Err(WsError::TooLarge);
        }
        if self.delivered {
            self.delivered = false;
            self.message_len = 0;
            self.message_text = None;
        }
        loop {
            // Close the gap that a joined payload or a control frame left.
            if self.start > self.message_len {
                buffer.copy_within(self.start..self.end, self.message_len);
                self.end -= self.start - self.message_len;
                self.start = self.message_len;
            }
            let room = buffer.len() - self.start;
            let Some(header) = parse_header(&buffer[self.start..self.end], room)? else {
                // With the buffer full, no more bytes can arrive to complete this header.
                return if self.end == buffer.len() {
                    Err(WsError::TooLarge)
                } else {
                    Ok(None)
                };
            };
            let control = header.opcode >= 8;
            match (header.opcode, self.message_text) {
                (0, None) | (1 | 2, Some(_)) => return Err(WsError::Sequence),
                _ => {}
            }
            let frame_len = header.header_len + header.payload_len;
            if self.end - self.start < frame_len {
                return Ok(None);
            }
            let payload = self.start + header.header_len..self.start + frame_len;
            for (index, byte) in buffer[payload.clone()].iter_mut().enumerate() {
                *byte ^= header.mask[index % 4];
            }
            self.start += frame_len;
            if control {
                return Ok(Some(match header.opcode {
                    9 => Incoming::Ping(payload),
                    10 => Incoming::Pong,
                    _ => match &buffer[payload] {
                        [] => Incoming::Close(None),
                        [high, low, ..] => Incoming::Close(Some(u16::from_be_bytes([*high, *low]))),
                        [_] => return Err(WsError::Control),
                    },
                }));
            }
            if header.opcode != 0 {
                self.message_text = Some(header.opcode == 1);
            }
            buffer.copy_within(payload, self.message_len);
            self.message_len += header.payload_len;
            if header.fin {
                self.delivered = true;
                let message = 0..self.message_len;
                return Ok(Some(if self.message_text == Some(true) {
                    Incoming::Text(message)
                } else {
                    Incoming::Binary(message)
                }));
            }
        }
    }
}

/// `room` is how many bytes the frame may take in all. `None` when the header is incomplete.
fn parse_header(bytes: &[u8], room: usize) -> Result<Option<Header>, WsError> {
    let [first, second, rest @ ..] = bytes else {
        return Ok(None);
    };
    if first & 0x70 != 0 {
        return Err(WsError::Reserved);
    }
    let (fin, opcode) = (first & 0x80 != 0, first & 0x0f);
    if !matches!(opcode, 0 | 1 | 2 | 8 | 9 | 10) {
        return Err(WsError::Opcode);
    }
    if second & 0x80 == 0 {
        return Err(WsError::Unmasked);
    }
    let short = second & 0x7f;
    if opcode >= 8 && (!fin || short > 125) {
        return Err(WsError::Control);
    }
    let (length, length_bytes): (u64, usize) = match short {
        126 => match rest {
            [a, b, ..] => (u64::from(u16::from_be_bytes([*a, *b])), 2),
            _ => return Ok(None),
        },
        127 => match rest {
            [a, b, c, d, e, f, g, h, ..] => {
                (u64::from_be_bytes([*a, *b, *c, *d, *e, *f, *g, *h]), 8)
            }
            _ => return Ok(None),
        },
        short => (u64::from(short), 0),
    };
    let shortest = match length_bytes {
        2 => length >= 126,
        8 => length > 65535 && length >> 63 == 0,
        _ => true,
    };
    if !shortest {
        return Err(WsError::Length);
    }
    let header_len = 2 + length_bytes + 4;
    // Refused from the header alone: nothing this long is ever buffered.
    let payload_len = usize::try_from(length).map_err(|_| WsError::TooLarge)?;
    if header_len > room || payload_len > room - header_len {
        return Err(WsError::TooLarge);
    }
    let Some(mask) = rest.get(length_bytes..length_bytes + 4) else {
        return Ok(None);
    };
    Ok(Some(Header {
        fin,
        opcode,
        mask: mask.try_into().expect("four bytes"),
        header_len,
        payload_len,
    }))
}
