// ABOUTME: Drives the Sendspin source session as a server would, with the snow crate as the server's Noise side.
// ABOUTME: Covers the handshake, activation rules, clock bursts, state, start and stop, pairing, re-handshake, and every way to be closed.

#[path = "support/host.rs"]
mod host;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use esp_shazam_sendspin::crypto::{Crypto, Secret};
use esp_shazam_sendspin::messages::{Goodbye, HelloInfo};
use esp_shazam_sendspin::pairing::{self, Store};
use esp_shazam_sendspin::session::{Action, Event, Phase, Session};
use host::HostCrypto;
use proptest::prelude::*;
use serde_json::{json, Value};

const NAME: &str = "Noise_KKpsk2_25519_AESGCM_SHA256";
const SERVER_PRIVATE: [u8; 32] = [0x51; 32];
const SERVER_EPHEMERAL: [u8; 32] = [0x52; 32];
const SECOND: u64 = 1_000_000;

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What the client sent, as the server reads it.
#[derive(Debug, PartialEq)]
enum Sent {
    Text(Value),
    Json(Value),
    Open,
    CloseStream,
    Remember([u8; 32], [u8; 32]),
    Forget([u8; 32]),
    Close,
}

struct Rig {
    c: HostCrypto,
    session: Session,
    store: Store,
    server_public: [u8; 32],
    client_public: [u8; 32],
    client_init: String,
    server_init: String,
    handshake: Option<snow::HandshakeState>,
    transport: Option<snow::TransportState>,
    hash: Vec<u8>,
    now: u64,
}

fn info() -> HelloInfo {
    HelloInfo {
        name: "Linecast".into(),
        product_name: "Linecast".into(),
        manufacturer: "Harper Reed".into(),
        software_version: "0.1.0".into(),
        mac_address: "aa:bb:cc:dd:ee:ff".into(),
    }
}

impl Rig {
    fn new(prepare: impl FnOnce(&HostCrypto, &mut Store)) -> (Self, Vec<Sent>) {
        let c = HostCrypto::new();
        let mut store = Store::generate(&c).unwrap();
        store.enabled = true;
        prepare(&c, &mut store);
        let mut actions = Vec::new();
        let now = 10 * SECOND;
        let session = Session::start(&c, now, store.clone(), info(), true, &mut actions);
        let client_public = c.x25519_public(store.identity_private()).unwrap();
        let server_public = c.x25519_public(&SERVER_PRIVATE).unwrap();
        let mut rig = Self {
            c,
            session,
            store,
            server_public,
            client_public,
            client_init: String::new(),
            server_init: json!({"type": "server/init", "payload": {"server_id": b64(&server_public), "version": 1}}).to_string(),
            handshake: None,
            transport: None,
            hash: Vec::new(),
            now,
        };
        let [Action::SendText(init)] = &actions[..] else {
            panic!("the session opens with client/init alone: {actions:?}")
        };
        rig.client_init = init.clone();
        let sent = rig.read(actions);
        (rig, sent)
    }

    fn read(&mut self, actions: Vec<Action>) -> Vec<Sent> {
        actions
            .into_iter()
            .map(|action| match action {
                Action::SendText(text) => Sent::Text(serde_json::from_str(&text).unwrap()),
                Action::SendBinary(message) => {
                    let mut plain = vec![0u8; message.len()];
                    let n = self
                        .transport
                        .as_mut()
                        .expect("binary before the handshake")
                        .read_message(&message, &mut plain)
                        .expect("the server could not decrypt a client message");
                    assert_eq!(plain[0], 0, "a JSON body has type byte 0");
                    Sent::Json(serde_json::from_slice(&plain[1..n]).unwrap())
                }
                Action::OpenStream => Sent::Open,
                Action::CloseStream => Sent::CloseStream,
                Action::Remember { server_id, psk } => Sent::Remember(server_id, *psk.bytes()),
                Action::Forget { server_id } => Sent::Forget(server_id),
                Action::Close => Sent::Close,
            })
            .collect()
    }

    fn event(&mut self, event: Event<'_>) -> Vec<Sent> {
        let mut actions = Vec::new();
        self.session.handle(&self.c, self.now, event, &mut actions);
        self.read(actions)
    }

    fn text(&mut self, text: &str) -> Vec<Sent> {
        self.event(Event::Text(text.as_bytes()))
    }

    fn tick(&mut self, after: u64) -> Vec<Sent> {
        self.now += after;
        self.event(Event::Tick)
    }

    fn initiator(&self, prologue: &[u8], psk: &[u8; 32]) -> snow::HandshakeState {
        snow::Builder::new(NAME.parse().unwrap())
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
            .unwrap()
    }

    /// Noise message 1 naming `psk` under `category`, as a `noise/handshake` message.
    fn message_1(&mut self, prologue: &[u8], psk: &[u8; 32], category: &str) -> String {
        let mut noise = self.initiator(prologue, psk);
        let payload =
            json!({"psk_id": b64(&pairing::psk_id(&self.c, psk)), "psk_category": category})
                .to_string();
        let mut wire = [0u8; 512];
        let n = noise.write_message(payload.as_bytes(), &mut wire).unwrap();
        self.handshake = Some(noise);
        json!({"type": "noise/handshake", "payload": {"data": b64(&wire[..n])}}).to_string()
    }

