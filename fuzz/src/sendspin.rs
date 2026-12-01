// ABOUTME: Contracts for the Sendspin fuzz targets: WebSocket framing, server JSON, the stored record and the session.
// ABOUTME: An independent whole-stream frame reading and a real Noise server (snow) judge the production code.

#[path = "../../core/tests/support/sendspin_host.rs"]
mod host;

use esp_shazam_core::sendspin::crypto::{Crypto, Secret};
use esp_shazam_core::sendspin::messages::{self, Goodbye, HelloInfo, MessageError, MAX_DEPTH};
use esp_shazam_core::sendspin::pairing::{self, Store};
use esp_shazam_core::sendspin::session::{Action, Event, Phase, Session};
use esp_shazam_core::sendspin::ws::{self, Incoming, WsError};
use esp_shazam_core::sendspin::{base64url, PATH};
use host::HostCrypto;

/// What a client's byte stream must decode to, with payloads unmasked and fragments joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsEvent {
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close(Option<u16>),
    /// The stream is refused here; nothing after it is read.
    Refused(WsError),
}

/// Reads the whole stream by index, as RFC 6455 section 5.2 lays a frame out, for a receiver
/// whose buffer holds `capacity` bytes: the message joined so far plus one whole frame. Stops
/// without an event at a frame the stream cuts short.
pub fn ws_events(stream: &[u8], capacity: usize) -> Vec<WsEvent> {
    let mut events = Vec::new();
    let mut message = Vec::new();
    let mut text = None;
    let mut at = 0;
    loop {
        let rest = &stream[at..];
        // A frame may take what the joined message leaves of the buffer.
        let room = capacity - message.len();
        let [first, second, ..] = rest else {
            return events;
        };
        let (fin, opcode, short) = (first & 0x80 != 0, first & 0x0f, second & 0x7f);
        let refusal = if first & 0x70 != 0 {
            Some(WsError::Reserved)
        } else if !matches!(opcode, 0 | 1 | 2 | 8 | 9 | 10) {
            Some(WsError::Opcode)
        } else if second & 0x80 == 0 {
            Some(WsError::Unmasked)
        } else if opcode >= 8 && (!fin || short > 125) {
            Some(WsError::Control)
        } else {
            None
        };
        if let Some(error) = refusal {
            events.push(WsEvent::Refused(error));
            return events;
        }
        let length_bytes = match short {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        // A length field the buffer cannot hold is refused once the buffer is full of it.
        let length_end = 2 + length_bytes;
        if room < length_end {
            if rest.len() >= room {
                events.push(WsEvent::Refused(WsError::TooLarge));
            }
            return events;
        }
        if rest.len() < length_end {
            return events;
        }
        let length = match length_bytes {
            2 => u64::from(u16::from_be_bytes([rest[2], rest[3]])),
            8 => u64::from_be_bytes(rest[2..10].try_into().unwrap()),
            _ => u64::from(short),
        };
        let shortest = match length_bytes {
            2 => length >= 126,
            8 => (65536..1 << 63).contains(&length),
            _ => true,
        };
        if !shortest {
            events.push(WsEvent::Refused(WsError::Length));
            return events;
        }
        let header_len = length_end + 4;
        if length > (room as u64).saturating_sub(header_len as u64) || header_len > room {
            events.push(WsEvent::Refused(WsError::TooLarge));
            return events;
        }
        if rest.len() < header_len {
            return events;
        }
        if matches!((opcode, text), (0, None) | (1 | 2, Some(_))) {
            events.push(WsEvent::Refused(WsError::Sequence));
            return events;
        }
        let frame_len = header_len + length as usize;
        if rest.len() < frame_len {
            return events;
        }
        let mask = &rest[length_end..header_len];
        let payload: Vec<u8> = rest[header_len..frame_len]
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ mask[index % 4])
            .collect();
        at += frame_len;
        match opcode {
            9 => events.push(WsEvent::Ping(payload)),
            10 => events.push(WsEvent::Pong),
            8 => match payload[..] {
                [] => events.push(WsEvent::Close(None)),
                [_] => {
                    events.push(WsEvent::Refused(WsError::Control));
                    return events;
                }
                [high, low, ..] => {
                    events.push(WsEvent::Close(Some(u16::from_be_bytes([high, low]))))
                }
            },
            _ => {
                if opcode != 0 {
                    text = Some(opcode == 1);
                }
                message.extend_from_slice(&payload);
                if fin {
                    let whole = std::mem::take(&mut message);
                    events.push(if text.take() == Some(true) {
                        WsEvent::Text(whole)
                    } else {
                        WsEvent::Binary(whole)
                    });
                }
            }
        }
    }
}

