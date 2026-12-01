// ABOUTME: One Sendspin connection from a server, as a pure state machine: events in, actions out, like `provisioning`.
// ABOUTME: Runs the Noise handshake, applies activations, keeps the clock, reports signal, answers start and stop, pairs, and seals audio chunks.

//! The firmware owns the socket, the WebSocket framing, the FLAC ring and the stored record. It
//! feeds this session complete WebSocket messages and a tick, and carries out the [`Action`]s.
//! Nothing here blocks, reads a clock or touches storage.
//!
//! One session is one admitted connection. connection.md's rules for several servers at once
//! ("Multiple servers (server-initiated)") are not implemented: the firmware refuses a second
//! connection while one is open, and no last-playback server is stored. The cost: a host on the
//! network that completes the handshake, activates nothing and keeps answering pings holds the
//! one slot, and a real server gets 503 until that host leaves. It gains no audio that way.

use super::chunk;
use super::crypto::{wipe, Crypto, Secret};
use super::messages::{
    self, Activate, Goodbye, HelloInfo, MessageError, PairAbort, Server, SourceCommand,
};
use super::noise::{Responder, Transport, TAG_LEN};
use super::pairing::{self, PskCategory, Resolved, Store};
use super::time_filter::Clock;
use super::MAX_INBOUND_MESSAGE_BYTES;
use esp_shazam_core::flac;

/// connection.md, "Failure Handling": "Implementations SHOULD apply a timeout (e.g., 30 seconds)
/// for each side to receive the next expected message during the prologue and Noise-handshake
/// phases."
pub const HANDSHAKE_TIMEOUT_US: u64 = 30_000_000;
/// connection.md: "A provisional connection that has not sent server/activate within 30 seconds
/// is dropped."
pub const PROVISIONAL_TIMEOUT_US: u64 = 30_000_000;
/// pairing.md: "an attempt timeout measured from its first message (recommended 2 minutes)".
pub const PAIRING_ATTEMPT_TIMEOUT_US: u64 = 120_000_000;
/// A server heard nothing from for this long is gone. aiosendspin 11.0.0 pings a client every
/// 30 s (`server.py`: `ws_connect(url, heartbeat=30, ...)`), so this is two missed pings.
pub const SILENCE_TIMEOUT_US: u64 = 75_000_000;
/// Messages that may wait for the `server/activate` that ends a re-handshake.
const MAX_HELD_MESSAGES: usize = 8;
/// Re-handshakes a session may make to a PSK that is not a long-term one. Pairing needs two
/// (to the pairing PSK, then to the new long-term PSK); each costs five scalar multiplications,
/// so a peer with no credentials does not get an endless supply.
const MAX_UNPAIRED_REHANDSHAKES: u8 = 8;

/// messaging.md, "Binary Message ID Structure".
const ID_JSON: u8 = 0;
const ID_FRAGMENT: u8 = 1;
/// messaging.md, "Fragmentation": "Bit 1 is set on the first fragment of a message and bit 0 on
/// the last. Bits 2-7 are reserved and MUST be zero."
const FRAGMENT_LAST: u8 = 0b01;
const FRAGMENT_FIRST: u8 = 0b10;
const FRAGMENT_RESERVED: u8 = 0b1111_1100;