    /// Verifies the client's Noise message 2 and switches the server to the new keys.
    fn finish(&mut self, reply: &Value) {
        assert_eq!(reply["type"], "noise/handshake");
        let message = URL_SAFE_NO_PAD
            .decode(reply["payload"]["data"].as_str().unwrap())
            .unwrap();
        let mut noise = self.handshake.take().unwrap();
        let mut plain = [0u8; 16];
        let n = noise
            .read_message(&message, &mut plain)
            .expect("message 2 did not verify");
        // messaging.md: "the empty object as the literal two bytes {} (not a zero-length Noise payload)".
        assert_eq!(&plain[..n], b"{}");
        self.hash = noise.get_handshake_hash().to_vec();
        self.transport = Some(noise.into_transport_mode().unwrap());
    }

    /// server/init, then the Noise handshake under `psk`.
    fn handshake(&mut self, psk: &[u8; 32], category: &str) {
        let server_init = self.server_init.clone();
        assert_eq!(self.text(&server_init), []);
        let prologue = format!("{}{}", self.client_init, self.server_init);
        let message = self.message_1(prologue.as_bytes(), psk, category);
        let sent = self.text(&message);
        let [Sent::Text(reply)] = &sent[..] else {
            panic!("expected Noise message 2 alone: {sent:?}")
        };
        let reply = reply.clone();
        self.finish(&reply);
    }

    fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let mut message = vec![0u8; plain.len() + 16];
        let n = self
            .transport
            .as_mut()
            .unwrap()
            .write_message(plain, &mut message)
            .unwrap();
        message.truncate(n);
        message
    }

    fn binary(&mut self, plain: &[u8]) -> Vec<Sent> {
        let mut message = self.seal(plain);
        self.event(Event::Binary(&mut message))
    }

    fn send(&mut self, kind: &str, payload: Value) -> Vec<Sent> {
        let mut plain = vec![0u8];
        plain.extend(
            json!({"type": kind, "payload": payload})
                .to_string()
                .bytes(),
        );
        self.binary(&plain)
    }

    fn hello(&mut self) -> Value {
        let sent = self.send(
            "server/hello",
            json!({"name": "MA", "source@v1_support": {"supported_codecs": ["flac", "pcm"]}}),
        );
        let [Sent::Json(hello)] = &sent[..] else {
            panic!("expected client/hello alone: {sent:?}")
        };
        assert_eq!(hello["type"], "client/hello");
        hello.clone()
    }

    fn activate(&mut self, activities: &[&str], roles: Option<&[&str]>) -> Vec<Sent> {
        let mut payload = json!({"activities": activities});
        if let Some(roles) = roles {
            payload["active_roles"] = json!(roles);
        }
        self.send("server/activate", payload)
    }

    /// Answers `client/time` requests until the burst ends; returns what else was sent.
    fn sync(&mut self, mut sent: Vec<Sent>) -> Vec<Sent> {
        let mut others = Vec::new();
        let mut requests = 0;
        loop {
            let mut next = Vec::new();
            for item in sent {
                match item {
                    Sent::Json(message) if message["type"] == "client/time" => {
                        requests += 1;
                        let t1 = message["payload"]["client_transmitted"].as_i64().unwrap();
                        assert_eq!(t1, self.now as i64);
                        self.now += 400;
                        // The server's clock is 1,000 s ahead.
                        let server = t1 + 1_000 * SECOND as i64 + 200;
                        next.extend(self.send("server/time", json!({"client_transmitted": t1, "server_received": server, "server_transmitted": server})));
                    }
                    other => others.push(other),
                }
            }
            if next.is_empty() {
                assert_eq!(requests, 8, "one burst is eight requests");
                return others;
            }
            sent = next;
        }
    }

    /// Handshake on the Sentinel, hello, activation with the source role, and one clock burst.
    fn active(prepare: impl FnOnce(&HostCrypto, &mut Store)) -> Self {
        let (mut rig, _) = Self::new(prepare);
        let sentinel = pairing::sentinel_psk(&rig.c);
        rig.handshake(&sentinel, "sn");
        rig.hello();
        let sent = rig.activate(&["playback"], Some(&["source@v1"]));
        let sent = rig.sync(sent);
        assert_eq!(
            sent,
            [Sent::Json(
                json!({"type": "client/state", "payload": {"available": true, "source": {"signal": "present"}}})
            )]
        );
        rig
    }

    fn start_stream(&mut self) {
        assert_eq!(
            self.send("server/command", json!({"source": {"command": "start"}})),
            [Sent::Open]
        );
        let sent = self.event(Event::StreamOpened);
        let [Sent::Json(start)] = &sent[..] else {
            panic!("expected client-stream/start alone: {sent:?}")
        };
        assert_eq!(start["type"], "client-stream/start");
    }

    fn chunk(&mut self, capture_us: u64, frame: &[u8]) -> Option<Vec<u8>> {
        let mut buffer = vec![0u8; 9 + frame.len() + 16];
        buffer[9..9 + frame.len()].copy_from_slice(frame);
        let n = self
            .session
            .seal_chunk(&self.c, capture_us, &mut buffer, frame.len())?;
        let mut plain = vec![0u8; n];
        let n = self
            .transport
            .as_mut()
            .unwrap()
            .read_message(&buffer[..n], &mut plain)
            .unwrap();
        plain.truncate(n);
        Some(plain)
    }
}

fn goodbye(reason: &str) -> Sent {
    Sent::Json(json!({"type": "client/goodbye", "payload": {"reason": reason}}))
}

fn stream_end() -> Sent {
    Sent::Json(json!({"type": "client-stream/end", "payload": {}}))
}

