// ABOUTME: Linecast as a Sendspin source for Music Assistant: one thread, one listening socket on port 8928, one server at a time.
// ABOUTME: Owns the socket, the stored record (NVS namespace `sendspin`), the mDNS service and the FLAC frames; `core::sendspin` owns the protocol.

//! # What runs, and when
//!
//! Nothing, until the Settings switch is on. Turning it on (or booting with it on) starts the
//! `sendspin` thread, which listens on port 8928 and advertises `_sendspin._tcp` with TXT
//! `path=/sendspin` (connection.md, "Server Initiated Connections"). Turning it off makes the
//! thread say goodbye, withdraw the service, free its buffers and exit.
//!
//! # Memory
//!
//! - The thread's stack: 8 KiB of internal RAM, like every stack here. It runs X25519 through
//!   mbedTLS and the crate's JSON reader on messages bounded to 4 KiB and 8 levels.
//! - Receive buffer, 4,241 bytes, and send buffer, 16,434 bytes (one FLAC frame, its chunk
//!   header, the tag and the WebSocket header): one PSRAM allocation, made explicitly when the
//!   thread starts and freed when it exits.
//! - The session, its pending actions and mbedTLS's bignums during a handshake: small
//!   allocations, which this build's heap serves from internal RAM first.
//! - lwIP's listening socket and one connection.
//!
//! # Who writes the stored record
//!
//! The web server's task for the two switches ([`apply`]), and this thread for pairing
//! records. Both stacks are internal RAM, as a flash write requires, and both go through
//! `wifi_config::StringRecord`, the no-erase path. The record holds the static private key,
//! the pairing PSK and the long-term PSKs; NVS is not encrypted on this board, so someone
//! holding the board can read them from flash, as with the update token.
//!
//! # Audio
//!
//! The shared encoder runs whether or not anyone listens. A started stream takes a lease on
//! the FLAC epoch, which counts as a listener, and reads frames with its own cursor: no second
//! encoder, and the lock is held only to copy one frame. While the encoder produces MP3 (a
//! Sonos Play can select it) there are no FLAC frames, and a `start` is declined.

use std::ffi::CString;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use esp_shazam_core::flac;
use esp_shazam_core::flac_ring::{Cursor, EncodedRead, ReadError};
use esp_shazam_core::network_lifecycle::{Lease as NetworkLease, Network};
use esp_shazam_core::stream_buffer::OutputFormat;
use esp_shazam_sendspin::crypto;
use esp_shazam_sendspin::messages::{Goodbye, HelloInfo};
use esp_shazam_sendspin::pairing::{Store, MAX_TEXT_BYTES};
use esp_shazam_sendspin::session::{Action, Event, Phase, Session, Status};
use esp_shazam_sendspin::settings::{self, Change, State, View};
use esp_shazam_sendspin::ws::{self, frame_header, Incoming, Opcode, Receiver};
use esp_shazam_sendspin::{chunk, PATH, PORT, RECEIVE_BUFFER_BYTES};

use crate::device_metrics::{Sendspin as Metrics, SendspinEnd, SendspinState, CACHE};
use crate::psram::PsramBytes;
use crate::recognizer::SharedStore;
use crate::sendspin_crypto::Mbed;
use crate::stream_admission::GenerationListener;
use crate::stream_runtime::Lease;
use crate::threads::ThreadSpec;
use crate::wifi_config::{Stored, StringRecord};

const NAMESPACE: &str = "sendspin";

/// Core 1, with the encoder and the stream's threads. Priority 6: below theirs (7), so this
/// thread's encryption can never hold up the encoder or an HTTP listener, and above the
/// recognizer's (5), so a fingerprint cannot starve it.
const THREAD: ThreadSpec = ThreadSpec {
    name: c"sendspin",
    core: Core::Core1,
    priority: 6,
    stack_bytes: 8 * 1024,
};