fn assert_upgrade_contract(head: &[u8]) {
    match ws::upgrade(head, PATH) {
        Ok(response) => {
            assert!(response.starts_with("HTTP/1.1 101 ") && response.ends_with("\r\n\r\n"))
        }
        Err(error) => {
            let status = error.status();
            assert!([400, 403, 404, 405].contains(&status));
            assert!(ws::refusal(status).starts_with(&format!("HTTP/1.1 {status} ")));
        }
    }
}

/// Bytes 0-1 choose the buffer's capacity (16..=4110), byte 2 the sizes of the pieces the rest
/// arrives in (0: as much as fits). The real receiver must report what [`ws_events`] reads,
/// whatever the pieces; every range must lie inside the buffer; and a receiver that asks for
/// more bytes must have room for one. The same bytes go to the upgrade judge.
pub fn assert_ws_contract(input: &[u8]) {
    let [low, high, pieces, stream @ ..] = input else {
        return;
    };
    let capacity = 16 + usize::from(u16::from_le_bytes([*low, *high])) % 4095;
    let mut buffer = vec![0u8; capacity];
    let mut receiver = ws::Receiver::new();
    let mut seen = Vec::new();
    let mut rest = stream;
    let mut state = u32::from(*pieces);
    'feed: loop {
        loop {
            let incoming = receiver.next(&mut buffer);
            let copy = |range: std::ops::Range<usize>| {
                buffer
                    .get(range)
                    .expect("a range outside the buffer")
                    .to_vec()
            };
            match incoming {
                Ok(Some(Incoming::Text(range))) => seen.push(WsEvent::Text(copy(range))),
                Ok(Some(Incoming::Binary(range))) => seen.push(WsEvent::Binary(copy(range))),
                Ok(Some(Incoming::Ping(range))) => seen.push(WsEvent::Ping(copy(range))),
                Ok(Some(Incoming::Pong)) => seen.push(WsEvent::Pong),
                Ok(Some(Incoming::Close(code))) => seen.push(WsEvent::Close(code)),
                Ok(None) => {
                    assert!(
                        !receiver.space(&mut buffer).is_empty(),
                        "the receiver waits for bytes it has no room for"
                    );
                    break;
                }
                Err(error) => {
                    seen.push(WsEvent::Refused(error));
                    break 'feed;
                }
            }
        }
        if rest.is_empty() {
            break;
        }
        let piece = if *pieces == 0 {
            usize::MAX
        } else {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            1 + (state >> 16) as usize % usize::from(*pieces)
        };
        let space = receiver.space(&mut buffer);
        let count = piece.min(space.len()).min(rest.len());
        space[..count].copy_from_slice(&rest[..count]);
        receiver.advance(count);
        rest = &rest[count..];
    }
    assert_eq!(seen, ws_events(stream, capacity));

    if let Some(end) = ws::head_end(stream) {
        assert!(end <= stream.len() && stream[..end].ends_with(b"\r\n\r\n"));
        assert_upgrade_contract(&stream[..end]);
    }
    assert_upgrade_contract(stream);
}