/// What the firmware tells the session.
pub enum Event<'a> {
    /// A complete WebSocket text message.
    Text(&'a [u8]),
    /// A complete WebSocket binary message: one Noise transport message, decrypted in place.
    Binary(&'a mut [u8]),
    /// A WebSocket ping or pong arrived: the server is there.
    Alive,
    /// Time passed. Send it at least every 100 ms.
    Tick,
    /// The audio-present decision: whether the input has audio to offer.
    Signal(bool),
    /// The answer to [`Action::OpenStream`]: FLAC frames are ready to send.
    StreamOpened,
    /// The answer to [`Action::OpenStream`]: no FLAC frames can be had now.
    StreamRefused,
    /// The open stream's frames stopped coming, for a reason on the device.
    StreamLost,
    /// The person changed the unpaired-access setting.
    Settings { unpaired_access: bool },
    /// The device is ending the session, for this reason.
    Shutdown(Goodbye),
}

/// What the session asks of the firmware, in order.
#[derive(Debug)]
pub enum Action {
    /// Send a WebSocket text message.
    SendText(String),
    /// Send a WebSocket binary message: a sealed Noise transport message.
    SendBinary(Vec<u8>),
    /// Start supplying FLAC frames, then report [`Event::StreamOpened`] or [`Event::StreamRefused`].
    OpenStream,
    /// Stop supplying FLAC frames.
    CloseStream,
    /// Store this server's pairing record.
    Remember { server_id: [u8; 32], psk: Secret },
    /// Remove this server's pairing record.
    Forget { server_id: [u8; 32] },
    /// Close the connection. Nothing follows it.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The cleartext `client/init`, `server/init` and Noise messages.
    Handshake,
    /// Encrypted; `server/hello` is due.
    Hello,
    /// `client/hello` sent; the first `server/activate` is due.
    Provisional,
    Active,
    Closed,
}

/// What `/api/metrics` and the System page show of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    /// The session is keyed by a long-term PSK from a pairing record.
    pub paired: bool,
    pub playback: bool,
    pub source_active: bool,
    pub streaming: bool,
    pub synced: bool,
    /// The clock estimate's standard deviation, in microseconds; meaningful once `synced`.
    pub clock_error_us: i64,
}

enum Step {
    AwaitInit,
    AwaitNoise(Box<Responder>),
    AwaitHello,
    AwaitActivate,
    Active,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Idle,
    /// A start is authorized and the firmware has been asked for frames.
    Opening,
    Open,
}

struct Attempt {
    psk: Secret,
    deadline_us: u64,
}

/// messaging.md, "Fragmentation": "maintain a single reassembly buffer along with the in-flight
/// orig_type".
enum Fragments {
    None,
    /// A message of a type this client does not implement: tracked, its data dropped.
    Discarding,
    /// A JSON message, joined up to the inbound message limit.
    Json(Vec<u8>),
}

pub struct Session {
    store: Store,
    info: HelloInfo,
    static_public: [u8; 32],
    client_init: String,
    step: Step,
    /// When the message the current step waits for is overdue.
    deadline_us: Option<u64>,
    last_heard_us: u64,
    server_id: [u8; 32],
    transport: Option<Transport>,
    psk: PskCategory,
    flac_accepted: bool,
    playback: bool,
    /// `active_roles` lists the source role; it persists across activations that omit the field.
    role_listed: bool,
    /// The role is listed and the connection is playback-capable.
    source_active: bool,
    /// A re-handshake's message 1 arrived and the `server/activate` that follows it has not.
    held: bool,
    held_messages: Vec<String>,
    /// messaging.md: "the number of pairing server/activate messages received since the last
    /// Noise handshake".
    pairing_index: u32,
    attempt: Option<Attempt>,
    /// This client ended an attempt; pairing messages still in flight are dropped until the
    /// next `server/activate`.
    discard_pairing: bool,
    stream: Stream,
    signal: bool,
    /// The `signal` last sent in `client/state`; `None` when the source object is due.
    reported: Option<bool>,
    clock: Clock,
    fragments: Fragments,
    unpaired_rehandshakes: u8,
}

impl Session {
    /// Begins a session on a connection whose WebSocket upgrade just completed: sends
    /// `client/init`. `signal` is the audio-present decision at this moment.
    pub fn start(
        c: &impl Crypto,
        now_us: u64,
        store: Store,
        info: HelloInfo,
        signal: bool,
        actions: &mut Vec<Action>,
    ) -> Self {
        let static_public = c.x25519_public(store.identity_private());
        let mut session = Self {
            store,
            info,
            static_public: static_public.unwrap_or([0; 32]),
            client_init: String::new(),
            step: Step::AwaitInit,
            deadline_us: Some(now_us.saturating_add(HANDSHAKE_TIMEOUT_US)),
            last_heard_us: now_us,
            server_id: [0; 32],
            transport: None,
            psk: PskCategory::Sentinel,
            flac_accepted: false,
            playback: false,
            role_listed: false,
            source_active: false,
            held: false,
            held_messages: Vec::new(),
            pairing_index: 0,
            attempt: None,
            discard_pairing: false,
            stream: Stream::Idle,
            signal,
            reported: None,
            clock: Clock::new(),
            fragments: Fragments::None,
            unpaired_rehandshakes: 0,
        };
        if static_public.is_err() {
            session.close(actions);
            return session;
        }
        session.client_init = messages::client_init(&session.static_public);
        actions.push(Action::SendText(session.client_init.clone()));
        session
    }