/// One WebSocket frame header ahead of the sealed chunk, so both go out in one write.
const HEADER_ROOM: usize = 10;
const RECEIVE_BYTES: usize = RECEIVE_BUFFER_BYTES;
const SEND_BYTES: usize = HEADER_ROOM + chunk::HEADER_LEN + flac::MAX_FRAME_BYTES + 16;
/// A server gets this long to send its upgrade request, which may be this large.
const HEAD_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HEAD_BYTES: usize = 1024;
/// A message not fully written within this long ends the session: the server is gone or stalled.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// One `write` call waits this long, so the deadline above is checked between calls.
const WRITE_WAIT: Duration = Duration::from_secs(1);
/// How long one turn waits for the server's bytes. Short while streaming: a frame comes every 85 ms.
const STREAM_WAIT: Duration = Duration::from_millis(10);
const IDLE_WAIT: Duration = Duration::from_millis(50);
const ACCEPT_WAIT: Duration = Duration::from_millis(200);
const ADVERTISE_RETRY: Duration = Duration::from_secs(5);
const SIGNAL_PERIOD_US: u64 = 500_000;
const PUBLISH_PERIOD_US: u64 = 1_000_000;
/// roles/source/v1.md: "After a network stall, clients SHOULD drop buffered backlog beyond a
/// small bound and resume from live capture rather than burst stale audio."
const MAX_FRAME_AGE_US: u64 = 1_500_000;
/// Frames sent per turn, so a backlog cannot keep the thread from reading the server.
const FRAMES_PER_TURN: usize = 3;

#[derive(Clone)]
struct Context {
    songs: SharedStore,
    network: Network,
    info: HelloInfo,
}

struct Shared {
    /// The record in effect. `None` until the feature is first turned on: keys are made then.
    store: Option<Store>,
    /// `None` when the storage could not be opened: nothing can change then.
    record: Option<StringRecord>,
    context: Option<Context>,
    /// The thread exists. Changed only under this mutex, so a switch flipped while the thread
    /// is leaving either keeps it or starts a new one, never neither.
    running: bool,
    fault: Option<&'static str>,
    session: Option<Status>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    store: None,
    record: None,
    context: None,
    running: false,
    fault: None,
    session: None,
});
/// Bumped when a switch changes; the thread reloads the settings when it sees a new value.
static GENERATION: AtomicU32 = AtomicU32::new(0);

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_us() -> u64 {
    // SAFETY: ESP-IDF is initialized and its monotonic timer is available to every task.
    unsafe { sys::esp_timer_get_time() as u64 }
}

/// Loads the stored record and starts the thread when the switch is on. Call once, after the
/// stream has started. An error leaves the feature off; it never fails the boot.
pub fn init(
    partition: EspDefaultNvsPartition,
    songs: SharedStore,
    network: Network,
    mac: [u8; 6],
) -> Result<()> {
    let record = StringRecord::open(partition, NAMESPACE, true, "Sendspin record")?;
    let store = match record.read(MAX_TEXT_BYTES, Store::from_text)? {
        Stored::Text(Ok(store)) => Some(store),
        Stored::Text(Err(error)) => {
            log::warn!("sendspin: {error}; turning the feature on makes a new one");
            None
        }
        Stored::Absent | Stored::Foreign => None,
    };
    let hex = esp_shazam_core::hex_text::encode(&mac);
    // messaging.md: "in lowercase colon-separated form (e.g., aa:bb:cc:dd:ee:ff)".
    let mut mac_address = String::with_capacity(17);
    for (index, digit) in hex.chars().enumerate() {
        if index > 0 && index % 2 == 0 {
            mac_address.push(':');
        }
        mac_address.push(digit);
    }
    let info = HelloInfo {
        // Two boards on one network need telling apart; a server may rename either.
        name: format!("Linecast {}", &hex[8..]),
        product_name: "Linecast".into(),
        manufacturer: "Linecast".into(),
        software_version: env!("CARGO_PKG_VERSION").into(),
        mac_address,
    };
    let mut shared = shared();
    let enabled = store.as_ref().is_some_and(|store| store.enabled);
    shared.store = store;
    shared.record = Some(record);
    shared.context = Some(Context {
        songs,
        network,
        info,
    });
    log::info!("sendspin: {}", if enabled { "on" } else { "off" });
    if enabled {
        start_thread(&mut shared)?;
    }
    Ok(())
}