#[test]
fn a_whole_session_from_init_to_audio_and_stop() {
    let (mut rig, sent) = Rig::new(|_, _| {});
    assert_eq!(
        sent,
        [Sent::Text(json!({"type": "client/init", "payload": {
            "client_id": b64(&rig.client_public), "version": 1, "suite": "25519_AESGCM_SHA256",
        }}))]
    );
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    assert_eq!(rig.session.status().phase, Phase::Hello);
    let hello = rig.hello();
    assert_eq!(hello["payload"]["supported_roles"], json!(["source@v1"]));
    assert_eq!(
        hello["payload"]["unpaired_access"],
        json!({"enabled": true})
    );
    assert_eq!(
        hello["payload"]["supported_pair_methods"],
        json!({"pairing_psk": {}})
    );
    assert_eq!(rig.session.status().phase, Phase::Provisional);

    // messaging.md: "The client MUST NOT send other Sendspin messages until it receives that activation".
    assert_eq!(rig.tick(SECOND), []);
    let sent = rig.activate(&["playback"], Some(&["source@v1"]));
    assert_eq!(rig.session.status().phase, Phase::Active);
    // "MUST NOT send its initial client/state until its time filter's count is at least 1".
    assert!(
        matches!(&sent[..], [Sent::Json(time)] if time["type"] == "client/time"),
        "{sent:?}"
    );
    let sent = rig.sync(sent);
    assert_eq!(
        sent,
        [Sent::Json(
            json!({"type": "client/state", "payload": {"available": true, "source": {"signal": "present"}}})
        )]
    );
    assert!(rig.session.status().synced);

    // A signal change is reported once; repeating it is not.
    assert_eq!(
        rig.event(Event::Signal(false)),
        [Sent::Json(
            json!({"type": "client/state", "payload": {"available": true, "source": {"signal": "absent"}}})
        )]
    );
    assert_eq!(rig.event(Event::Signal(false)), []);

    // No audio before a start.
    assert_eq!(rig.chunk(rig.now, b"frame"), None);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
    assert_eq!(rig.chunk(rig.now, b"frame"), None);
    let sent = rig.event(Event::StreamOpened);
    let header = esp_shazam_core::flac::stream_header();
    assert_eq!(
        sent,
        [Sent::Json(
            json!({"type": "client-stream/start", "payload": {"source": {
                "codec": "flac", "channels": 2, "sample_rate": 48000, "bit_depth": 16,
                "codec_header": STANDARD.encode(header),
            }}})
        )]
    );
    assert!(rig.session.status().streaming);
    // The chunk carries the capture time on the server's clock: 1,000 s ahead.
    let capture = rig.now - 30_000;
    let plain = rig.chunk(capture, b"one flac frame").unwrap();
    assert_eq!(plain[0], 12);
    assert_eq!(
        i64::from_be_bytes(plain[1..9].try_into().unwrap()),
        capture as i64 + 1_000 * SECOND as i64
    );
    assert_eq!(&plain[9..], b"one flac frame");
    // A second start changes nothing; stop ends the stream.
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        []
    );
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "stop"}})),
        [Sent::CloseStream, stream_end()]
    );
    assert_eq!(rig.chunk(rig.now, b"frame"), None);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "stop"}})),
        []
    );
    assert_eq!(
        rig.event(Event::Shutdown(Goodbye::UserRequest)),
        [goodbye("user_request"), Sent::Close]
    );
    assert_eq!(rig.session.status().phase, Phase::Closed);
    assert_eq!(rig.tick(SECOND), []);
}

#[test]
fn the_clock_keeps_bursting_at_most_ten_seconds_apart() {
    let mut rig = Rig::active(|_, _| {});
    let mut starts = vec![];
    for _ in 0..400 {
        let sent = rig.tick(SECOND / 10);
        if !sent.is_empty() {
            starts.push(rig.now);
            assert_eq!(rig.sync(sent), []);
        }
    }
    assert!(starts.len() >= 5, "{starts:?}");
    assert!(
        starts
            .windows(2)
            .all(|pair| pair[1] - pair[0] <= 10 * SECOND),
        "{starts:?}"
    );
}

#[test]
fn a_start_is_ignored_without_the_role_or_without_playback() {
    // roles/source/v1.md: "A client MUST ignore start received while ... 'playback' is not in the connection's activities."
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(rig.activate(&[], None), []);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        []
    );
    assert_eq!(rig.activate(&["playback"], Some(&[])), []);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        []
    );
    // Reactivated, the source object is due again.
    assert_eq!(rig.activate(&["playback"], Some(&["source@v1"])).len(), 1);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
}

#[test]
fn removing_the_role_or_dropping_playback_ends_the_open_stream() {
    for (activities, roles) in [(&["playback"][..], Some(&[][..])), (&[][..], None)] {
        let mut rig = Rig::active(|_, _| {});
        rig.start_stream();
        assert_eq!(
            rig.activate(activities, roles),
            [Sent::CloseStream, stream_end()]
        );
        assert!(!rig.session.status().streaming);
        // "After reactivation, the client MUST NOT resume streaming until it receives a new start."
        rig.activate(&["playback"], Some(&["source@v1"]));
        assert_eq!(rig.chunk(rig.now, b"frame"), None);
    }
    // A start still waiting for the stream is cleared without an end.
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
    assert_eq!(rig.activate(&[], None), [Sent::CloseStream]);
    assert_eq!(rig.event(Event::StreamOpened), [Sent::CloseStream]);
}