    pub fn status(&self) -> Status {
        Status {
            phase: match self.step {
                Step::AwaitInit | Step::AwaitNoise(_) => Phase::Handshake,
                Step::AwaitHello => Phase::Hello,
                Step::AwaitActivate => Phase::Provisional,
                Step::Active => Phase::Active,
                Step::Closed => Phase::Closed,
            },
            paired: self.transport.is_some() && self.psk == PskCategory::LongTerm,
            playback: self.playback,
            source_active: self.source_active,
            streaming: self.stream == Stream::Open,
            synced: self.clock.synced(),
            clock_error_us: self.clock.filter().error_us(),
        }
    }

    /// Handles one event and appends what to do about it.
    pub fn handle(
        &mut self,
        c: &impl Crypto,
        now_us: u64,
        event: Event<'_>,
        actions: &mut Vec<Action>,
    ) {
        if matches!(self.step, Step::Closed) {
            return;
        }
        match event {
            Event::Text(bytes) => {
                self.last_heard_us = now_us;
                self.on_text(c, now_us, bytes, actions);
            }
            Event::Binary(bytes) => {
                self.last_heard_us = now_us;
                self.on_binary(c, now_us, bytes, actions);
            }
            Event::Alive => self.last_heard_us = now_us,
            Event::Tick => self.on_tick(c, now_us, actions),
            Event::Signal(signal) => {
                self.signal = signal;
                self.report_state(c, actions);
            }
            Event::StreamOpened => match self.stream {
                Stream::Opening => {
                    self.stream = Stream::Open;
                    self.send(c, stream_start(), actions);
                }
                // The start it answers was cleared meanwhile.
                Stream::Idle | Stream::Open => actions.push(Action::CloseStream),
            },
            Event::StreamRefused | Event::StreamLost => {
                if self.stream != Stream::Idle {
                    self.stream = Stream::Idle;
                    self.send(c, messages::client_stream_end(), actions);
                }
            }
            Event::Settings { unpaired_access } => {
                if self.store.unpaired_access == unpaired_access {
                    return;
                }
                self.store.unpaired_access = unpaired_access;
                if self.transport.is_none() {
                    // client/hello has not gone out yet; it will carry the new value.
                    return;
                }
                if self.psk == PskCategory::LongTerm {
                    return;
                }
                // pairing.md, "Unpaired Access": a client that stops admitting it closes a
                // connection relying on it with 'pairing_required'; one that starts "MAY send
                // client/goodbye with reason 'restart' ... so the next client/hello advertises
                // the updated setting".
                let relied = self.playback || self.source_active;
                if !unpaired_access && relied {
                    self.goodbye(c, Goodbye::PairingRequired, actions);
                } else {
                    self.goodbye(c, Goodbye::Restart, actions);
                }
            }
            Event::Shutdown(reason) => self.goodbye(c, reason, actions),
        }
    }

    /// Seals one FLAC frame as a source audio chunk. The frame is `buffer[9..9 + frame_len]`,
    /// captured at local time `capture_us`; the buffer needs 16 more bytes after it. Returns
    /// the length of the Noise message now at the start of `buffer`, or `None` when no chunk
    /// may be sent now. After `None`, check [`Self::status`]: a sealing failure closes the session.
    pub fn seal_chunk(
        &mut self,
        c: &impl Crypto,
        capture_us: u64,
        buffer: &mut [u8],
        frame_len: usize,
    ) -> Option<usize> {
        if !matches!(self.step, Step::Active)
            || self.stream != Stream::Open
            || self.held
            || !self.clock.synced()
        {
            return None;
        }
        let plain_len = chunk::HEADER_LEN.checked_add(frame_len)?;
        let total = plain_len.checked_add(TAG_LEN)?;
        if buffer.len() < total {
            return None;
        }
        chunk::write_header(buffer, self.clock.server_time(capture_us));
        let transport = self.transport.as_mut()?;
        match transport.seal(c, &mut buffer[..plain_len]) {
            Ok(tag) => {
                buffer[plain_len..total].copy_from_slice(&tag);
                Some(total)
            }
            Err(_) => {
                // The counter is exhausted or the primitive failed: this channel is finished.
                self.step = Step::Closed;
                None
            }
        }
    }