fn start_thread(shared: &mut Shared) -> Result<()> {
    if shared.running {
        return Ok(());
    }
    shared.fault = None;
    shared.running = true;
    THREAD.spawn(run).inspect_err(|_| {
        shared.running = false;
        shared.fault = Some("the thread could not start");
    })
}

/// `GET /api/sendspin`.
pub fn status_json() -> String {
    let shared = shared();
    settings::status_json(&View {
        enabled: shared.store.as_ref().is_some_and(|store| store.enabled),
        // What a new record starts with, so the page shows the same before and after first use.
        unpaired_access: shared
            .store
            .as_ref()
            .is_none_or(|store| store.unpaired_access),
        fault: shared.fault,
        paired_servers: shared
            .store
            .as_ref()
            .map_or(0, |store| store.records().len()),
        session: shared.session,
    })
}

/// `POST /api/sendspin`: stores the change, then puts it into effect. On an error nothing
/// changed. Runs on the web server's task.
pub fn apply(change: Change) -> Result<String> {
    {
        let mut shared = shared();
        let mut store = match &shared.store {
            Some(store) => store.clone(),
            // First use: a static key and a pairing PSK from the hardware generator.
            None => Store::generate(&Mbed::new())
                .map_err(|_| anyhow!("the random number generator failed"))?,
        };
        if let Some(enabled) = change.enabled {
            store.enabled = enabled;
        }
        if let Some(unpaired_access) = change.unpaired_access {
            store.unpaired_access = unpaired_access;
        }
        if shared.store.as_ref() != Some(&store) {
            shared
                .record
                .as_mut()
                .ok_or_else(|| anyhow!("the Sendspin record's storage is unavailable"))?
                .replace(store.to_text())?;
            let enabled = store.enabled;
            shared.store = Some(store);
            GENERATION.fetch_add(1, Ordering::Release);
            if enabled {
                // The change is stored and in effect. A thread that cannot start shows as
                // `fault` in the status this returns; it is not "nothing changed".
                if let Err(error) = start_thread(&mut shared) {
                    log::error!("sendspin: {error:#}");
                }
            }
        }
    }
    Ok(status_json())
}

/// Applies a pairing change to the record in effect and stores it. Runs on the Sendspin thread.
fn persist(change: impl FnOnce(&mut Store)) {
    let mut shared = shared();
    let shared = &mut *shared;
    let (Some(store), Some(record)) = (shared.store.as_mut(), shared.record.as_mut()) else {
        return;
    };
    change(store);
    match record.replace(store.to_text()) {
        Ok(()) => log::info!(
            "sendspin: pairing records stored ({})",
            store.records().len()
        ),
        // In effect until the next boot; the server will offer pairing again after that.
        Err(error) => log::error!("sendspin: pairing records not stored: {error:#}"),
    }
}

/// The record when the switch is on.
fn enabled_store() -> Option<Store> {
    shared().store.clone().filter(|store| store.enabled)
}

/// Marks the thread as gone if the switch is still off. Decided and recorded in one critical
/// section, so [`apply`] either sees a running thread or starts a new one, never neither. The
/// caller has already withdrawn the service and closed its socket, so a new thread started
/// right after this cannot be undone by the old one.
fn leave_if_disabled() -> bool {
    let mut shared = shared();
    if shared.store.as_ref().is_some_and(|store| store.enabled) {
        return false;
    }
    shared.running = false;
    shared.session = None;
    true
}

fn stop_with_fault(what: &'static str) {
    log::error!("sendspin: cannot run: {what}");
    let mut shared = shared();
    shared.running = false;
    shared.session = None;
    shared.fault = Some(what);
    drop(shared);
    CACHE.publish_sendspin(Some(Metrics {
        observed_device_us: now_us(),
        state: SendspinState::Fault,
        paired: false,
        sessions: 0,
        refused: 0,
        chunks: 0,
        chunk_bytes: 0,
        skipped_frames: 0,
        last_end: SendspinEnd::None,
        clock_error_us: 0,
        stack_free_bytes: stack_free_bytes(),
    }));
}