/// The server-message reader, the Noise message 1 payload reader and the depth guard take any
/// bytes; text also goes to the stored record's reader. Nesting past the limit is always
/// `Malformed`, reading is repeatable, and a record that reads writes back to an equal record.
pub fn assert_json_contract(input: &[u8]) {
    let shallow = messages::within_depth(input, MAX_DEPTH);
    assert!(messages::within_depth(input, usize::MAX));
    assert!(!shallow || messages::within_depth(input, MAX_DEPTH + 1));
    let parsed = messages::parse(input);
    assert_eq!(parsed, messages::parse(input));
    let payload = messages::parse_handshake_payload(input);
    assert_eq!(payload, messages::parse_handshake_payload(input));
    if !shallow {
        assert_eq!(parsed, Err(MessageError::Malformed));
        assert_eq!(payload, Err(MessageError::Malformed));
    }
    // The payload reader takes bytes, and serde_json does not check the text of a value it skips.
    let Ok(text) = std::str::from_utf8(input) else {
        assert_eq!(parsed, Err(MessageError::Malformed));
        return;
    };
    if let Ok(store) = Store::from_text(text) {
        let written = store.to_text();
        assert!(written.eq_ignore_ascii_case(text));
        assert_eq!(Store::from_text(&written), Ok(store));
    }
}

