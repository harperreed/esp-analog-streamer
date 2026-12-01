// ABOUTME: Throwaway spike: a Sendspin handshake skeleton in Rust, to measure what the crates cost in flash.
// ABOUTME: Accepts one server on port 8928, runs Noise KKpsk2 as responder and sends client/hello; no audio.

use std::net::{TcpListener, TcpStream};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use esp_idf_svc::hal::cpu::Core;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{Message, WebSocket};

use crate::threads::ThreadSpec;

const PROBE_THREAD: ThreadSpec = ThreadSpec {
    name: c"sendspin-probe",
    core: Core::Core0,
    priority: 3,
    stack_bytes: 12 * 1024,
};

const NOISE_NAME: &str = "Noise_KKpsk2_25519_ChaChaPoly_SHA256";
/// connection.md "Pre-Shared Key": SHA-256("sendspin-sentinel-psk-v1").
const SENTINEL_LABEL: &[u8] = b"sendspin-sentinel-psk-v1";
const PSK_ID_LABEL: &[u8] = b"sendspin-psk-id-v1";
/// The binary message ID of a JSON body inside the Noise transport (messaging.md).
const MSG_TYPE_JSON: u8 = 0;

pub fn spawn() -> Result<()> {
    PROBE_THREAD.spawn(|| {
        if let Err(error) = serve() {
            log::error!("sendspin-probe: {error:#}");
        }
    })
}

fn serve() -> Result<()> {
    let params: snow::params::NoiseParams = NOISE_NAME.parse()?;
    // A real client persists this keypair in NVS: its public half is the client_id.
    let identity = snow::Builder::new(params.clone()).generate_keypair()?;
    let listener = TcpListener::bind(("0.0.0.0", 8928))?;
    loop {
        let (stream, peer) = listener.accept()?;
        log::info!("sendspin-probe: {peer} connected");
        if let Err(error) = session(stream, &params, &identity) {
            log::warn!("sendspin-probe: session ended: {error:#}");
        }
    }
}

fn session(
    stream: TcpStream,
    params: &snow::params::NoiseParams,
    identity: &snow::Keypair,
) -> Result<()> {
    // connection.md: the endpoint is /sendspin, and an upgrade carrying Origin is rejected.
    let check = |request: &Request, response: Response| {
        if request.uri().path() != "/sendspin" || request.headers().contains_key("origin") {
            let mut refused = ErrorResponse::new(None);
            *refused.status_mut() = tungstenite::http::StatusCode::FORBIDDEN;
            return Err(refused);
        }
        Ok(response)
    };
    let mut ws = tungstenite::accept_hdr(stream, check).map_err(|e| anyhow!("upgrade: {e}"))?;

    let client_init = json!({"type": "client/init", "payload": {
        "client_id": URL_SAFE_NO_PAD.encode(&identity.public),
        "version": 1,
        "suite": "25519_ChaChaPoly_SHA256",
    }})
    .to_string();
    ws.send(Message::text(client_init.clone()))?;

    let server_init_raw = read_text(&mut ws)?;
    let server_init: Value = serde_json::from_str(&server_init_raw)?;
    let server_key = decode_field(&server_init, "server_id")?;
    // The prologue is the exact bytes of client/init then server/init, as sent on the wire.
    let prologue = [client_init.as_bytes(), server_init_raw.as_bytes()].concat();

    let mut handshake = snow::Builder::new(params.clone())
        .local_private_key(&identity.private)?
        .remote_public_key(&server_key)?
        .prologue(&prologue)?
        .build_responder()?;

    let message_1: Value = serde_json::from_str(&read_text(&mut ws)?)?;
    let mut payload = [0u8; 512];
    let n = handshake.read_message(&decode_field(&message_1, "data")?, &mut payload)?;
    let offer: Value = serde_json::from_slice(&payload[..n])?;

    // No pairing records in the probe: only the Sentinel PSK can match, and a miss falls back to it.
    let sentinel: [u8; 32] = Sha256::digest(SENTINEL_LABEL).into();
    let sentinel_id =
        URL_SAFE_NO_PAD.encode(Sha256::digest([PSK_ID_LABEL, &sentinel[..]].concat()));
    if offer["psk_id"] != sentinel_id.as_str() {
        log::info!("sendspin-probe: unknown psk_id, using the Sentinel fallback");
    }
    handshake.set_psk(2, &sentinel)?;

    let mut out = [0u8; 512];
    let n = handshake.write_message(b"{}", &mut out)?;
    let reply =
        json!({"type": "noise/handshake", "payload": {"data": URL_SAFE_NO_PAD.encode(&out[..n])}});
    ws.send(Message::text(reply.to_string()))?;
    let mut transport = handshake.into_transport_mode()?;

    let server_hello = read_encrypted_json(&mut ws, &mut transport)?;
    log::info!("sendspin-probe: server {}", server_hello["payload"]["name"]);
    let client_hello = json!({"type": "client/hello", "payload": {
        "name": "Linecast probe",
        "supported_roles": ["source@v1"],
        "supported_pair_methods": {"pairing_psk": {}},
        "unpaired_access": {"enabled": true},
    }});
    send_encrypted_json(&mut ws, &mut transport, &client_hello)?;
    let activate = read_encrypted_json(&mut ws, &mut transport)?;
    log::info!("sendspin-probe: activate {}", activate["payload"]);
    Ok(())
}

fn read_text(ws: &mut WebSocket<TcpStream>) -> Result<String> {
    loop {
        match ws.read()? {
            Message::Text(text) => return Ok(text.as_str().to_owned()),
            Message::Ping(_) | Message::Pong(_) => {}
            other => bail!("expected a text frame, got {other:?}"),
        }
    }
}

fn decode_field(message: &Value, field: &str) -> Result<Vec<u8>> {
    let text = message["payload"][field]
        .as_str()
        .with_context(|| format!("missing {field}"))?;
    Ok(URL_SAFE_NO_PAD.decode(text)?)
}

fn read_encrypted_json(
    ws: &mut WebSocket<TcpStream>,
    transport: &mut snow::TransportState,
) -> Result<Value> {
    loop {
        match ws.read()? {
            Message::Binary(frame) => {
                let mut plain = vec![0u8; frame.len()];
                let n = transport.read_message(&frame, &mut plain)?;
                if n == 0 || plain[0] != MSG_TYPE_JSON {
                    bail!("expected a JSON body");
                }
                return Ok(serde_json::from_slice(&plain[1..n])?);
            }
            Message::Ping(_) | Message::Pong(_) => {}
            other => bail!("expected a binary frame, got {other:?}"),
        }
    }
}

fn send_encrypted_json(
    ws: &mut WebSocket<TcpStream>,
    transport: &mut snow::TransportState,
    message: &Value,
) -> Result<()> {
    let mut plain = vec![MSG_TYPE_JSON];
    serde_json::to_writer(&mut plain, message)?;
    let mut frame = vec![0u8; plain.len() + 16];
    let n = transport.write_message(&plain, &mut frame)?;
    frame.truncate(n);
    ws.send(Message::binary(frame))?;
    Ok(())
}