fn stack_free_bytes() -> u32 {
    // SAFETY: a null handle measures the calling task; ESP-IDF reports bytes.
    unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) }
}

#[derive(Default)]
struct Counters {
    sessions: u32,
    refused: u32,
    chunks: u64,
    chunk_bytes: u64,
    skipped_frames: u32,
    last_end: Option<SendspinEnd>,
    published_us: u64,
}

impl Counters {
    /// Publishes the session's status to the pages and the counters to `/api/metrics`.
    fn publish(&mut self, status: Option<Status>, force: bool) {
        let now = now_us();
        if !force && now.saturating_sub(self.published_us) < PUBLISH_PERIOD_US {
            return;
        }
        self.published_us = now;
        if let Ok(mut shared) = SHARED.try_lock() {
            shared.session = status;
        }
        let state = match settings::state(true, None, status) {
            State::Connecting => SendspinState::Connecting,
            State::Connected => SendspinState::Connected,
            State::Streaming => SendspinState::Streaming,
            State::Fault => SendspinState::Fault,
            State::Off | State::Listening => SendspinState::Listening,
        };
        CACHE.publish_sendspin(Some(Metrics {
            observed_device_us: now,
            state,
            paired: status.is_some_and(|status| status.paired),
            sessions: self.sessions,
            refused: self.refused,
            chunks: self.chunks,
            chunk_bytes: self.chunk_bytes,
            skipped_frames: self.skipped_frames,
            last_end: self.last_end.unwrap_or(SendspinEnd::None),
            clock_error_us: status.filter(|status| status.synced).map_or(0, |status| {
                status.clock_error_us.clamp(0, i64::from(u32::MAX)) as u32
            }),
            stack_free_bytes: stack_free_bytes(),
        }));
    }
}

/// Adds the `_sendspin._tcp` service; whether it is there afterwards.
fn advertise(name: &str) -> bool {
    let (Ok(path), Ok(name)) = (CString::new(PATH), CString::new(name)) else {
        return false;
    };
    // connection.md: "TXT record: path key specifying the WebSocket endpoint, REQUIRED" and
    // "name key specifying the friendly name of the client (OPTIONAL)", which "SHOULD match
    // the name the client sends in client/hello".
    let mut txt = [
        sys::mdns_txt_item_t {
            key: c"path".as_ptr(),
            value: path.as_ptr(),
        },
        sys::mdns_txt_item_t {
            key: c"name".as_ptr(),
            value: name.as_ptr(),
        },
    ];
    // SAFETY: every string is NUL-terminated and outlives the call, which copies them. The
    // mDNS component was started at boot; a null instance name uses its default, "Linecast".
    let code = unsafe {
        sys::mdns_service_add(
            std::ptr::null(),
            c"_sendspin".as_ptr(),
            c"_tcp".as_ptr(),
            PORT,
            txt.as_mut_ptr(),
            txt.len(),
        )
    };
    if code != sys::ESP_OK {
        log::warn!("sendspin: mDNS service not added ({code}); retrying");
    }
    code == sys::ESP_OK
}

fn withdraw() {
    // SAFETY: static NUL-terminated strings; removing a service that is not there is an error
    // code, not a fault.
    unsafe { sys::mdns_service_remove(c"_sendspin".as_ptr(), c"_tcp".as_ptr()) };
}

