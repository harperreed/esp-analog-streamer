// ABOUTME: Runs the Sendspin source session on this machine over a real localhost WebSocket, for the interoperability test.
// ABOUTME: scripts/sendspin-interop starts it and drives aiosendspin's server against it; it reports what happens as JSON lines.

//! The firmware's `sendspin.rs` does the same job with mbedTLS, lwIP and the FLAC ring. This
//! harness uses the host primitives and encodes a test tone, so the server library's own FLAC
//! decoder sees real frames. It binds to 127.0.0.1 only.
//!
//! Usage: `cargo run -p esp-shazam-core --example sendspin_host -- [--unpaired on|off]`
//!
//! Output, one JSON object per line: `listening` (port, client_id, pairing token), `status`
//! (whenever the session's status changes), `chunk`, `remember`, `forget`, `closed`.

#[path = "../tests/support/sendspin_host.rs"]
mod host;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use esp_shazam_core::sendspin::crypto::Crypto;
use esp_shazam_core::sendspin::messages::{Goodbye, HelloInfo};
use esp_shazam_core::sendspin::pairing::Store;
use esp_shazam_core::sendspin::session::{Action, Event, Session, Status};
use esp_shazam_core::sendspin::ws::{self, frame_header, Incoming, Opcode, Receiver};
use esp_shazam_core::sendspin::{base64url, chunk, MAX_INBOUND_MESSAGE_BYTES, PATH};
use esp_shazam_core::{flac, signal};
use host::HostCrypto;
use serde_json::json;

const FRAME_INTERVAL: Duration =
    Duration::from_micros(flac::BLOCK_FRAMES as u64 * 1_000_000 / flac::SAMPLE_RATE_HZ as u64);

fn main() {
    let mut unpaired = true;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next().as_deref()) {
            ("--unpaired", Some("on")) => unpaired = true,
            ("--unpaired", Some("off")) => unpaired = false,
            _ => {
                eprintln!("usage: sendspin_host [--unpaired on|off]");
                std::process::exit(2);
            }
        }
    }
    let c = HostCrypto::new();
    let mut store = Store::generate(&c).expect("random bytes");
    store.enabled = true;
    store.unpaired_access = unpaired;
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind 127.0.0.1");
    println!(
        "{}",
        json!({
            "event": "listening",
            "port": listener.local_addr().unwrap().port(),
            "client_id": base64url(&c.x25519_public(store.identity_private()).unwrap()),
            // A throwaway key made for this run; the firmware never prints its token.
            "token": store.token(&c).unwrap(),
        })
    );
    let origin = Instant::now();
    let tone = signal::chord_and_chirp_stereo_48k(flac::BLOCK_FRAMES * 8);
    loop {
        let (socket, _) = listener.accept().expect("accept");
        if let Err(error) = serve(socket, &c, &mut store, origin, &tone) {
            println!("{}", json!({"event": "error", "detail": error.to_string()}));
        }
        println!("{}", json!({"event": "closed"}));
    }
}

fn now_us(origin: Instant) -> u64 {
    // An arbitrary origin, as a device's uptime is.
    origin.elapsed().as_micros() as u64 + 3_600_000_000
}

fn send_frame(socket: &mut TcpStream, opcode: Opcode, payload: &[u8]) -> std::io::Result<()> {
    let (header, n) = frame_header(opcode, payload.len());
    socket.write_all(&header[..n])?;
    socket.write_all(payload)
}