    fn close(&mut self, actions: &mut Vec<Action>) {
        if self.stream != Stream::Idle {
            self.stream = Stream::Idle;
            actions.push(Action::CloseStream);
        }
        self.step = Step::Closed;
        self.attempt = None;
        for mut json in self.held_messages.drain(..) {
            wipe_text(&mut json);
        }
        self.fragments = Fragments::None;
        actions.push(Action::Close);
    }

    /// messaging.md, `client/goodbye`: "Sent by the client before gracefully closing the connection."
    fn goodbye(&mut self, c: &impl Crypto, reason: Goodbye, actions: &mut Vec<Action>) {
        if self.transport.is_some() {
            self.seal_json(c, messages::client_goodbye(reason), actions);
        }
        if !matches!(self.step, Step::Closed) {
            self.close(actions);
        }
    }

    /// Seals a JSON message under the current keys and wipes the text, which may carry a new
    /// long-term PSK. A failure closes the session.
    fn seal_json(&mut self, c: &impl Crypto, mut json: String, actions: &mut Vec<Action>) {
        let mut message = Vec::with_capacity(1 + json.len() + TAG_LEN);
        message.push(ID_JSON);
        message.extend_from_slice(json.as_bytes());
        wipe_text(&mut json);
        let sealed = match self.transport.as_mut() {
            Some(transport) => transport.seal(c, &mut message).ok(),
            None => None,
        };
        match sealed {
            Some(tag) => {
                message.extend_from_slice(&tag);
                actions.push(Action::SendBinary(message));
            }
            None => {
                wipe(&mut message);
                self.close(actions);
            }
        }
    }

    /// Sends an application message, or holds it while a re-handshake is in progress.
    fn send(&mut self, c: &impl Crypto, json: String, actions: &mut Vec<Action>) {
        if !self.held {
            return self.seal_json(c, json, actions);
        }
        if self.held_messages.len() >= MAX_HELD_MESSAGES {
            return self.close(actions);
        }
        self.held_messages.push(json);
    }

    fn on_tick(&mut self, c: &impl Crypto, now_us: u64, actions: &mut Vec<Action>) {
        let overdue = self.deadline_us.is_some_and(|deadline| now_us >= deadline);
        if overdue || now_us.saturating_sub(self.last_heard_us) >= SILENCE_TIMEOUT_US {
            return self.close(actions);
        }
        if self
            .attempt
            .as_ref()
            .is_some_and(|attempt| now_us >= attempt.deadline_us)
        {
            // pairing.md: "on expiry it sends pair/abort with reason attempt_timeout".
            self.attempt = None;
            self.discard_pairing = true;
            self.send(c, messages::pair_abort(PairAbort::AttemptTimeout), actions);
        }
        self.poll_clock(c, now_us, actions);
        self.report_state(c, actions);
    }

    fn poll_clock(&mut self, c: &impl Crypto, now_us: u64, actions: &mut Vec<Action>) {
        if !matches!(self.step, Step::Active) || self.held {
            return;
        }
        if let Some(transmitted) = self.clock.poll(now_us) {
            self.send(c, messages::client_time(transmitted), actions);
        }
    }

    /// Sends `client/state` when the source object is due or the signal changed.
    fn report_state(&mut self, c: &impl Crypto, actions: &mut Vec<Action>) {
        if matches!(self.step, Step::Active)
            && self.source_active
            && self.clock.synced()
            && self.reported != Some(self.signal)
        {
            self.reported = Some(self.signal);
            self.send(c, messages::client_state(self.signal), actions);
        }
    }