const NOISE_NAME: &str = "Noise_KKpsk2_25519_AESGCM_SHA256";
const SERVER_PRIVATE: [u8; 32] = [0x51; 32];
const SERVER_EPHEMERAL: [u8; 32] = [0x52; 32];
/// The long-term PSK of the pairing record a run may start with.
const RECORD_PSK: [u8; 32] = [0x77; 32];
const MAX_OPS: usize = 128;
/// Microseconds a tick may jump: around each of the session's timeouts.
const ADVANCES_US: [u64; 8] = [
    0,
    1_000,
    100_000,
    1_000_000,
    31_000_000,
    76_000_000,
    121_000_000,
    3_600_000_000,
];
/// Payloads of the messages a server sends once encrypted, by type.
const SERVER_MESSAGES: [(&str, &str); 20] = [
    (
        "server/hello",
        r#"{"name":"MA","source@v1_support":{"supported_codecs":["flac","pcm"]}}"#,
    ),
    ("server/hello", r#"{"name":"MA"}"#),
    ("server/activate", r#"{"activities":[]}"#),
    (
        "server/activate",
        r#"{"activities":["playback"],"active_roles":["source@v1"]}"#,
    ),
    ("server/activate", r#"{"activities":["playback"]}"#),
    (
        "server/activate",
        r#"{"activities":["pairing"],"pairing":{"method":"pairing_psk"}}"#,
    ),
    (
        "server/activate",
        r#"{"activities":["pairing","playback"],"active_roles":["source@v1"],"pairing":{"method":"pairing_psk"}}"#,
    ),
    (
        "server/activate",
        r#"{"activities":["pairing"],"pairing":{"method":"code"}}"#,
    ),
    ("server/command", r#"{"source":{"command":"start"}}"#),
    ("server/command", r#"{"source":{"command":"stop"}}"#),
    ("server/pair-finalize", "{}"),
    ("pair/abort", r#"{"reason":"user_cancelled"}"#),
    ("server/unpair", "{}"),
    ("server/pair-init", "{}"),
    ("noise/handshake", r#"{"data":"AAAA"}"#),
    (
        "group/update",
        r#"{"group_id":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#,
    ),
    ("server/activate", r#"{"activities":[],"active_roles":[]}"#),
    ("server/error", "{}"),
    ("server/unknown", "{}"),
    (
        "server/activate",
        r#"{"activities":["playback"],"active_roles":["player@v1"]}"#,
    ),
];

/// A Sendspin server around one real session: snow is its Noise side, as in core's session tests.
struct Rig {
    c: HostCrypto,
    session: Session,
    client_public: [u8; 32],
    pairing_psk: [u8; 32],
    /// The long-term PSK a re-handshake may name: the starting record's, then the last one paired.
    long_term_psk: [u8; 32],
    handshake: Option<snow::HandshakeState>,
    transport: Option<snow::TransportState>,
    hash: Vec<u8>,
    now: u64,
    closed: bool,
    /// The `client_transmitted` of a `client/time` not yet answered.
    time_request: Option<i64>,
    reached: Reached,
}

/// How far a run got, so tests can tell a served session from one refused at the door.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Reached {
    /// Noise handshakes the server completed, the first one included.
    pub handshakes: usize,
    /// Audio chunks the server decrypted.
    pub chunks: usize,
    /// Pairing records the session asked to store.
    pub records: usize,
}

impl Rig {
    /// Checks what the session asked for and plays the server's part in it.
    fn read(&mut self, actions: Vec<Action>) {
        for action in actions {
            assert!(!self.closed, "an action followed Close: {action:?}");
            match action {
                Action::SendText(text) => {
                    let message = messages::parse(text.as_bytes()).expect("a typed JSON object");
                    self.finish(message);
                }
                Action::SendBinary(message) => {
                    let mut plain = vec![0u8; message.len()];
                    let length = self
                        .transport
                        .as_mut()
                        .expect("a binary message before the handshake")
                        .read_message(&message, &mut plain)
                        .expect("the server could not decrypt a client message");
                    assert_eq!(plain[0], 0, "a JSON body has type byte 0");
                    let body = &plain[1..length];
                    let message = messages::parse(body).expect("a typed JSON object");
                    if let Some(time) = client_transmitted(body) {
                        self.time_request = Some(time);
                    }
                    self.finish(message);
                }
                Action::Remember { psk, .. } => {
                    self.long_term_psk = *psk.bytes();
                    self.reached.records += 1;
                }
                Action::Close => self.closed = true,
                Action::OpenStream | Action::CloseStream | Action::Forget { .. } => {}
            }
        }
        assert_eq!(
            self.session.status().phase == Phase::Closed,
            self.closed,
            "a session is closed exactly when it said Close"
        );
    }

    /// Verifies the client's Noise message 2, when `message` is one, and takes the new keys.
    fn finish(&mut self, message: messages::Server) {
        let messages::Server::NoiseHandshake { data } = message else {
            return;
        };
        let mut noise = self
            .handshake
            .take()
            .expect("a Noise message nobody asked for");
        let mut plain = [0u8; 16];
        let length = noise
            .read_message(&data, &mut plain)
            .expect("message 2 did not verify");
        assert_eq!(&plain[..length], b"{}");
        self.hash = noise.get_handshake_hash().to_vec();
        self.transport = Some(noise.into_transport_mode().unwrap());
        self.reached.handshakes += 1;
    }

    fn event(&mut self, event: Event<'_>) {
        let mut actions = Vec::new();
        self.session.handle(&self.c, self.now, event, &mut actions);
        self.read(actions);
    }

    /// Noise message 1 over `prologue`, naming `psk` under `category`. The client answers under
    /// `answer`: the named PSK, or the Sentinel when it holds no such long-term PSK.
    fn message_1(
        &mut self,
        prologue: &[u8],
        psk: &[u8; 32],
        category: &str,
        answer: &[u8; 32],
    ) -> String {
        let mut noise = snow::Builder::new(NOISE_NAME.parse().unwrap())
            .local_private_key(&SERVER_PRIVATE)
            .unwrap()
            .remote_public_key(&self.client_public)
            .unwrap()
            .prologue(prologue)
            .unwrap()
            .psk(2, psk)
            .unwrap()
            .fixed_ephemeral_key_for_testing_only(&SERVER_EPHEMERAL)
            .build_initiator()
            .unwrap();
        let payload = format!(
            r#"{{"psk_id":"{}","psk_category":"{category}"}}"#,
            base64url(&pairing::psk_id(&self.c, psk))
        );
        let mut wire = [0u8; 512];
        let length = noise.write_message(payload.as_bytes(), &mut wire).unwrap();
        // KKpsk2 mixes the PSK in at the end of message 2, so message 1 does not depend on it.
        noise.set_psk(2, answer).unwrap();
        self.handshake = Some(noise);
        messages::noise_handshake(&wire[..length])
    }

    /// The PSK and category a handshake names: Sentinel, pairing or long-term.
    fn psk(&self, choice: u8) -> ([u8; 32], &'static str) {
        match choice % 3 {
            0 => (pairing::sentinel_psk(&self.c), "sn"),
            1 => (self.pairing_psk, "pr"),
            _ => (self.long_term_psk, "lt"),
        }
    }

    /// Sends `plain` as one Noise transport message, or as it is before there are keys.
    fn sealed(&mut self, plain: &[u8]) {
        let mut message = vec![0u8; plain.len() + 16];
        match self.transport.as_mut() {
            Some(transport) => {
                let length = transport.write_message(plain, &mut message).unwrap();
                message.truncate(length);
            }
            None => message.truncate(plain.len()),
        }
        self.event(Event::Binary(&mut message));
    }

    fn json(&mut self, kind: &str, payload: &str) {
        let plain = format!(r#" {{"type":"{kind}","payload":{payload}}}"#);
        let mut plain = plain.into_bytes();
        plain[0] = 0;
        self.sealed(&plain);
    }

    /// Answers `client/time` requests until the client stops asking, from a clock `offset_us` ahead.
    fn answer_times(&mut self, offset_us: i64) {
        for _ in 0..16 {
            let Some(request) = self.time_request.take() else {
                return;
            };
            self.now = self.now.saturating_add(400);
            let server = request.wrapping_add(offset_us);
            self.json(
                "server/time",
                &format!(
                    r#"{{"client_transmitted":{request},"server_received":{server},"server_transmitted":{server}}}"#
                ),
            );
        }
    }

    /// Seals one frame of `frame_len` bytes in a buffer of `buffer_len`.
    fn chunk(&mut self, frame_len: usize, buffer_len: usize) {
        let mut buffer = vec![0xA5u8; buffer_len];
        let sealed = self
            .session
            .seal_chunk(&self.c, self.now, &mut buffer, frame_len);
        let Some(length) = sealed else {
            // A sealing failure closes the session without an action.
            self.closed |= self.session.status().phase == Phase::Closed;
            return;
        };
        assert!(!self.closed, "a chunk was sealed after Close");
        assert!(length <= buffer.len(), "a chunk longer than its buffer");
        assert_eq!(length, 9 + frame_len + 16);
        let mut plain = vec![0u8; length];
        let read = self
            .transport
            .as_mut()
            .expect("a chunk before the handshake")
            .read_message(&buffer[..length], &mut plain)
            .expect("the server could not decrypt a chunk");
        assert_eq!((read, plain[0]), (9 + frame_len, 12));
        assert!(plain[9..read].iter().all(|&byte| byte == 0xA5));
        self.reached.chunks += 1;
    }
}

/// The `client_transmitted` of a `client/time` body.
fn client_transmitted(body: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(body).ok()?;
    if !text.contains(r#""client/time""#) {
        return None;
    }
    let key = r#""client_transmitted":"#;
    let digits = &text[text.find(key)? + key.len()..];
    let end = digits
        .find(|c: char| c != '-' && !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end].parse().ok()
}

/// Byte 0 sets the scene: bits 0-1 how far a real server takes the session first (nothing, the
/// Noise handshake, `server/hello`, activation with one clock burst), bits 2-3 the PSK it names,
/// bit 4 the signal, bit 5 unpaired access, bit 6 a stored pairing record. Then operations of an
/// opcode byte and an argument byte, some followed by that many bytes of data.
///
/// The session must never panic; say Close exactly when it closes and nothing after it; send
/// only messages the server can decrypt and read; and seal a chunk no longer than its buffer.
pub fn assert_session_contract(input: &[u8]) -> Reached {
    let mut bytes = input.iter().copied();
    let Some(scene) = bytes.next() else {
        return Reached::default();
    };
    let c = HostCrypto::new();
    // Fixed "random" bytes make a run repeat: the store's keys, then ephemeral keys and PSKs.
    let script: Vec<u8> = (0..16_384u32).map(|i| (i * 31 + 7) as u8).collect();
    c.script(&script);
    let mut store = Store::generate(&c).unwrap();
    store.enabled = true;
    store.unpaired_access = scene & 0x20 != 0;
    let server_public = c.x25519_public(&SERVER_PRIVATE).unwrap();
    if scene & 0x40 != 0 {
        store.remember(&server_public, Secret::new(RECORD_PSK));
    }
    let info = HelloInfo {
        name: "Linecast".into(),
        product_name: "Linecast".into(),
        manufacturer: "Harper Reed".into(),
        software_version: "0.0.0".into(),
        mac_address: "aa:bb:cc:dd:ee:ff".into(),
    };
    let mut actions = Vec::new();
    let now = 10_000_000;
    let session = Session::start(
        &c,
        now,
        store.clone(),
        info,
        scene & 0x10 != 0,
        &mut actions,
    );
    let client_init = match &actions[..] {
        [Action::SendText(init)] => init.clone(),
        other => panic!("the session opens with client/init alone: {other:?}"),
    };
    let mut rig = Rig {
        client_public: c.x25519_public(store.identity_private()).unwrap(),
        pairing_psk: *store.pairing_psk(),
        long_term_psk: RECORD_PSK,
        c,
        session,
        handshake: None,
        transport: None,
        hash: Vec::new(),
        now,
        closed: false,
        time_request: None,
        reached: Reached::default(),
    };
    rig.read(actions);

    let depth = scene & 3;
    if depth >= 1 {
        let server_init = format!(
            r#"{{"type":"server/init","payload":{{"server_id":"{}","version":1}}}}"#,
            base64url(&server_public)
        );
        rig.event(Event::Text(server_init.as_bytes()));
        let (psk, category) = rig.psk(scene >> 2 & 3);
        let prologue = format!("{client_init}{server_init}");
        // connection.md, "Sentinel Fallback": a first handshake naming a PSK the client lacks.
        let answer = if category == "lt" && scene & 0x40 == 0 {
            pairing::sentinel_psk(&rig.c)
        } else {
            psk
        };
        let message = rig.message_1(prologue.as_bytes(), &psk, category, &answer);
        rig.event(Event::Text(message.as_bytes()));
    }
    if depth >= 2 {
        let (kind, payload) = SERVER_MESSAGES[0];
        rig.json(kind, payload);
    }
    if depth >= 3 {
        let (kind, payload) = SERVER_MESSAGES[3];
        rig.json(kind, payload);
        rig.answer_times(1_000_000_000);
    }

    for _ in 0..MAX_OPS {
        let (Some(op), Some(arg)) = (bytes.next(), bytes.next()) else {
            break;
        };
        match op % 16 {
            0 => {
                let text: Vec<u8> = bytes.by_ref().take(usize::from(arg)).collect();
                rig.event(Event::Text(&text));
            }
            1 => {
                let mut message: Vec<u8> = bytes.by_ref().take(usize::from(arg)).collect();
                rig.event(Event::Binary(&mut message));
            }
            2 => {
                let plain: Vec<u8> = bytes.by_ref().take(usize::from(arg)).collect();
                rig.sealed(&plain);
            }
            3 => {
                let (kind, payload) = SERVER_MESSAGES[usize::from(arg) % SERVER_MESSAGES.len()];
                rig.json(kind, payload);
            }
            4 => {
                let advance = ADVANCES_US[usize::from(arg) % ADVANCES_US.len()];
                rig.now = rig.now.saturating_add(advance);
                rig.event(Event::Tick);
            }
            5 => rig.event(Event::Signal(arg & 1 != 0)),
            6 => rig.event(Event::StreamOpened),
            7 => rig.event(Event::StreamRefused),
            8 => rig.event(Event::StreamLost),
            9 => rig.event(Event::Settings {
                unpaired_access: arg & 1 != 0,
            }),
            10 => rig.event(Event::Shutdown(match arg % 6 {
                0 => Goodbye::Shutdown,
                1 => Goodbye::Restart,
                2 => Goodbye::UserRequest,
                3 => Goodbye::Unauthorized,
                4 => Goodbye::PairingRequired,
                _ => Goodbye::Unpaired,
            })),
            11 => rig.event(Event::Alive),
            12 => {
                // A re-handshake: message 1 travels as JSON inside the current channel.
                if rig.transport.is_some() {
                    let (psk, category) = rig.psk(arg);
                    let prologue = rig.hash.clone();
                    let message = rig.message_1(&prologue, &psk, category, &psk);
                    let mut plain = vec![0u8];
                    plain.extend_from_slice(message.as_bytes());
                    rig.sealed(&plain);
                }
            }
            13 => rig.answer_times(match arg % 3 {
                0 => 1_000_000_000,
                1 => 0,
                _ => -5_000_000,
            }),
            14 => {
                // A buffer that may be too short for the frame, its header and its tag.
                let buffer_len = usize::from(bytes.next().unwrap_or(0));
                rig.chunk(usize::from(arg), usize::from(arg) + buffer_len);
            }
            _ => rig.chunk(usize::from(arg), 9 + usize::from(arg) + 16),
        }
    }
    if !rig.closed {
        rig.event(Event::Shutdown(Goodbye::Shutdown));
        assert!(rig.closed, "a shutdown did not close the session");
    }
    rig.reached
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeds(target: &str, expected: usize, contract: fn(&[u8])) {
        let directory = format!("{}/corpus/{target}", env!("CARGO_MANIFEST_DIR"));
        let mut seeds = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            contract(&std::fs::read(entry.unwrap().path()).unwrap());
            seeds += 1;
        }
        assert_eq!(seeds, expected);
    }

    fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let mut frame = vec![first, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        frame
    }

    #[test]
    fn oracle_reads_fragments_controls_and_a_cut_frame() {
        let mut stream = frame(0x01, b"Hel");
        stream.extend(frame(0x89, b"hi"));
        stream.extend(frame(0x80, b"lo"));
        stream.extend(frame(0x8a, b""));
        stream.extend(frame(0x82, &[1, 2, 3]));
        stream.extend(frame(0x88, &[0x03, 0xe8]));
        stream.extend_from_slice(&frame(0x81, b"cut")[..8]);
        assert_eq!(
            ws_events(&stream, 4110),
            [
                WsEvent::Ping(b"hi".to_vec()),
                WsEvent::Text(b"Hello".to_vec()),
                WsEvent::Pong,
                WsEvent::Binary(vec![1, 2, 3]),
                WsEvent::Close(Some(1000)),
            ]
        );
        for pieces in [0, 1, 7] {
            let mut input = vec![0xfe, 0x0f, pieces];
            input.extend_from_slice(&stream);
            assert_ws_contract(&input);
        }
    }

    #[test]
    fn oracle_refuses_what_the_buffer_cannot_hold() {
        // Sixteen bytes hold a six-byte header and ten of payload, and no more.
        assert_eq!(
            ws_events(&frame(0x82, &[0; 10]), 16),
            [WsEvent::Binary(vec![0; 10])]
        );
        let refused = [WsEvent::Refused(WsError::TooLarge)];
        assert_eq!(ws_events(&frame(0x82, &[0; 11]), 16), refused);
        // A first fragment of ten bytes leaves six: too few for a 64-bit length.
        let mut stream = frame(0x02, &[0; 10]);
        stream.extend_from_slice(&[0x80, 0xff, 0, 0, 0, 0]);
        assert_eq!(ws_events(&stream, 16), refused);
        assert_eq!(
            ws_events(&frame(0x80, b""), 16),
            [WsEvent::Refused(WsError::Sequence)]
        );
    }

    #[test]
    fn every_committed_ws_seed_meets_the_contract() {
        seeds("sendspin_ws", 14, assert_ws_contract);
    }

    #[test]
    fn every_committed_json_seed_meets_the_contract() {
        seeds("sendspin_json", 14, assert_json_contract);
    }

    #[test]
    fn every_committed_session_seed_meets_the_contract() {
        seeds("sendspin_session", 14, |input| {
            assert_session_contract(input);
        });
    }

    #[test]
    fn a_served_session_streams_pairs_and_takes_new_keys() {
        // Active on the pairing PSK with unpaired access: start, open, a chunk, pairing and its
        // finalize, a re-handshake on the new record, activation, start, and a chunk under the new keys.
        let input = [
            0x37, 3, 8, 6, 0, 15, 40, 3, 5, 3, 10, 12, 2, 3, 3, 3, 8, 6, 0, 15, 8,
        ];
        assert_eq!(
            assert_session_contract(&input),
            Reached {
                handshakes: 2,
                chunks: 2,
                records: 1
            }
        );
    }

    #[test]
    fn a_session_with_no_server_reaches_nothing() {
        assert_eq!(
            assert_session_contract(&[0x10, 0, 5, b'h', b'e', b'l', b'l', b'o']),
            Reached::default()
        );
    }
}
