// ABOUTME: Pins the Sendspin WebSocket endpoint's upgrade rules and its RFC 6455 frame decoder, with the RFC's own example bytes.
// ABOUTME: Builds every client frame with its own helper, and feeds arbitrary bytes in arbitrary pieces to show the decoder stays in bounds.

#[path = "support/host.rs"]
mod host;

use esp_shazam_sendspin::ws::{
    self, frame_header, Incoming, Opcode, Receiver, UpgradeError, WsError,
};
use proptest::prelude::*;

const REQUEST: &str = "GET /sendspin HTTP/1.1\r\nHost: linecast.local:8928\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";

fn hex(bytes: &[u8]) -> String {
    esp_shazam_core::hex_text::encode(bytes)
}

/// One masked client frame, with the shortest length encoding.
fn client_frame(fin: bool, opcode: u8, mask: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![u8::from(fin) << 7 | opcode];
    match payload.len() {
        len @ 0..=125 => frame.push(0x80 | len as u8),
        len @ 126..=65535 => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(
        payload
            .iter()
            .enumerate()
            .map(|(i, byte)| byte ^ mask[i % 4]),
    );
    frame
}

/// What the decoder reported, with the payload copied out.
#[derive(Debug, PartialEq, Eq, Clone)]
enum Seen {
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close(Option<u16>),
}

/// Feeds `stream` in pieces of `piece` bytes and collects everything reported.
fn decode(stream: &[u8], piece: usize, capacity: usize) -> (Vec<Seen>, Option<WsError>) {
    let mut buffer = vec![0u8; capacity];
    let mut receiver = Receiver::new();
    let mut seen = Vec::new();
    let mut fed = 0;
    loop {
        loop {
            match receiver.next(&mut buffer) {
                Ok(Some(incoming)) => seen.push(match incoming {
                    Incoming::Text(range) => Seen::Text(buffer[range].to_vec()),
                    Incoming::Binary(range) => Seen::Binary(buffer[range].to_vec()),
                    Incoming::Ping(range) => Seen::Ping(buffer[range].to_vec()),
                    Incoming::Pong => Seen::Pong,
                    Incoming::Close(code) => Seen::Close(code),
                }),
                Ok(None) => break,
                Err(error) => return (seen, Some(error)),
            }
        }
        if fed == stream.len() {
            return (seen, None);
        }
        let space = receiver.space(&mut buffer);
        assert!(
            !space.is_empty(),
            "the decoder asked for bytes with no room left"
        );
        let n = piece.min(space.len()).min(stream.len() - fed);
        space[..n].copy_from_slice(&stream[fed..fed + n]);
        receiver.advance(n);
        fed += n;
    }
}

#[test]
fn sha1_matches_the_published_vectors() {
    assert_eq!(
        hex(&host::sha1(b"")),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        hex(&host::sha1(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        hex(&host::sha1(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );
    // One block's worth of padding edge: 55, 56 and 64 bytes.
    assert_eq!(
        hex(&host::sha1(&[b'a'; 55])),
        "c1c8bbdc22796e28c0e15163d20899b65621d65a"
    );
    assert_eq!(
        hex(&host::sha1(&[b'a'; 56])),
        "c2db330f6083854c99d4b5bfb6e8f29f201be699"
    );
    assert_eq!(
        hex(&host::sha1(&[b'a'; 64])),
        "0098ba824b5c16427bd7a1122a5a442a25ec644d"
    );
}

#[test]
fn the_upgrade_answers_rfc_6455s_example_key() {
    let end = ws::head_end(REQUEST.as_bytes()).unwrap();
    assert_eq!(end, REQUEST.len());
    let response = ws::upgrade(&host::HostCrypto::new(), REQUEST.as_bytes(), "/sendspin").unwrap();
    assert_eq!(
        response,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n"
    );
    assert_eq!(ws::head_end(&REQUEST.as_bytes()[..REQUEST.len() - 1]), None);
}

#[test]
fn the_upgrade_takes_header_names_and_tokens_in_any_case_and_a_query() {
    let request = "GET /sendspin?x=1 HTTP/1.1\r\nhost: a\r\nUPGRADE: WebSocket\r\nconnection: keep-alive, upgrade\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-version: 13\r\nUser-Agent: Python/3.13 aiohttp/3.11\r\n\r\n";
    assert!(ws::upgrade(&host::HostCrypto::new(), request.as_bytes(), "/sendspin").is_ok());
}

#[test]
fn the_upgrade_refuses_an_origin_header_and_every_malformed_request() {
    let with = |line: &str| REQUEST.replacen("Host:", &format!("{line}\r\nHost:"), 1);
    let without = |name: &str| {
        REQUEST
            .split("\r\n")
            .filter(|line| !line.starts_with(name))
            .collect::<Vec<_>>()
            .join("\r\n")
    };
    let refused = |request: &str| {
        ws::upgrade(&host::HostCrypto::new(), request.as_bytes(), "/sendspin").unwrap_err()
    };
    // connection.md: "The client MUST reject a WebSocket upgrade request to its Sendspin endpoint that carries an Origin header."
    assert_eq!(
        refused(&with("Origin: http://evil.example")),
        UpgradeError::Origin
    );
    assert_eq!(refused(&with("origin:")), UpgradeError::Origin);
    assert_eq!(UpgradeError::Origin.status(), 403);
    assert_eq!(
        refused(&REQUEST.replace("/sendspin", "/other")),
        UpgradeError::Path
    );
    assert_eq!(
        refused(&REQUEST.replace("/sendspin", "/sendspin/x")),
        UpgradeError::Path
    );
    assert_eq!(UpgradeError::Path.status(), 404);
    assert_eq!(
        refused(&REQUEST.replace("GET", "POST")),
        UpgradeError::Method
    );
    assert_eq!(UpgradeError::Method.status(), 405);
    for name in [
        "Upgrade:",
        "Connection:",
        "Sec-WebSocket-Key:",
        "Sec-WebSocket-Version:",
    ] {
        assert_eq!(
            refused(&without(name)),
            UpgradeError::NotWebSocket,
            "{name}"
        );
    }
    assert_eq!(
        refused(&REQUEST.replace("13", "8")),
        UpgradeError::NotWebSocket
    );
    assert_eq!(
        refused(&REQUEST.replace("dGhlIHNhbXBsZSBub25jZQ==", "c2hvcnQ=")),
        UpgradeError::NotWebSocket
    );
    assert_eq!(
        refused(&REQUEST.replace("dGhlIHNhbXBsZSBub25jZQ==", "not base64 at all!!!!!!!")),
        UpgradeError::NotWebSocket
    );
    assert_eq!(UpgradeError::NotWebSocket.status(), 400);
    assert_eq!(refused("garbage\r\n\r\n"), UpgradeError::Malformed);
    assert_eq!(refused(&REQUEST[..40]), UpgradeError::Malformed);
    assert!(ws::refusal(403).starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(ws::refusal(403).ends_with("Connection: close\r\nContent-Length: 0\r\n\r\n"));
}

#[test]
fn rfc_6455s_masked_hello_decodes_and_server_frames_go_out_unmasked() {
    // RFC 6455 section 5.7: "A single-frame masked text message" containing "Hello".
    let frame = [
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    assert_eq!(
        decode(&frame, 3, 64),
        (vec![Seen::Text(b"Hello".to_vec())], None)
    );
    // The same section's unmasked form is what a server sends.
    let (header, n) = frame_header(Opcode::Text, 5);
    assert_eq!(&header[..n], &[0x81, 0x05]);
    let (header, n) = frame_header(Opcode::Binary, 126);
    assert_eq!(&header[..n], &[0x82, 126, 0, 126]);
    let (header, n) = frame_header(Opcode::Binary, 65536);
    assert_eq!(&header[..n], &[0x82, 127, 0, 0, 0, 0, 0, 1, 0, 0]);
    let (header, n) = frame_header(Opcode::Pong, 0);
    assert_eq!(&header[..n], &[0x8a, 0]);
}

#[test]
fn fragments_join_into_one_message_and_control_frames_may_come_between_them() {
    let mask = [1, 2, 3, 4];
    let mut stream = client_frame(false, 2, mask, b"Hel");
    stream.extend(client_frame(true, 9, mask, b"ping"));
    stream.extend(client_frame(false, 0, mask, b""));
    stream.extend(client_frame(true, 0, mask, b"lo"));
    stream.extend(client_frame(true, 10, mask, b""));
    stream.extend(client_frame(true, 1, mask, b"next"));
    stream.extend(client_frame(true, 8, mask, &[0x03, 0xe8]));
    for piece in [1, 2, 5, 1000] {
        assert_eq!(
            decode(&stream, piece, 64),
            (
                vec![
                    Seen::Ping(b"ping".to_vec()),
                    Seen::Binary(b"Hello".to_vec()),
                    Seen::Pong,
                    Seen::Text(b"next".to_vec()),
                    Seen::Close(Some(1000)),
                ],
                None
            ),
            "piece {piece}"
        );
    }
}

#[test]
fn every_length_encoding_decodes_and_a_message_fills_the_buffer_exactly() {
    for len in [0usize, 125, 126, 127, 65535, 65536, 70000] {
        let payload: Vec<u8> = (0..len).map(|i| i as u8).collect();
        let frame = client_frame(true, 2, [9, 8, 7, 6], &payload);
        // The frame's header and payload are in the buffer together before the payload moves down.
        let (seen, error) = decode(&frame, 4096, frame.len());
        assert_eq!(
            (seen, error),
            (vec![Seen::Binary(payload)], None),
            "len {len}"
        );
        let (seen, error) = decode(&frame, 4096, frame.len() - 1);
        assert_eq!(
            (seen, error),
            (vec![], Some(WsError::TooLarge)),
            "len {len}"
        );
    }
}

#[test]
fn protocol_violations_are_errors() {
    let mask = [0xaa, 0xbb, 0xcc, 0xdd];
    let error = |stream: &[u8]| decode(stream, 7, 256).1;
    // RFC 6455 section 5.1: a server closes on an unmasked client frame.
    assert_eq!(error(&[0x81, 0x01, b'x']), Some(WsError::Unmasked));
    for reserved in [0x40, 0x20, 0x10] {
        assert_eq!(
            error(&client_frame(true, 1 | reserved, mask, b"x")),
            Some(WsError::Reserved)
        );
    }
    for opcode in [3, 4, 5, 6, 7, 11, 12, 13, 14, 15] {
        assert_eq!(
            error(&client_frame(true, opcode, mask, b"")),
            Some(WsError::Opcode),
            "{opcode}"
        );
    }
    // Control frames: at most 125 bytes, never fragmented.
    assert_eq!(
        error(&client_frame(true, 9, mask, &[0; 126])),
        Some(WsError::Control)
    );
    assert_eq!(
        error(&client_frame(false, 9, mask, b"")),
        Some(WsError::Control)
    );
    // A close payload is empty or starts with a two-byte code.
    assert_eq!(
        error(&client_frame(true, 8, mask, &[3])),
        Some(WsError::Control)
    );
    assert_eq!(
        decode(&client_frame(true, 8, mask, b""), 9, 64).0,
        vec![Seen::Close(None)]
    );
    // Continuation with nothing to continue; a new message inside another.
    assert_eq!(
        error(&client_frame(true, 0, mask, b"x")),
        Some(WsError::Sequence)
    );
    let mut nested = client_frame(false, 1, mask, b"a");
    nested.extend(client_frame(true, 1, mask, b"b"));
    assert_eq!(error(&nested), Some(WsError::Sequence));
    // A 64-bit length with the top bit set, and lengths not in their shortest form.
    assert_eq!(
        error(&[0x82, 0xff, 0x80, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]),
        Some(WsError::Length)
    );
    assert_eq!(
        error(&[0x82, 0xfe, 0, 125, 1, 2, 3, 4]),
        Some(WsError::Length)
    );
    assert_eq!(
        error(&[0x82, 0xff, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 1, 2, 3, 4]),
        Some(WsError::Length)
    );
    // A length beyond the buffer is refused from the header alone, before any payload arrives.
    assert_eq!(
        error(&[0x82, 0xff, 0, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]),
        Some(WsError::TooLarge)
    );
    // Fragments that together exceed the buffer.
    let mut long = client_frame(false, 2, mask, &[0; 200]);
    long.extend(client_frame(true, 0, mask, &[0; 200]));
    assert_eq!(error(&long), Some(WsError::TooLarge));
    // A joined message that leaves no room for the next frame's header is refused, not waited on.
    let mut tight = client_frame(false, 2, mask, &[0; 58]);
    tight.extend([0x80, 0xff, 0, 0, 0, 0, 0, 1, 0, 0]);
    assert_eq!(decode(&tight, 7, 64).1, Some(WsError::TooLarge));
}

fn messages() -> impl Strategy<Value = Vec<(bool, Vec<Vec<u8>>, [u8; 4])>> {
    prop::collection::vec(
        (
            any::<bool>(),
            prop::collection::vec(prop::collection::vec(any::<u8>(), 0..300), 1..4),
            any::<[u8; 4]>(),
        ),
        1..6,
    )
}

proptest! {
    #[test]
    fn any_fragmentation_and_any_delivery_decode_to_the_same_messages(messages in messages(), piece in 1usize..700) {
        let mut stream = Vec::new();
        let mut expected = Vec::new();
        for (text, fragments, mask) in &messages {
            for (index, fragment) in fragments.iter().enumerate() {
                let opcode = if index > 0 { 0 } else if *text { 1 } else { 2 };
                stream.extend(client_frame(index + 1 == fragments.len(), opcode, *mask, fragment));
            }
            let whole = fragments.concat();
            expected.push(if *text { Seen::Text(whole) } else { Seen::Binary(whole) });
        }
        prop_assert_eq!(decode(&stream, piece, 1024), (expected, None));
    }

    #[test]
    fn arbitrary_bytes_never_panic_and_never_report_more_than_the_buffer_holds(bytes in prop::collection::vec(any::<u8>(), 0..600), piece in 1usize..64, capacity in 16usize..256) {
        let (seen, _) = decode(&bytes, piece, capacity);
        for item in seen {
            if let Seen::Text(payload) | Seen::Binary(payload) | Seen::Ping(payload) = item {
                prop_assert!(payload.len() <= capacity);
            }
        }
    }

    #[test]
    fn arbitrary_request_heads_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let _ = ws::head_end(&bytes);
        let _ = ws::upgrade(&host::HostCrypto::new(), &bytes, "/sendspin");
    }
}

#[test]
fn a_ping_fits_between_the_fragments_of_the_longest_message() {
    use esp_shazam_sendspin::{MAX_INBOUND_MESSAGE_BYTES, RECEIVE_BUFFER_BYTES};
    let mask = [5, 6, 7, 8];
    let body = vec![b'x'; MAX_INBOUND_MESSAGE_BYTES];
    let mut stream = client_frame(false, 2, mask, &body[..MAX_INBOUND_MESSAGE_BYTES - 10]);
    stream.extend(client_frame(true, 9, mask, &[b'p'; 125]));
    stream.extend(client_frame(
        true,
        0,
        mask,
        &body[MAX_INBOUND_MESSAGE_BYTES - 10..],
    ));
    for piece in [1, 97, 5000] {
        assert_eq!(
            decode(&stream, piece, RECEIVE_BUFFER_BYTES),
            (
                vec![Seen::Ping(vec![b'p'; 125]), Seen::Binary(body.clone())],
                None
            )
        );
    }
}