    fn on_text(&mut self, c: &impl Crypto, now_us: u64, bytes: &[u8], actions: &mut Vec<Action>) {
        // Every failure here is one of connection.md's silent failures: close, send nothing.
        match std::mem::replace(&mut self.step, Step::Closed) {
            Step::AwaitInit => {
                let Ok(Server::Init { server_id }) = messages::parse(bytes) else {
                    return self.close(actions);
                };
                self.server_id = server_id;
                // connection.md, "Prologue": "the exact bytes of client/init followed by the
                // exact bytes of server/init, as transmitted on the wire".
                let mut prologue = Vec::with_capacity(self.client_init.len() + bytes.len());
                prologue.extend_from_slice(self.client_init.as_bytes());
                prologue.extend_from_slice(bytes);
                self.client_init = String::new();
                self.step = Step::AwaitNoise(Box::new(Responder::new(
                    c,
                    &prologue,
                    self.store.identity_private(),
                    &self.static_public,
                    &server_id,
                )));
                self.deadline_us = Some(now_us.saturating_add(HANDSHAKE_TIMEOUT_US));
            }
            Step::AwaitNoise(responder) => {
                let Ok(Server::NoiseHandshake { data }) = messages::parse(bytes) else {
                    return self.close(actions);
                };
                let Some((message_2, transport, category)) =
                    self.answer_handshake(c, *responder, &data, true)
                else {
                    return self.close(actions);
                };
                actions.push(Action::SendText(messages::noise_handshake(&message_2)));
                self.transport = Some(transport);
                self.psk = category;
                self.step = Step::AwaitHello;
                self.deadline_us = Some(now_us.saturating_add(HANDSHAKE_TIMEOUT_US));
            }
            // "a cleartext message received after switching to transport mode".
            _ => self.close(actions),
        }
    }

    /// Reads Noise message 1, selects the PSK it names and writes message 2. `initial` allows
    /// the Sentinel fallback, which connection.md limits to the first handshake.
    fn answer_handshake(
        &self,
        c: &impl Crypto,
        mut responder: Responder,
        message_1: &[u8],
        initial: bool,
    ) -> Option<(Vec<u8>, Transport, PskCategory)> {
        let payload = responder.read_message_1(c, message_1).ok()?;
        let (id, declared) = messages::parse_handshake_payload(&payload).ok()?;
        let (psk, category) = match self.store.resolve(c, &id, declared, &self.server_id) {
            Resolved::Psk(psk, category) => (psk, category),
            Resolved::Miss if initial => {
                (Secret::new(pairing::sentinel_psk(c)), PskCategory::Sentinel)
            }
            Resolved::Miss | Resolved::Misbound => return None,
        };
        // messaging.md: message 2's payload is "the empty object as the literal two bytes {}".
        let (message_2, transport) = responder.write_message_2(c, psk.bytes(), b"{}").ok()?;
        Some((message_2, transport, category))
    }

    fn on_binary(
        &mut self,
        c: &impl Crypto,
        now_us: u64,
        message: &mut [u8],
        actions: &mut Vec<Action>,
    ) {
        let Some(transport) = self.transport.as_mut() else {
            return self.close(actions);
        };
        let Ok(plain) = transport.open(c, message) else {
            return self.close(actions);
        };
        // "A binary message whose AEAD plaintext is empty is a protocol error".
        let Some((&id, body)) = plain.split_first() else {
            return self.close(actions);
        };
        if id == ID_FRAGMENT {
            return self.on_fragment(c, now_us, body, actions);
        }
        // "a non-fragment binary message received while a fragmented message is in flight".
        if !matches!(self.fragments, Fragments::None) {
            return self.close(actions);
        }
        if id == ID_JSON {
            return self.on_json(c, now_us, body, actions);
        }
        // "They MUST also ignore binary messages whose ID they do not implement", once activated.
        if !matches!(self.step, Step::Active) {
            self.close(actions);
        }
    }