#[test]
fn a_start_this_client_cannot_serve_is_declined() {
    // "A client MAY decline a pending start authorization: it ... sends client-stream/end without opening an input stream."
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
    assert_eq!(rig.event(Event::StreamRefused), [stream_end()]);
    // The stream going away later ends it the same way, once.
    rig.start_stream();
    assert_eq!(rig.event(Event::StreamLost), [stream_end()]);
    assert_eq!(rig.event(Event::StreamLost), []);

    // A server that does not list flac gets a decline at once.
    let (mut rig, _) = Rig::new(|_, _| {});
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    rig.send(
        "server/hello",
        json!({"name": "MA", "source@v1_support": {"supported_codecs": ["pcm"]}}),
    );
    let sent = rig.activate(&["playback"], Some(&["source@v1"]));
    rig.sync(sent);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [stream_end()]
    );
}

#[test]
fn an_unpaired_server_is_refused_playback_when_unpaired_access_is_off() {
    // messaging.md's worked example: Sentinel, unpaired access disabled, ['playback'] with a role.
    let (mut rig, _) = Rig::new(|_, store| store.unpaired_access = false);
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    assert_eq!(
        rig.hello()["payload"]["unpaired_access"],
        json!({"enabled": false})
    );
    assert_eq!(
        rig.activate(&["playback"], Some(&["source@v1"])),
        [goodbye("pairing_required"), Sent::Close]
    );

    // The same server may stay connected with nothing active.
    let (mut rig, _) = Rig::new(|_, store| store.unpaired_access = false);
    rig.handshake(&sentinel, "sn");
    rig.hello();
    let sent = rig.activate(&[], Some(&[]));
    assert!(matches!(&sent[..], [Sent::Json(time)] if time["type"] == "client/time"));
    assert_eq!(rig.session.status().phase, Phase::Active);
    // Roles without playback are still more than an unpaired session may have.
    assert_eq!(
        rig.activate(&[], Some(&["source@v1"])),
        [goodbye("pairing_required"), Sent::Close]
    );
}

fn paired(c: &HostCrypto, store: &mut Store) {
    store.unpaired_access = false;
    store.remember(
        &c.x25519_public(&SERVER_PRIVATE).unwrap(),
        Secret::new([0x77; 32]),
    );
}

#[test]
fn a_paired_server_plays_without_unpaired_access_and_may_not_declare_pairing() {
    let (mut rig, _) = Rig::new(paired);
    rig.handshake(&[0x77; 32], "lt");
    rig.hello();
    let sent = rig.activate(&["playback"], Some(&["source@v1"]));
    rig.sync(sent);
    assert!(rig.session.status().paired);
    rig.start_stream();
    // The long-term PSK allows `[]` or `['playback']` only.
    assert_eq!(
        rig.send(
            "server/activate",
            json!({"activities": ["pairing"], "pairing": {"method": "pairing_psk"}})
        ),
        [goodbye("unauthorized"), Sent::CloseStream, Sent::Close]
    );
}

#[test]
fn a_pairing_method_the_matched_psk_does_not_allow_is_aborted_and_the_connection_stays() {
    // Sentinel session asked for the Pairing PSK method, and for a method this client does not offer.
    let mut rig = Rig::active(|_, _| {});
    let abort =
        Sent::Json(json!({"type": "pair/abort", "payload": {"reason": "method_not_supported"}}));
    assert_eq!(
        rig.send(
            "server/activate",
            json!({"activities": ["pairing"], "pairing": {"method": "pairing_psk"}})
        ),
        [abort]
    );
    let abort =
        Sent::Json(json!({"type": "pair/abort", "payload": {"reason": "method_not_supported"}}));
    assert_eq!(rig.send("server/activate", json!({"activities": ["playback", "pairing"], "pairing": {"method": "static_pairing_code"}})), [abort]);
    // The rejected activations changed nothing.
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
}