/// RFC 6455 section 7.1.1: after sending Close, the server waits for the client's Close before
/// it drops the connection. Without the wait aiosendspin logs every goodbye as an abnormal
/// close (code 1006), because its own Close frame meets a socket that is already gone.
fn await_peer_close(socket: &mut TcpStream) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut scratch = [0u8; 256];
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    while Instant::now() < deadline {
        match socket.read(&mut scratch) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

fn serve(
    mut socket: TcpStream,
    c: &HostCrypto,
    store: &mut Store,
    origin: Instant,
    tone: &[i32],
) -> std::io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = vec![0u8; MAX_INBOUND_MESSAGE_BYTES + 14];
    let mut filled = 0;
    let head_end = loop {
        if let Some(end) = ws::head_end(&buffer[..filled]) {
            break end;
        }
        if filled == buffer.len() {
            return Err(ErrorKind::InvalidData.into());
        }
        match socket.read(&mut buffer[filled..])? {
            0 => return Err(ErrorKind::UnexpectedEof.into()),
            n => filled += n,
        }
    };
    match ws::upgrade(&buffer[..head_end], PATH) {
        Ok(response) => socket.write_all(response.as_bytes())?,
        Err(error) => {
            socket.write_all(ws::refusal(error.status()).as_bytes())?;
            println!("{}", json!({"event": "refused", "status": error.status()}));
            return Ok(());
        }
    }
    // Bytes that followed the request head belong to the first frame.
    buffer.copy_within(head_end..filled, 0);
    let mut receiver = Receiver::new();
    receiver.advance(filled - head_end);

    let info = HelloInfo {
        name: "Linecast host harness".into(),
        product_name: "Linecast".into(),
        manufacturer: "esp-shazam".into(),
        software_version: env!("CARGO_PKG_VERSION").into(),
        mac_address: String::new(),
    };
    let mut actions = Vec::new();
    let mut session = Session::start(c, now_us(origin), store.clone(), info, true, &mut actions);
    let mut reported: Option<Status> = None;
    let mut streaming = false;
    let mut encoder = flac::Encoder::new();
    let (mut block, mut chunks) = (0u32, 0u64);
    let mut next_frame = Instant::now();
    let mut frame = Vec::with_capacity(flac::MAX_FRAME_BYTES);
    let mut out = vec![0u8; chunk::HEADER_LEN + flac::MAX_FRAME_BYTES + 16];
    socket.set_read_timeout(Some(Duration::from_millis(5)))?;
    loop {
        for action in actions.drain(..) {
            match action {
                Action::SendText(text) => send_frame(&mut socket, Opcode::Text, text.as_bytes())?,
                Action::SendBinary(message) => send_frame(&mut socket, Opcode::Binary, &message)?,
                Action::OpenStream => {
                    streaming = true;
                    next_frame = Instant::now();
                }
                Action::CloseStream => streaming = false,
                Action::Remember { server_id, psk } => {
                    store.remember(&server_id, psk);
                    println!(
                        "{}",
                        json!({"event": "remember", "server_id": base64url(&server_id)})
                    );
                }
                Action::Forget { server_id } => {
                    store.forget(&server_id);
                    println!(
                        "{}",
                        json!({"event": "forget", "server_id": base64url(&server_id)})
                    );
                }
                Action::Close => {
                    send_frame(&mut socket, Opcode::Close, &1000u16.to_be_bytes())?;
                    await_peer_close(&mut socket);
                    return Ok(());
                }
            }
        }
        if streaming && !session.status().streaming {
            // The answer to OpenStream: this harness always has frames.
            session.handle(c, now_us(origin), Event::StreamOpened, &mut actions);
            continue;
        }
        let status = session.status();
        if reported != Some(status) {
            reported = Some(status);
            println!(
                "{}",
                json!({
                    "event": "status", "phase": format!("{:?}", status.phase), "paired": status.paired,
                    "playback": status.playback, "source_active": status.source_active,
                    "streaming": status.streaming, "synced": status.synced,
                })
            );
        }
        if status.streaming && Instant::now() >= next_frame {
            next_frame += FRAME_INTERVAL;
            let capture_us = now_us(origin) - FRAME_INTERVAL.as_micros() as u64;
            let start = (block as usize % 8) * flac::BLOCK_FRAMES * 2;
            encoder.push(&tone[start..start + flac::BLOCK_FRAMES * 2]);
            frame.clear();
            encoder.encode_block(block, &mut frame);
            block += 1;
            out[chunk::HEADER_LEN..chunk::HEADER_LEN + frame.len()].copy_from_slice(&frame);
            if let Some(n) = session.seal_chunk(c, capture_us, &mut out, frame.len()) {
                send_frame(&mut socket, Opcode::Binary, &out[..n])?;
                chunks += 1;
                println!(
                    "{}",
                    json!({"event": "chunk", "count": chunks, "bytes": frame.len()})
                );
            }
        }
        match socket.read(receiver.space(&mut buffer)) {
            Ok(0) => {
                session.handle(
                    c,
                    now_us(origin),
                    Event::Shutdown(Goodbye::Shutdown),
                    &mut actions,
                );
                return Ok(());
            }
            Ok(n) => receiver.advance(n),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(error) => return Err(error),
        }
        let now = now_us(origin);
        loop {
            match receiver.next(&mut buffer) {
                Ok(Some(Incoming::Text(range))) => {
                    session.handle(c, now, Event::Text(&buffer[range]), &mut actions);
                }
                Ok(Some(Incoming::Binary(range))) => {
                    session.handle(c, now, Event::Binary(&mut buffer[range]), &mut actions);
                }
                Ok(Some(Incoming::Ping(range))) => {
                    let payload = buffer[range].to_vec();
                    send_frame(&mut socket, Opcode::Pong, &payload)?;
                    session.handle(c, now, Event::Alive, &mut actions);
                }
                Ok(Some(Incoming::Pong)) => session.handle(c, now, Event::Alive, &mut actions),
                Ok(Some(Incoming::Close(_))) => {
                    send_frame(&mut socket, Opcode::Close, &1000u16.to_be_bytes())?;
                    return Ok(());
                }
                Ok(None) => break,
                Err(error) => {
                    println!(
                        "{}",
                        json!({"event": "error", "detail": format!("{error:?}")})
                    );
                    return Ok(());
                }
            }
        }
        session.handle(c, now, Event::Tick, &mut actions);
    }
}