    /// Joins a fragmented JSON message, up to the inbound message limit, and tracks and drops
    /// one of any other type. messaging.md, "Fragmentation", lists the malformed sequences that
    /// close the connection, and lets a receiver close when "the concatenated data received so
    /// far exceeds a limit it chooses".
    fn on_fragment(
        &mut self,
        c: &impl Crypto,
        now_us: u64,
        body: &[u8],
        actions: &mut Vec<Action>,
    ) {
        let Some((&flags, rest)) = body.split_first() else {
            return self.close(actions);
        };
        let first = flags & FRAGMENT_FIRST != 0;
        let in_flight = !matches!(self.fragments, Fragments::None);
        let malformed = flags & FRAGMENT_RESERVED != 0
            || first == in_flight
            || (first && matches!(rest.first(), None | Some(&ID_FRAGMENT)))
            || !matches!(self.step, Step::Active);
        if malformed {
            return self.close(actions);
        }
        let data = match (first, rest.split_first()) {
            (true, Some((&orig_type, data))) => {
                self.fragments = if orig_type == ID_JSON {
                    Fragments::Json(Vec::new())
                } else {
                    Fragments::Discarding
                };
                data
            }
            _ => rest,
        };
        if let Fragments::Json(joined) = &mut self.fragments {
            if joined.len() + data.len() > MAX_INBOUND_MESSAGE_BYTES {
                return self.close(actions);
            }
            joined.extend_from_slice(data);
        }
        if flags & FRAGMENT_LAST != 0 {
            if let Fragments::Json(joined) = std::mem::replace(&mut self.fragments, Fragments::None)
            {
                self.on_json(c, now_us, &joined, actions);
            }
        }
    }

    fn on_json(&mut self, c: &impl Crypto, now_us: u64, json: &[u8], actions: &mut Vec<Action>) {
        // Not a typed object, or a known message with a bad field: both are protocol errors.
        let message = match messages::parse(json) {
            Ok(message) => message,
            Err(MessageError::Malformed | MessageError::Invalid) => return self.close(actions),
        };
        match (&self.step, message) {
            (Step::AwaitHello, Server::Hello { flac }) => {
                self.flac_accepted = flac;
                self.step = Step::AwaitActivate;
                self.deadline_us = Some(now_us.saturating_add(PROVISIONAL_TIMEOUT_US));
                let hello = messages::client_hello(&self.info, self.store.unpaired_access);
                self.seal_json(c, hello, actions);
            }
            (Step::AwaitActivate | Step::Active, Server::Activate(activate)) => {
                self.on_activate(c, now_us, activate, actions);
            }
            (Step::AwaitActivate | Step::Active, Server::NoiseHandshake { data }) => {
                self.on_rehandshake(c, now_us, &data, actions);
            }
            // messaging.md: "The server MUST NOT send other Sendspin messages until it sends
            // the initial server/activate".
            (Step::AwaitHello | Step::AwaitActivate, _) => self.close(actions),
            (
                Step::Active,
                Server::Time {
                    client_transmitted,
                    server_received,
                    server_transmitted,
                },
            ) => {
                let next = self.clock.reply(
                    now_us,
                    client_transmitted,
                    server_received,
                    server_transmitted,
                );
                // During a re-handshake the burst waits; its request times out and it resumes.
                if let (Some(transmitted), false) = (next, self.held) {
                    self.send(c, messages::client_time(transmitted), actions);
                }
                self.report_state(c, actions);
            }
            (Step::Active, Server::Command(Some(SourceCommand::Start))) => {
                self.on_start(c, actions);
            }
            (Step::Active, Server::Command(Some(SourceCommand::Stop))) => {
                self.stop_stream(c, actions);
            }
            (Step::Active, Server::PairFinalize) => match self.attempt.take() {
                // pairing.md: "After receiving this message, the client persists its own record."
                Some(attempt) => {
                    self.store.remember(&self.server_id, attempt.psk.clone());
                    actions.push(Action::Remember {
                        server_id: self.server_id,
                        psk: attempt.psk,
                    });
                }
                None if self.discard_pairing => {}
                // pairing.md, "Sequence violations": a protocol error.
                None => self.close(actions),
            },
            (Step::Active, Server::PairAbort) => self.attempt = None,
            (Step::Active, Server::PairOutOfSequence) => {
                if !self.discard_pairing {
                    self.close(actions);
                }
            }
            (Step::Active, Server::Unpair) => {
                // messaging.md, `server/unpair`: "Remove the matched pairing record, send
                // client/goodbye reason 'unpaired', and close the connection. If the session
                // is unpaired, ignore the message".
                if self.psk == PskCategory::LongTerm {
                    self.store.forget(&self.server_id);
                    actions.push(Action::Forget {
                        server_id: self.server_id,
                    });
                    self.goodbye(c, Goodbye::Unpaired, actions);
                }
            }
            (Step::Active, _) => {}
            (Step::AwaitInit | Step::AwaitNoise(_) | Step::Closed, _) => self.close(actions),
        }
    }