fn run() {
    let crypto = Mbed::new();
    // The binding to mbedTLS has never run on this board before its first use here: prove it
    // against published answers before any handshake depends on it.
    if let Err(what) = crypto::self_test(&crypto) {
        return stop_with_fault(what);
    }
    // One PSRAM allocation holds both buffers.
    let Ok(mut buffers) = PsramBytes::try_new(RECEIVE_BYTES + SEND_BYTES) else {
        return stop_with_fault("no PSRAM for the buffers");
    };
    let (receive, send) = buffers.as_mut_slice().split_at_mut(RECEIVE_BYTES);
    let Some(context) = shared().context.clone() else {
        return stop_with_fault("not initialized");
    };
    let mut listener = GenerationListener::new(SocketAddr::from(([0, 0, 0, 0], PORT)));
    let mut counters = Counters::default();
    let mut advertised = false;
    let mut next_advertise = Instant::now();
    log::info!("sendspin: listening");
    loop {
        // The generation is read before the record, so the record is that generation's or a
        // later one's: a change that lands in between is seen again inside `serve`.
        let current = GENERATION.load(Ordering::Acquire);
        let Some(store) = enabled_store() else {
            if advertised {
                withdraw();
                advertised = false;
            }
            // Dropping the listener closes its socket.
            listener = GenerationListener::new(SocketAddr::from(([0, 0, 0, 0], PORT)));
            CACHE.publish_sendspin(None);
            if leave_if_disabled() {
                break;
            }
            continue;
        };
        if !advertised && Instant::now() >= next_advertise {
            advertised = advertise(&context.info.name);
            next_advertise = Instant::now() + ADVERTISE_RETRY;
        }
        match listener.accept(&context.network) {
            Ok(Some((socket, peer, lease))) => {
                let mut seen = current;
                let end = serve(
                    socket,
                    lease,
                    store,
                    &context,
                    &crypto,
                    receive,
                    send,
                    &mut listener,
                    &mut counters,
                    &mut seen,
                );
                counters.last_end = Some(end);
                // The reason is the number of its place in `SendspinEnd`; `/api/metrics` names it.
                log::info!(
                    "sendspin: {peer} ended: reason={} chunks={} stack_free={}",
                    end as u8,
                    counters.chunks,
                    stack_free_bytes()
                );
                if !crypto.healthy() {
                    if advertised {
                        withdraw();
                    }
                    return stop_with_fault("sha256");
                }
                counters.publish(None, true);
            }
            Ok(None) => {
                counters.publish(None, false);
                std::thread::sleep(ACCEPT_WAIT);
            }
            Err(error) => {
                log::warn!("sendspin: accept failed: {error}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    log::info!("sendspin: off");
}

/// Writes all of `bytes` within [`SEND_TIMEOUT`]. `write_all` alone has no overall limit: lwIP
/// returns a partial count when its timeout expires, so a peer that takes a byte now and then
/// would hold the thread, and with it the session's deadlines and the Settings switch.
#[inline(never)]
fn send_all(socket: &mut TcpStream, mut bytes: &[u8]) -> std::io::Result<()> {
    let deadline = Instant::now() + SEND_TIMEOUT;
    while !bytes.is_empty() {
        if Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        match socket.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(error) if timed_out(&error) || error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

// Called from many places in `serve`; one copy keeps that function small.
#[inline(never)]
fn write_frame(socket: &mut TcpStream, opcode: Opcode, payload: &[u8]) -> std::io::Result<()> {
    let (header, n) = frame_header(opcode, payload.len());
    // One write, so a small message is one TCP segment.
    let mut frame = Vec::with_capacity(n + payload.len());
    frame.extend_from_slice(&header[..n]);
    frame.extend_from_slice(payload);
    send_all(socket, &frame)
}

fn timed_out(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// RFC 6455 section 7.1.1: after its Close frame the server waits for the client's before
/// dropping the connection. Without the wait aiosendspin logs every goodbye as an abnormal
/// close (code 1006), as `scripts/sendspin-interop` showed.
fn close(socket: &mut TcpStream) {
    if write_frame(socket, Opcode::Close, &1000u16.to_be_bytes()).is_err() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut scratch = [0u8; 64];
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    while Instant::now() < deadline {
        match socket.read(&mut scratch) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if timed_out(&error) => {}
            Err(_) => return,
        }
    }
}

/// Reads the upgrade request and answers it. `Ok` is how many bytes after the request head are
/// already in `receive`, moved to its start.
fn upgrade(
    socket: &mut TcpStream,
    crypto: &Mbed,
    receive: &mut [u8],
) -> Result<usize, SendspinEnd> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut filled = 0;
    let head_end = loop {
        if let Some(end) = ws::head_end(&receive[..filled]) {
            break end;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if filled >= MAX_HEAD_BYTES || remaining.is_zero() {
            let _ = send_all(socket, ws::refusal(400).as_bytes());
            return Err(SendspinEnd::Refused);
        }
        let _ = socket.set_read_timeout(Some(remaining.max(Duration::from_millis(10))));
        match socket.read(&mut receive[filled..MAX_HEAD_BYTES]) {
            Ok(0) => return Err(SendspinEnd::Peer),
            Ok(n) => filled += n,
            Err(error) if timed_out(&error) => {}
            Err(_) => return Err(SendspinEnd::Receive),
        }
    };
    match ws::upgrade(crypto, &receive[..head_end], PATH) {
        Ok(response) => {
            send_all(socket, response.as_bytes()).map_err(|_| SendspinEnd::Send)?;
        }
        Err(error) => {
            log::warn!("sendspin: upgrade refused: HTTP {}", error.status());
            let _ = send_all(socket, ws::refusal(error.status()).as_bytes());
            return Err(SendspinEnd::Refused);
        }
    }
    receive.copy_within(head_end..filled, 0);
    Ok(filled - head_end)
}

/// The FLAC frames of one started stream.
struct Feed {
    lease: Lease,
    cursor: Cursor,
    /// Frames are renumbered from zero, as for an HTTP listener that joins mid-stream.
    number: u32,
}

enum Fed {
    Frame { len: usize, capture_us: u64 },
    Empty,
    Skipped(u32),
    Lost,
}

impl Feed {
    /// `None` while the encoder is unhealthy or producing MP3.
    fn open() -> Option<Self> {
        let lease = crate::stream::flac_lease()?;
        let cursor = lease.epoch.ring.lock().ok()?.cursor_now();
        Some(Self {
            lease,
            cursor,
            number: 0,
        })
    }

    /// Copies the next whole frame into `out`, which holds the longest frame.
    fn next(&mut self, out: &mut [u8], now_us: u64) -> Fed {
        if self.lease.epoch.retired() {
            return Fed::Lost;
        }
        let Ok(ring) = self.lease.epoch.ring.lock() else {
            return Fed::Lost;
        };
        let (bytes, capture_us) = match ring.read(&mut self.cursor, out) {
            Ok(EncodedRead {
                bytes,
                receipt: Some(receipt),
            }) if bytes > 0 => (bytes, receipt.metadata.source.oldest_accepted_us),
            Ok(_) => return Fed::Empty,
            // Lapped by the encoder, or too far behind live capture: resume from the newest frame.
            Err(ReadError::Overwritten) => {
                return match ring.catch_up(&mut self.cursor) {
                    Ok(passed) => Fed::Skipped(passed.min(u64::from(u32::MAX)) as u32),
                    Err(_) => Fed::Lost,
                };
            }
            // The encoder restarted after a capture gap: the same stream format, a new ring era.
            Err(ReadError::GenerationChanged) => {
                self.cursor = ring.cursor_now();
                return Fed::Skipped(0);
            }
            Err(ReadError::InvalidOffset) => return Fed::Lost,
        };
        if now_us.saturating_sub(capture_us) > MAX_FRAME_AGE_US {
            let passed = ring.catch_up(&mut self.cursor).unwrap_or(0);
            return Fed::Skipped(1 + passed.min(u64::from(u32::MAX) - 1) as u32);
        }
        drop(ring);
        match crate::stream_codec::prepare_listener_frame(
            OutputFormat::Flac,
            out,
            bytes,
            self.number,
        ) {
            Ok(len) => {
                self.number = self.number.wrapping_add(1);
                Fed::Frame { len, capture_us }
            }
            Err(_) => Fed::Skipped(1),
        }
    }
}

fn audio_present(context: &Context, previous: bool) -> bool {
    // The page's handlers and the recognizer hold this lock briefly; a busy turn keeps the
    // last answer.
    match context.songs.try_lock() {
        Ok(songs) => songs.audio_present(Instant::now()),
        Err(_) => previous,
    }
}

/// One connection, from the upgrade request to its end.
#[allow(clippy::too_many_arguments)]
fn serve(
    mut socket: TcpStream,
    lease: NetworkLease,
    store: Store,
    context: &Context,
    crypto: &Mbed,
    receive: &mut [u8],
    send: &mut [u8],
    listener: &mut GenerationListener,
    counters: &mut Counters,
    seen: &mut u32,
) -> SendspinEnd {
    let _ = socket.set_nodelay(true);
    let _ = socket.set_write_timeout(Some(WRITE_WAIT));
    let leftover = match upgrade(&mut socket, crypto, receive) {
        Ok(leftover) => leftover,
        Err(end) => {
            counters.refused = counters.refused.saturating_add(1);
            return end;
        }
    };
    counters.sessions = counters.sessions.saturating_add(1);
    let mut receiver = Receiver::new();
    receiver.advance(leftover);
    let mut signal = audio_present(context, false);
    let mut actions = Vec::new();
    let mut session = Session::start(
        crypto,
        now_us(),
        store,
        context.info.clone(),
        signal,
        &mut actions,
    );
    let mut feed: Option<Feed> = None;
    let mut opening = false;
    let mut settings_changed = false;
    let mut wait = Duration::ZERO;
    let mut next_signal_us = 0;
    let mut reported: Option<Status> = None;
    let frame_at = HEADER_ROOM + chunk::HEADER_LEN;
    loop {
        for action in actions.drain(..) {
            let sent = match action {
                Action::SendText(text) => write_frame(&mut socket, Opcode::Text, text.as_bytes()),
                Action::SendBinary(message) => write_frame(&mut socket, Opcode::Binary, &message),
                Action::OpenStream => {
                    opening = true;
                    Ok(())
                }
                Action::CloseStream => {
                    opening = false;
                    feed = None;
                    Ok(())
                }
                Action::Remember { server_id, psk } => {
                    persist(|store| store.remember(&server_id, psk));
                    Ok(())
                }
                Action::Forget { server_id } => {
                    persist(|store| {
                        store.forget(&server_id);
                    });
                    Ok(())
                }
                Action::Close => {
                    close(&mut socket);
                    return if settings_changed {
                        SendspinEnd::Settings
                    } else {
                        SendspinEnd::Session
                    };
                }
            };
            if sent.is_err() {
                return SendspinEnd::Send;
            }
        }
        if opening {
            opening = false;
            feed = Feed::open();
            let event = if feed.is_some() {
                Event::StreamOpened
            } else {
                Event::StreamRefused
            };
            session.handle(crypto, now_us(), event, &mut actions);
            continue;
        }
        let status = session.status();
        if status.phase == Phase::Closed || !crypto.healthy() {
            // Sealing a chunk failed, which closes the session without an action.
            return SendspinEnd::Session;
        }
        let changed = reported != Some(status);
        reported = Some(status);
        counters.publish(Some(status), changed);

        let generation = GENERATION.load(Ordering::Acquire);
        if generation != *seen {
            *seen = generation;
            settings_changed = true;
            let event = match shared().store.as_ref() {
                Some(store) if store.enabled => Event::Settings {
                    unpaired_access: store.unpaired_access,
                },
                // messaging.md: 'user_request' - "user explicitly requested to disconnect".
                _ => Event::Shutdown(Goodbye::UserRequest),
            };
            session.handle(crypto, now_us(), event, &mut actions);
            continue;
        }
        if !context.network.is_current(lease) {
            return SendspinEnd::Network;
        }
        // One server at a time: another that connects meanwhile is told so and dropped.
        if let Ok(Some((mut other, peer, _))) = listener.accept(&context.network) {
            log::info!("sendspin: {peer} refused: a server is already connected");
            let _ = other.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = other.write(ws::refusal(503).as_bytes());
            counters.refused = counters.refused.saturating_add(1);
        }

        if let Some(active) = feed.as_mut() {
            for _ in 0..FRAMES_PER_TURN {
                let out = &mut send[frame_at..frame_at + flac::MAX_FRAME_BYTES];
                match active.next(out, now_us()) {
                    Fed::Frame { len, capture_us } => {
                        let Some(sealed) =
                            session.seal_chunk(crypto, capture_us, &mut send[HEADER_ROOM..], len)
                        else {
                            // A re-handshake is in progress: this frame is not sent.
                            counters.skipped_frames = counters.skipped_frames.saturating_add(1);
                            break;
                        };
                        let (header, n) = frame_header(Opcode::Binary, sealed);
                        let start = HEADER_ROOM - n;
                        send[start..HEADER_ROOM].copy_from_slice(&header[..n]);
                        if send_all(&mut socket, &send[start..HEADER_ROOM + sealed]).is_err() {
                            return SendspinEnd::Send;
                        }
                        counters.chunks += 1;
                        counters.chunk_bytes += len as u64;
                    }
                    Fed::Empty => break,
                    Fed::Skipped(frames) => {
                        counters.skipped_frames = counters.skipped_frames.saturating_add(frames);
                    }
                    Fed::Lost => {
                        feed = None;
                        session.handle(crypto, now_us(), Event::StreamLost, &mut actions);
                        break;
                    }
                }
            }
        }

        let wanted = if feed.is_some() {
            STREAM_WAIT
        } else {
            IDLE_WAIT
        };
        if wait != wanted {
            wait = wanted;
            let _ = socket.set_read_timeout(Some(wait));
        }
        let space = receiver.space(receive);
        if space.is_empty() {
            // The decoder always leaves room after asking for more; never read into nothing,
            // which would look like the server closing.
            return SendspinEnd::ProtocolError;
        }
        match socket.read(space) {
            Ok(0) => return SendspinEnd::Peer,
            Ok(n) => receiver.advance(n),
            Err(error) if timed_out(&error) => {}
            Err(_) => return SendspinEnd::Receive,
        }
        // The receive time of everything this read delivered (messaging.md, "Receive
        // timestamps"): taken at once, before any message is decrypted.
        let now = now_us();
        loop {
            match receiver.next(receive) {
                Ok(Some(Incoming::Text(range))) => {
                    session.handle(crypto, now, Event::Text(&receive[range]), &mut actions);
                }
                Ok(Some(Incoming::Binary(range))) => {
                    session.handle(
                        crypto,
                        now,
                        Event::Binary(&mut receive[range]),
                        &mut actions,
                    );
                }
                Ok(Some(Incoming::Ping(range))) => {
                    if write_frame(&mut socket, Opcode::Pong, &receive[range]).is_err() {
                        return SendspinEnd::Send;
                    }
                    session.handle(crypto, now, Event::Alive, &mut actions);
                }
                Ok(Some(Incoming::Pong)) => {
                    session.handle(crypto, now, Event::Alive, &mut actions);
                }
                Ok(Some(Incoming::Close(_))) => {
                    let _ = write_frame(&mut socket, Opcode::Close, &1000u16.to_be_bytes());
                    return SendspinEnd::Peer;
                }
                Ok(None) => break,
                Err(_) => {
                    log::warn!("sendspin: WebSocket framing error");
                    // RFC 6455 section 7.4.1: 1002, protocol error.
                    let _ = write_frame(&mut socket, Opcode::Close, &1002u16.to_be_bytes());
                    return SendspinEnd::ProtocolError;
                }
            }
        }
        if now >= next_signal_us {
            next_signal_us = now + SIGNAL_PERIOD_US;
            signal = audio_present(context, signal);
            session.handle(crypto, now, Event::Signal(signal), &mut actions);
        }
        session.handle(crypto, now, Event::Tick, &mut actions);
    }
}