#[test]
fn the_pairing_psk_flow_stores_a_record_and_the_re_handshake_moves_to_it() {
    let (mut rig, _) = Rig::new(|_, store| store.unpaired_access = false);
    let pairing_psk = *rig.store.pairing_psk();
    rig.handshake(&pairing_psk, "pr");
    rig.hello();
    // pairing.md: "the client MUST send client/pair-init followed immediately by client/pair-finalize".
    let sent = rig.send("server/activate", json!({"activities": ["pairing"], "active_roles": [], "pairing": {"method": "pairing_psk"}}));
    let [Sent::Json(init), Sent::Json(finalize), Sent::Json(time)] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(
        *init,
        json!({"type": "client/pair-init", "payload": {"pairing_index": 1}})
    );
    assert_eq!(finalize["type"], "client/pair-finalize");
    assert_eq!(time["type"], "client/time");
    let (finalize, time) = (finalize.clone(), time.clone());
    assert_eq!(rig.sync(vec![Sent::Json(time)]), []);
    let psk: [u8; 32] = URL_SAFE_NO_PAD
        .decode(finalize["payload"]["long_term_psk"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    assert_ne!(psk, pairing_psk);
    assert_ne!(psk, pairing::sentinel_psk(&rig.c));
    // "After receiving this message, the client persists its own record."
    assert_eq!(
        rig.send("server/pair-finalize", json!({})),
        [Sent::Remember(rig.server_public, psk)]
    );

    // The server re-handshakes to the new PSK inside the old channel.
    let old_hash = rig.hash.clone();
    let message = rig.message_1(&old_hash, &psk, "lt");
    let old_noise = rig.handshake.take().unwrap();
    let mut plain = vec![0u8];
    plain.extend(message.bytes());
    let sent = rig.binary(&plain);
    // Message 2 still travels under the old keys, as a JSON message.
    let [Sent::Json(reply)] = &sent[..] else {
        panic!("{sent:?}")
    };
    let reply = reply.clone();
    rig.handshake = Some(old_noise);
    rig.finish(&reply);
    assert_ne!(rig.hash, old_hash);
    // "The server MUST NOT start new application messages after sending Noise message 1, nor the client after receiving it".
    assert_eq!(rig.event(Event::Signal(false)), []);
    assert_eq!(rig.tick(3 * SECOND), []);
    // The first message under the new keys is server/activate; the held state follows it.
    let sent = rig.activate(&["playback"], Some(&["source@v1"]));
    assert!(rig.session.status().paired);
    let sent = rig.sync(sent);
    assert_eq!(
        sent,
        [Sent::Json(
            json!({"type": "client/state", "payload": {"available": true, "source": {"signal": "absent"}}})
        )]
    );
    rig.start_stream();
    assert!(rig.chunk(rig.now, b"frame").is_some());
}

#[test]
fn a_pairing_that_the_server_cancels_or_never_finishes_stores_nothing() {
    let prepare = |_: &HostCrypto, store: &mut Store| store.unpaired_access = false;
    let pairing = json!({"activities": ["pairing"], "active_roles": [], "pairing": {"method": "pairing_psk"}});
    // A cancelling server/activate: "it persists nothing and discards any received PSK".
    let (mut rig, _) = Rig::new(prepare);
    let pairing_psk = *rig.store.pairing_psk();
    rig.handshake(&pairing_psk, "pr");
    rig.hello();
    rig.send("server/activate", pairing.clone());
    rig.activate(&[], None);
    assert_eq!(rig.send("server/pair-finalize", json!({})), [Sent::Close]);

    // pair/abort from the server ends the attempt; a second attempt counts its own index.
    let (mut rig, _) = Rig::new(prepare);
    rig.handshake(&pairing_psk_of(&rig), "pr");
    rig.hello();
    rig.send("server/activate", pairing.clone());
    assert_eq!(
        rig.send("pair/abort", json!({"reason": "user_cancelled"})),
        []
    );
    let sent = rig.send("server/activate", pairing.clone());
    assert_eq!(
        sent[0],
        Sent::Json(json!({"type": "client/pair-init", "payload": {"pairing_index": 2}}))
    );

    // The attempt timeout: pair/abort attempt_timeout, then late pairing messages are discarded.
    let (mut rig, _) = Rig::new(prepare);
    rig.handshake(&pairing_psk_of(&rig), "pr");
    rig.hello();
    let sent = rig.send("server/activate", pairing);
    rig.sync(
        sent[2..]
            .iter()
            .map(|item| match item {
                Sent::Json(v) => Sent::Json(v.clone()),
                _ => unreachable!(),
            })
            .collect(),
    );
    let mut aborted = false;
    for _ in 0..130 {
        let sent = rig.tick(SECOND);
        let sent = rig.sync_any(sent);
        if !sent.is_empty() {
            assert_eq!(
                sent,
                [Sent::Json(
                    json!({"type": "pair/abort", "payload": {"reason": "attempt_timeout"}})
                )]
            );
            assert!(rig.now >= 10 * SECOND + 120 * SECOND);
            aborted = true;
            break;
        }
    }
    assert!(aborted);
    assert_eq!(rig.send("server/pair-finalize", json!({})), []);
}

fn pairing_psk_of(rig: &Rig) -> [u8; 32] {
    *rig.store.pairing_psk()
}

impl Rig {
    /// Like `sync`, for ticks that may or may not start a burst.
    fn sync_any(&mut self, sent: Vec<Sent>) -> Vec<Sent> {
        if sent
            .iter()
            .any(|item| matches!(item, Sent::Json(v) if v["type"] == "client/time"))
        {
            self.sync(sent)
        } else {
            sent
        }
    }
}

#[test]
fn a_psk_the_client_does_not_hold_falls_back_to_the_sentinel_once() {
    // connection.md, "Sentinel Fallback": "On a lookup miss in the initial handshake the client
    // completes the second handshake message with the Sentinel PSK instead of failing."
    let (mut rig, _) = Rig::new(|_, _| {});
    let server_init = rig.server_init.clone();
    rig.text(&server_init);
    let prologue = format!("{}{}", rig.client_init, rig.server_init);
    let message = rig.message_1(prologue.as_bytes(), &[0x99; 32], "lt");
    let sent = rig.text(&message);
    let [Sent::Text(reply)] = &sent[..] else {
        panic!("{sent:?}")
    };
    let reply = reply.clone();
    // The server replays message 1 on the same ephemeral with the Sentinel, as aiosendspin's
    // fork_at_message_2 does, and message 2 verifies there.
    let sentinel = pairing::sentinel_psk(&rig.c);
    let again = rig.message_1(prologue.as_bytes(), &sentinel, "sn");
    assert_ne!(
        again, message,
        "the payloads differ, the ephemeral does not"
    );
    let mut fork = rig.initiator(prologue.as_bytes(), &sentinel);
    let payload =
        json!({"psk_id": b64(&pairing::psk_id(&rig.c, &[0x99; 32])), "psk_category": "lt"})
            .to_string();
    fork.write_message(payload.as_bytes(), &mut [0u8; 512])
        .unwrap();
    rig.handshake = Some(fork);
    rig.finish(&reply);
    rig.hello();
    assert!(!rig.session.status().paired);

    // "The fallback applies only there: a miss during a re-handshake ... fail the handshake".
    let hash = rig.hash.clone();
    let message = rig.message_1(&hash, &[0x98; 32], "lt");
    let mut plain = vec![0u8];
    plain.extend(message.bytes());
    assert_eq!(rig.binary(&plain), [Sent::Close]);
}

#[test]
fn a_long_term_psk_bound_to_another_server_fails_the_handshake_silently() {
    let (mut rig, _) = Rig::new(|_, store| store.remember(&[0xee; 32], Secret::new([0x77; 32])));
    let server_init = rig.server_init.clone();
    rig.text(&server_init);
    let prologue = format!("{}{}", rig.client_init, rig.server_init);
    let message = rig.message_1(prologue.as_bytes(), &[0x77; 32], "lt");
    assert_eq!(rig.text(&message), [Sent::Close]);
}

#[test]
fn server_unpair_removes_the_record_on_a_paired_session_only() {
    let (mut rig, _) = Rig::new(paired);
    rig.handshake(&[0x77; 32], "lt");
    rig.hello();
    rig.activate(&[], Some(&[]));
    assert_eq!(
        rig.send("server/unpair", json!({})),
        [
            Sent::Forget(rig.server_public),
            goodbye("unpaired"),
            Sent::Close
        ]
    );
    // "If the session is unpaired, ignore the message and continue unchanged."
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(rig.send("server/unpair", json!({})), []);
}

#[test]
fn turning_unpaired_access_off_closes_the_session_that_relied_on_it() {
    // pairing.md: "A client that stops admitting unpaired access closes any connection relying on
    // it with client/goodbye reason 'pairing_required'."
    let mut rig = Rig::active(|_, _| {});
    rig.start_stream();
    assert_eq!(
        rig.event(Event::Settings {
            unpaired_access: true
        }),
        []
    );
    assert_eq!(
        rig.event(Event::Settings {
            unpaired_access: false
        }),
        [goodbye("pairing_required"), Sent::CloseStream, Sent::Close]
    );
    // Turning it on restarts an unpaired session, so the next client/hello says so.
    let (mut rig, _) = Rig::new(|_, store| store.unpaired_access = false);
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    rig.hello();
    rig.activate(&[], Some(&[]));
    assert_eq!(
        rig.event(Event::Settings {
            unpaired_access: true
        }),
        [goodbye("restart"), Sent::Close]
    );
    // A paired session does not depend on the setting.
    let (mut rig, _) = Rig::new(paired);
    rig.handshake(&[0x77; 32], "lt");
    rig.hello();
    rig.activate(&["playback"], Some(&["source@v1"]));
    assert_eq!(
        rig.event(Event::Settings {
            unpaired_access: true
        }),
        []
    );
}

#[test]
fn every_wait_has_a_deadline() {
    // connection.md, "Failure Handling": "a timeout (e.g., 30 seconds) ... to receive the next expected message".
    let (mut rig, _) = Rig::new(|_, _| {});
    assert_eq!(rig.tick(29 * SECOND), []);
    assert_eq!(rig.tick(SECOND), [Sent::Close]);

    let (mut rig, _) = Rig::new(|_, _| {});
    let server_init = rig.server_init.clone();
    rig.text(&server_init);
    assert_eq!(rig.tick(30 * SECOND), [Sent::Close]);

    let (mut rig, _) = Rig::new(|_, _| {});
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    assert_eq!(rig.tick(30 * SECOND), [Sent::Close]);

    // "A provisional connection that has not sent server/activate within 30 seconds is dropped."
    let (mut rig, _) = Rig::new(|_, _| {});
    rig.handshake(&sentinel, "sn");
    rig.hello();
    assert_eq!(rig.tick(29 * SECOND), []);
    assert_eq!(rig.tick(SECOND), [Sent::Close]);

    // A server that goes silent: aiosendspin pings every 30 s, so 75 s of nothing is a dead peer.
    let mut rig = Rig::active(|_, _| {});
    rig.start_stream();
    let mut closed = None;
    for _ in 0..80 {
        let sent = rig.tick(SECOND);
        if sent.contains(&Sent::Close) {
            closed = Some(sent);
            break;
        }
    }
    let closed = closed.expect("the silent server was never dropped");
    assert_eq!(
        &closed[closed.len() - 2..],
        [Sent::CloseStream, Sent::Close]
    );
    // A ping counts as being heard.
    let mut rig = Rig::active(|_, _| {});
    for _ in 0..200 {
        rig.event(Event::Alive);
        assert!(!rig.tick(SECOND).contains(&Sent::Close));
    }
}

#[test]
fn failures_close_without_a_message() {
    let sentinel = |rig: &Rig| pairing::sentinel_psk(&rig.c);
    // server/error in place of server/init.
    let (mut rig, _) = Rig::new(|_, _| {});
    assert_eq!(
        rig.text(r#"{"type":"server/error","payload":{"reason":"unsupported_suite"}}"#),
        [Sent::Close]
    );
    // Anything else in place of server/init, and binary before the handshake.
    let (mut rig, _) = Rig::new(|_, _| {});
    assert_eq!(
        rig.text(r#"{"type":"server/hello","payload":{"name":"x"}}"#),
        [Sent::Close]
    );
    let (mut rig, _) = Rig::new(|_, _| {});
    assert_eq!(rig.event(Event::Binary(&mut [0u8; 40])), [Sent::Close]);
    // A Noise message 1 that does not authenticate, and one whose payload is not the defined object.
    let (mut rig, _) = Rig::new(|_, _| {});
    let server_init = rig.server_init.clone();
    rig.text(&server_init);
    assert_eq!(
        rig.text(
            &json!({"type": "noise/handshake", "payload": {"data": b64(&[7; 80])}}).to_string()
        ),
        [Sent::Close]
    );
    let (mut rig, _) = Rig::new(|_, _| {});
    rig.text(&server_init);
    let prologue = format!("{}{}", rig.client_init, rig.server_init);
    let mut noise = rig.initiator(prologue.as_bytes(), &sentinel(&rig));
    let mut wire = [0u8; 256];
    let n = noise
        .write_message(br#"{"psk_id":"short","psk_category":"sn"}"#, &mut wire)
        .unwrap();
    assert_eq!(
        rig.text(
            &json!({"type": "noise/handshake", "payload": {"data": b64(&wire[..n])}}).to_string()
        ),
        [Sent::Close]
    );

    // "a cleartext message received after switching to transport mode".
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(
        rig.text(r#"{"type":"server/time","payload":{}}"#),
        [Sent::Close]
    );
    // "AEAD failure once in transport mode".
    let mut rig = Rig::active(|_, _| {});
    let mut message = rig.seal(b"\0{}");
    message[3] ^= 1;
    assert_eq!(rig.event(Event::Binary(&mut message)), [Sent::Close]);
    // "A binary message whose AEAD plaintext is empty is a protocol error", and so is a JSON body
    // that is not a typed object, or a known message with a bad field.
    for plain in [
        &b""[..],
        b"\0",
        b"\0[]",
        b"\0{\"type\":\"x\"}",
        b"\0{\"type\":\"server/time\",\"payload\":{}}",
    ] {
        let mut rig = Rig::active(|_, _| {});
        assert_eq!(rig.binary(plain), [Sent::Close], "{plain:?}");
    }
    // Before the first activation only server/activate is expected.
    let (mut rig, _) = Rig::new(|_, _| {});
    rig.handshake(&sentinel(&rig), "sn");
    rig.hello();
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Close]
    );
    // A code-based pairing message is out of sequence for this client.
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(
        rig.send("server/pair-auth", json!({"pake_msg_1": "x"})),
        [Sent::Close]
    );
}

#[test]
fn unknown_messages_and_binary_types_are_ignored() {
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(rig.send("future/message", json!({"x": [1, 2, 3]})), []);
    assert_eq!(
        rig.send("server/state", json!({"metadata": {"title": "x"}})),
        []
    );
    assert_eq!(
        rig.send(
            "group/update",
            json!({"playback_state": "stopped", "group_id": b64(&[1; 32]), "group_name": "Den"})
        ),
        []
    );
    assert_eq!(
        rig.send(
            "stream/start",
            json!({"server_transmitted": 1, "player": {"codec": "pcm"}})
        ),
        []
    );
    // Binary IDs of roles this client does not have, and the reserved ones.
    for id in [2u8, 3, 4, 8, 16, 24, 192, 255] {
        assert_eq!(rig.binary(&[id, 1, 2, 3]), [], "{id}");
    }
    // A reply to a clock request that was never sent.
    assert_eq!(
        rig.send(
            "server/time",
            json!({"client_transmitted": 5, "server_received": 6, "server_transmitted": 7})
        ),
        []
    );
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        [Sent::Open]
    );
}

#[test]
fn fragment_sequences_follow_messaging_mds_rules() {
    // A fragmented message of a type this client does not implement is tracked and dropped.
    let mut rig = Rig::active(|_, _| {});
    assert_eq!(rig.binary(&[1, 0b10, 4, 9]), []);
    assert_eq!(rig.binary(&[1, 0, 9]), []);
    assert_eq!(rig.binary(&[1, 0b01, 9]), []);
    assert_eq!(rig.binary(&[1, 0b11, 4, 9, 9]), []);
    assert_eq!(rig.send("future/message", json!({})), []);
    // A fragmented JSON message is joined and handled like any other: here, a deactivation.
    rig.start_stream();
    let message = br#"{"type":"server/activate","payload":{"activities":[]}}"#;
    let mut first = vec![1, 0b10, 0];
    first.extend_from_slice(&message[..10]);
    assert_eq!(rig.binary(&first), []);
    let mut middle = vec![1, 0];
    middle.extend_from_slice(&message[10..30]);
    assert_eq!(rig.binary(&middle), []);
    let mut last = vec![1, 0b01];
    last.extend_from_slice(&message[30..]);
    assert_eq!(rig.binary(&last), [Sent::CloseStream, stream_end()]);
    // "A receiver MAY close the connection when the concatenated data received so far exceeds
    // a limit it chooses": 4,096 bytes of JSON.
    let mut rig = Rig::active(|_, _| {});
    let mut first = vec![1, 0b10, 0];
    first.extend_from_slice(&[b' '; 3000]);
    assert_eq!(rig.binary(&first), []);
    let mut more = vec![1, 0];
    more.extend_from_slice(&[b' '; 1097]);
    assert_eq!(rig.binary(&more), [Sent::Close]);
    // "Malformed sequences are protocol errors; the receiver MUST close the connection."
    let malformed: [&[&[u8]]; 7] = [
        &[&[1, 0b10, 0], &[1, 0b10, 0]], // a first fragment while one is in flight
        &[&[1, 0]],                      // a non-first fragment with none in flight
        &[&[1, 0b10, 0], b"\0{\"type\":\"x\",\"payload\":{}}"], // a non-fragment while one is in flight
        &[&[1, 0b110, 0]],                                      // a reserved flag bit
        &[&[1, 0b10, 1]],                                       // an orig_type of 1
        &[&[1]],                                                // a fragment missing its flags byte
        &[&[1, 0b10]], // a first fragment missing its orig_type byte
    ];
    for sequence in malformed {
        let mut rig = Rig::active(|_, _| {});
        let mut last = Vec::new();
        for plain in sequence {
            last = rig.binary(plain);
        }
        assert_eq!(last, [Sent::Close], "{sequence:?}");
    }
}

#[test]
fn debug_output_of_an_action_never_shows_a_key() {
    let action = Action::Remember {
        server_id: [1; 32],
        psk: Secret::new([0x5a; 32]),
    };
    let text = format!("{action:?}");
    assert!(!text.contains("90") && !text.contains("5a"), "{text}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn arbitrary_events_never_panic_and_nothing_follows_a_close(events in prop::collection::vec((0u8..8, prop::collection::vec(any::<u8>(), 0..120), 0u64..40_000_000), 0..24), start in 0usize..4) {
        let (mut rig, _) = Rig::new(|_, _| {});
        let sentinel = pairing::sentinel_psk(&rig.c);
        if start >= 1 { rig.handshake(&sentinel, "sn"); }
        if start >= 2 { rig.hello(); }
        if start >= 3 { let sent = rig.activate(&["playback"], Some(&["source@v1"])); rig.sync(sent); }
        let mut closed = false;
        for (kind, mut bytes, wait) in events {
            rig.now += wait;
            let mut actions = Vec::new();
            let event = match kind {
                0 => Event::Text(&bytes),
                1 => Event::Binary(&mut bytes),
                2 => Event::Tick,
                3 => Event::Signal(wait % 2 == 0),
                4 => Event::StreamOpened,
                5 => Event::StreamLost,
                6 => Event::StreamRefused,
                _ => Event::Settings { unpaired_access: wait % 2 == 0 },
            };
            rig.session.handle(&rig.c, rig.now, event, &mut actions);
            let mut frame = [0u8; 64];
            let _ = rig.session.seal_chunk(&rig.c, rig.now, &mut frame, 20);
            if closed {
                prop_assert!(actions.is_empty());
            }
            closed |= actions.iter().any(|action| matches!(action, Action::Close));
            prop_assert_eq!(closed, rig.session.status().phase == Phase::Closed);
        }
    }
}

#[test]
fn a_rejected_activation_after_a_re_handshake_still_applies_the_new_psks_limits() {
    // A paired server is streaming, re-handshakes to the Sentinel, and then sends an activation
    // this client rejects with pair/abort. Unpaired access is off, so the Sentinel-keyed session
    // may not keep the source role or the stream.
    let (mut rig, _) = Rig::new(paired);
    rig.handshake(&[0x77; 32], "lt");
    rig.hello();
    let sent = rig.activate(&["playback"], Some(&["source@v1"]));
    rig.sync(sent);
    rig.start_stream();
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.rehandshake(&sentinel, "sn");
    let sent = rig.send(
        "server/activate",
        json!({"activities": ["pairing"], "pairing": {"method": "static_pairing_code"}}),
    );
    assert_eq!(
        sent,
        [
            Sent::CloseStream,
            stream_end(),
            Sent::Json(
                json!({"type": "pair/abort", "payload": {"reason": "method_not_supported"}})
            ),
        ]
    );
    assert_eq!(rig.chunk(rig.now, b"frame"), None);
    assert!(!rig.session.status().source_active);
    assert!(!rig.session.status().playback);
    assert_eq!(
        rig.send("server/command", json!({"source": {"command": "start"}})),
        []
    );
}

#[test]
fn a_re_handshake_cannot_stretch_the_provisional_wait_or_be_repeated_without_end() {
    // Before the first activation the 30 seconds run from client/hello, whatever is re-keyed.
    let (mut rig, _) = Rig::new(|_, _| {});
    let sentinel = pairing::sentinel_psk(&rig.c);
    rig.handshake(&sentinel, "sn");
    rig.hello();
    let mut closed_after = None;
    for second in 1..=40 {
        if second % 10 == 0 {
            rig.rehandshake(&sentinel, "sn");
        }
        if rig.tick(SECOND) == [Sent::Close] {
            closed_after = Some(second);
            break;
        }
    }
    assert_eq!(closed_after, Some(30));

    // An unpaired session gets a few re-handshakes (pairing needs two), not a supply of them:
    // each costs the device five scalar multiplications.
    let mut rig = Rig::active(|_, _| {});
    let mut closed_at = None;
    for attempt in 1..=20 {
        let hash = rig.hash.clone();
        let message = rig.message_1(&hash, &sentinel, "sn");
        let mut plain = vec![0u8];
        plain.extend(message.bytes());
        let sent = rig.binary(&plain);
        if sent == [Sent::Close] {
            closed_at = Some(attempt);
            break;
        }
        let [Sent::Json(reply)] = &sent[..] else {
            panic!("{sent:?}")
        };
        let reply = reply.clone();
        // The server verifies message 2 with the handshake it wrote message 1 with.
        rig.finish_rehandshake(&reply);
        rig.activate(&[], None);
    }
    assert_eq!(closed_at, Some(9));
}

impl Rig {
    /// An in-band re-handshake to `psk`, up to the point where the server holds the new keys.
    fn rehandshake(&mut self, psk: &[u8; 32], category: &str) {
        let hash = self.hash.clone();
        let message = self.message_1(&hash, psk, category);
        let mut plain = vec![0u8];
        plain.extend(message.bytes());
        let sent = self.binary(&plain);
        let [Sent::Json(reply)] = &sent[..] else {
            panic!("expected Noise message 2 alone: {sent:?}")
        };
        let reply = reply.clone();
        self.finish_rehandshake(&reply);
    }

    fn finish_rehandshake(&mut self, reply: &Value) {
        self.finish(reply);
    }
}