    /// roles/source/v1.md, "Source command semantics".
    fn on_start(&mut self, c: &impl Crypto, actions: &mut Vec<Action>) {
        // "A client MUST ignore start received while ... 'playback' is not in the connection's
        // activities"; a start "while a start authorization is pending or the input stream is
        // open has no effect".
        if !self.source_active || !self.playback || self.stream != Stream::Idle {
            return;
        }
        // A server that does not take FLAC, or a clock with no estimate to stamp chunks with:
        // "A client MAY decline a pending start authorization".
        if !self.flac_accepted || !self.clock.synced() {
            return self.send(c, messages::client_stream_end(), actions);
        }
        self.stream = Stream::Opening;
        actions.push(Action::OpenStream);
    }

    /// "The client MUST clear any pending start authorization, stop sending source audio chunks
    /// and, if its input stream is open, send client-stream/end."
    fn stop_stream(&mut self, c: &impl Crypto, actions: &mut Vec<Action>) {
        let was = std::mem::replace(&mut self.stream, Stream::Idle);
        if was != Stream::Idle {
            actions.push(Action::CloseStream);
        }
        if was == Stream::Open {
            self.send(c, messages::client_stream_end(), actions);
        }
    }

    /// messaging.md, `server/activate`: checks the activation against the PSK that matched, then
    /// applies it.
    fn on_activate(
        &mut self,
        c: &impl Crypto,
        now_us: u64,
        activate: Activate,
        actions: &mut Vec<Action>,
    ) {
        // The restriction a re-handshake puts on sending "ends when ... the client receives the
        // new server/activate"; what waited goes out first, in order.
        if std::mem::take(&mut self.held) {
            for json in std::mem::take(&mut self.held_messages) {
                self.seal_json(c, json, actions);
            }
            if matches!(self.step, Step::Closed) {
                return;
            }
        }
        if activate.pairing {
            self.pairing_index = self.pairing_index.saturating_add(1);
        }
        let paired = self.psk == PskCategory::LongTerm;
        let unpaired_access = self.store.unpaired_access;
        // The table of allowed activity sets: a long-term PSK allows `[]` or `['playback']`; the
        // pairing and Sentinel PSKs allow 'pairing', and 'playback' only with unpaired access.
        let allowed = if paired {
            !activate.pairing
        } else {
            !activate.playback || unpaired_access
        };
        // "A connection is playback-capable when its activities extended with 'playback' are an
        // allowed set for the matched PSK".
        let capable = if paired {
            !activate.pairing
        } else {
            unpaired_access
        };
        // "pairing.method MUST be 'pairing_psk' if and only if the matched PSK is the pairing
        // PSK, and MUST be a method present in the client's supported_pair_methods", which
        // lists the Pairing PSK alone.
        let method_ok =
            !activate.pairing || (activate.pairing_psk_method && self.psk == PskCategory::Pairing);
        if !allowed || (activate.has_roles && !capable) {
            // The first rule that applies: 'pairing_required' when the session is unpaired,
            // unpaired access is off, and turning it on would make the activation admissible.
            let reason = if !paired && !unpaired_access && method_ok {
                Goodbye::PairingRequired
            } else {
                Goodbye::Unauthorized
            };
            return self.goodbye(c, reason, actions);
        }
        if !method_ok {
            // "reply with pair/abort reason method_not_supported, leaving the connection open".
            // The activation is not applied, but what the session already had is still held to
            // the PSK now matched: after a re-handshake away from a pairing record, with
            // unpaired access off, the role, 'playback' and the stream do not carry over.
            let keeps = paired || unpaired_access;
            self.playback &= keeps;
            self.source_active &= keeps;
            if !self.source_active || !self.playback {
                self.stop_stream(c, actions);
            }
            if !self.source_active {
                self.reported = None;
            }
            return self.send(
                c,
                messages::pair_abort(PairAbort::MethodNotSupported),
                actions,
            );
        }

        // pairing.md: a `server/activate` during an attempt ends it; "it persists nothing and
        // discards any received PSK".
        self.attempt = None;
        self.discard_pairing = false;
        if let Some(listed) = activate.source {
            self.role_listed = listed;
        }
        // "if a later activation changes activities so the connection is no longer
        // playback-capable ... the persisted roles are treated as empty".
        self.source_active = self.role_listed && capable;
        self.playback = activate.playback;
        if matches!(self.step, Step::AwaitActivate) {
            self.step = Step::Active;
        }
        self.deadline_us = None;
        // roles/source/v1.md: on "a server/activate removing source from active_roles or
        // dropping 'playback' from activities, it MUST clear any pending start authorization,
        // stop sending chunks, and send client-stream/end if its input stream is open."
        if !self.source_active || !self.playback {
            self.stop_stream(c, actions);
        }
        if !self.source_active {
            // "When a role that defines a state object becomes active in active_roles, the
            // client MUST send an update that includes that role's object."
            self.reported = None;
        }
        if activate.pairing {
            self.begin_pairing(c, now_us, actions);
        }
        self.poll_clock(c, now_us, actions);
        self.report_state(c, actions);
    }

    /// pairing.md, "Pairing PSK Flow": "the client MUST send client/pair-init followed
    /// immediately by client/pair-finalize, without waiting for a server response."
    fn begin_pairing(&mut self, c: &impl Crypto, now_us: u64, actions: &mut Vec<Action>) {
        let Ok(psk) = pairing::new_long_term_psk(c, self.store.pairing_psk()) else {
            return self.close(actions);
        };
        self.send(c, messages::pair_init(self.pairing_index), actions);
        self.send(c, messages::pair_finalize(psk.bytes()), actions);
        self.attempt = Some(Attempt {
            psk,
            deadline_us: now_us.saturating_add(PAIRING_ATTEMPT_TIMEOUT_US),
        });
    }

    /// connection.md, "Re-handshake": the two Noise messages travel as JSON inside the current
    /// channel, the prologue is the previous handshake's hash, and message 2 "is still encrypted
    /// under the pre-re-handshake transport keys".
    fn on_rehandshake(
        &mut self,
        c: &impl Crypto,
        now_us: u64,
        message_1: &[u8],
        actions: &mut Vec<Action>,
    ) {
        let Some(hash) = self.transport.as_ref().map(|t| *t.handshake_hash()) else {
            return self.close(actions);
        };
        let responder = Responder::new(
            c,
            &hash,
            self.store.identity_private(),
            &self.static_public,
            &self.server_id,
        );
        let Some((message_2, transport, category)) =
            self.answer_handshake(c, responder, message_1, false)
        else {
            return self.close(actions);
        };
        if category != PskCategory::LongTerm {
            self.unpaired_rehandshakes = self.unpaired_rehandshakes.saturating_add(1);
            if self.unpaired_rehandshakes > MAX_UNPAIRED_REHANDSHAKES {
                return self.close(actions);
            }
        }
        self.seal_json(c, messages::noise_handshake(&message_2), actions);
        if matches!(self.step, Step::Closed) {
            return;
        }
        self.transport = Some(transport);
        self.psk = category;
        self.pairing_index = 0;
        self.attempt = None;
        self.discard_pairing = false;
        self.held = true;
        // The `server/activate` that follows is due within the handshake timeout. Before the
        // first activation the provisional deadline still stands: re-keying does not extend it.
        let due = now_us.saturating_add(HANDSHAKE_TIMEOUT_US);
        self.deadline_us = Some(match (&self.step, self.deadline_us) {
            (Step::AwaitActivate, Some(provisional)) => provisional.min(due),
            _ => due,
        });
    }
}

/// `client-stream/start` for the stream's FLAC format, read back from the header it carries so
/// the announced numbers and the STREAMINFO block cannot disagree (RFC 9639, section 8.2).
fn stream_start() -> String {
    let header = flac::stream_header();
    let sample_rate =
        u32::from(header[18]) << 12 | u32::from(header[19]) << 4 | u32::from(header[20]) >> 4;
    let channels = u32::from(header[20] >> 1 & 0x07) + 1;
    let bit_depth = (u32::from(header[20] & 0x01) << 4 | u32::from(header[21]) >> 4) + 1;
    messages::client_stream_start(&header, channels, sample_rate, bit_depth)
}

/// Wipes a message's text before it is dropped.
fn wipe_text(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    wipe(&mut bytes);
}
