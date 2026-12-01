// ABOUTME: Decides what Wi-Fi setup does next: validates credentials, runs one connection trial at a time
// ABOUTME: and commits only what connected and was written. Pure logic; the firmware supplies every event.

//! The firmware owns the serial port, the station, the stored record and the clock. It turns what
//! happens there into [`Event`]s and carries out the [`Action`]s that [`Controller::handle`]
//! returns, in order.
//!
//! New credentials are tried before they replace anything. The committed credentials change at
//! one point only: a [`Event::Persisted`] report for the live trial, after that trial connected.
//! Every other outcome leaves the old credentials in effect.
//!
//! The same serial link carries the choice about over-the-air updates. The controller answers
//! "read the setting" from what it was last told, and hands "set" to the firmware, which makes
//! the token and stores the setting before anything is answered. Neither touches a trial.

use crate::improv::{self, Command, EncodeError, ErrorCode, Response, Rpc, State};
use crate::ota_auth::{Setting, Status};
use std::fmt;
use std::net::Ipv4Addr;

/// An SSID is at most 32 bytes (IEEE 802.11).
pub const MAX_SSID_BYTES: usize = 32;
/// A WPA2 passphrase is at most 63 characters, or 64 hexadecimal digits of key.
pub const MAX_PASSWORD_BYTES: usize = 64;
/// A trial that has not connected by now has failed.
pub const TRIAL_TIMEOUT_MS: u64 = 30_000;
/// A scan reports this many networks at most.
pub const MAX_SCAN_RESULTS: usize = 32;
/// A longer address is left out of the reply, so that the reply always fits one frame.
pub const MAX_URL_BYTES: usize = 128;
/// The station gets this many connection attempts in one trial.
pub const TRIAL_ATTEMPTS: u32 = 3;
/// The firmware reports a trial failed after this long without an address. The reference client
/// waits 30 s for the result of a Wi-Fi settings command and must hear the failure before then;
/// [`TRIAL_TIMEOUT_MS`] stays the controller's own bound for a firmware that never reports.
pub const TRIAL_GIVE_UP_MS: u64 = 20_000;

/// The board's name on the network: unique per board, so two boards never claim one mDNS name.
pub fn hostname(station_mac: &[u8; 6]) -> String {
    let mut name = String::from("esp-shazam-");
    for byte in station_mac {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Where the dashboard answers once the station holds `address`. The setup client gets the
/// address, not the mDNS name, so success does not depend on the computer resolving `.local`.
pub fn dashboard_url(address: Ipv4Addr) -> String {
    format!("http://{address}")
}

/// Why an SSID and password were refused. No variant carries a byte of either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialError {
    EmptySsid,
    SsidTooLong,
    PasswordTooLong,
    NotUtf8,
    /// The station configuration holds NUL-terminated strings.
    ContainsNul,
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CredentialError::EmptySsid => write!(f, "network name is empty"),
            CredentialError::SsidTooLong => {
                write!(f, "network name exceeds {MAX_SSID_BYTES} bytes")
            }
            CredentialError::PasswordTooLong => {
                write!(f, "password exceeds {MAX_PASSWORD_BYTES} bytes")
            }
            CredentialError::NotUtf8 => write!(f, "credentials are not UTF-8"),
            CredentialError::ContainsNul => write!(f, "credentials contain a NUL byte"),
        }
    }
}

impl std::error::Error for CredentialError {}

/// A validated SSID and password. An empty password means an open network.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    ssid: String,
    password: String,
}

impl Credentials {
    /// The limits count bytes, as the station configuration does.
    pub fn new(ssid: &str, password: &str) -> Result<Self, CredentialError> {
        if ssid.is_empty() {
            return Err(CredentialError::EmptySsid);
        }
        if ssid.len() > MAX_SSID_BYTES {
            return Err(CredentialError::SsidTooLong);
        }
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(CredentialError::PasswordTooLong);
        }
        if ssid.contains('\0') || password.contains('\0') {
            return Err(CredentialError::ContainsNul);
        }
        Ok(Self {
            ssid: ssid.to_owned(),
            password: password.to_owned(),
        })
    }

    /// Validates bytes from the serial port or from the stored record.
    pub fn from_bytes(ssid: &[u8], password: &[u8]) -> Result<Self, CredentialError> {
        // Judge the sizes first, so that an oversized field is never scanned or copied.
        if ssid.len() > MAX_SSID_BYTES {
            return Err(CredentialError::SsidTooLong);
        }
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(CredentialError::PasswordTooLong);
        }
        let ssid = std::str::from_utf8(ssid).map_err(|_| CredentialError::NotUtf8)?;
        let password = std::str::from_utf8(password).map_err(|_| CredentialError::NotUtf8)?;
        Self::new(ssid, password)
    }

    /// The station configuration that firmware before runtime provisioning left in the Wi-Fi
    /// driver's own storage: fixed-width fields, NUL-padded unless full. `None` when there is no
    /// usable network name.
    pub fn from_driver_fields(ssid: &[u8; 32], password: &[u8; 64]) -> Option<Self> {
        fn text(field: &[u8]) -> &[u8] {
            let end = field.iter().position(|&byte| byte == 0);
            &field[..end.unwrap_or(field.len())]
        }
        Self::from_bytes(text(ssid), text(password)).ok()
    }

    pub fn ssid(&self) -> &str {
        &self.ssid
    }

    pub fn password(&self) -> &str {
        &self.password
    }
}

// Written by hand so that no log line or assertion message can print a network name or password.
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Credentials {{ ssid: <redacted>, password: <redacted> }}"
        )
    }
}

/// The four strings of the Improv "device information" result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    strings: Vec<String>,
}

impl DeviceInfo {
    /// Refuses strings that would not fit one frame, so the reply can always be sent.
    pub fn new(
        firmware: &str,
        version: &str,
        hardware: &str,
        device_name: &str,
    ) -> Result<Self, EncodeError> {
        let strings = [firmware, version, hardware, device_name]
            .map(str::to_owned)
            .to_vec();
        let info = Self { strings };
        improv::encode(&info.response())?;
        Ok(info)
    }

    fn response(&self) -> Response {
        Response::RpcResult {
            command: Rpc::DeviceInfo,
            strings: self.strings.clone(),
        }
    }
}

/// One network seen by a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// Signal strength in dBm.
    pub rssi: i8,
    pub auth_required: bool,
}

/// Names one connection trial. The firmware returns it with every report about that trial, which
/// is how a report about a replaced trial is told apart from one about the live trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrialId(u32);

impl TrialId {
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// Something that happened outside the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The serial decoder produced a command.
    Command(Command),
    /// The serial decoder rejected a complete frame.
    DecodeFailed(improv::DecodeError),
    /// The time, from any monotonic millisecond clock. The trial timeout is judged on ticks only.
    Tick {
        now_ms: u64,
    },
    /// The trial's station has an address. `url` is the board's dashboard at that address.
    TrialConnected {
        trial: TrialId,
        url: String,
    },
    TrialFailed {
        trial: TrialId,
    },
    /// The trial's credentials are the stored record now.
    Persisted {
        trial: TrialId,
    },
    /// The write was rejected; the stored record is what it was before.
    PersistFailed {
        trial: TrialId,
    },
    ScanFinished(Vec<Network>),
    ScanFailed,
    /// The committed network has an address.
    Online {
        url: String,
    },
    Offline,
    /// The ordinary runtime owns the station from here on, so it cannot be handed to a trial:
    /// new credentials need a restart into setup mode.
    RuntimeStarted,
    /// The update setting was stored and is in effect. Turning updates on carries the new token.
    UpdatesSet(Setting),
    /// The write was rejected; the update setting is what it was before.
    UpdatesNotSet,
}

/// Something the firmware must do. Actions from one event are carried out in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send this packet to the serial client.
    Reply(Response),
    /// Try to connect with these credentials. Answer with `TrialConnected` or `TrialFailed`.
    StartTrial {
        trial: TrialId,
        credentials: Credentials,
    },
    /// Write these credentials as the stored record. Answer with `Persisted` or `PersistFailed`.
    Persist {
        trial: TrialId,
        credentials: Credentials,
    },
    /// Stop using this trial's credentials. The committed credentials, if any, stay in effect.
    AbandonTrial { trial: TrialId },
    /// Scan for networks. Answer with `ScanFinished` or `ScanFailed`.
    StartScan,
    /// The board is configured and connected: go on to the ordinary runtime.
    SetupComplete,
    /// Keep these credentials across a restart and restart the board. It is always the last
    /// action, after the reply that tells the client a trial is coming. Setup mode feeds the
    /// credentials back as a Wi-Fi settings command, so they are tried once and nothing untried
    /// reaches the stored record.
    RestartIntoSetup { credentials: Credentials },
    /// Turn over-the-air updates on, with a new token, or off, and store that. Answer with
    /// `UpdatesSet` or `UpdatesNotSet`.
    SetUpdates { on: bool },
}

/// What the firmware does next with the trial's station.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialStep {
    Wait,
    /// Start another connection attempt.
    Retry,
    /// Report `TrialFailed`.
    GiveUp,
}

/// Bounds one trial's connection attempts, so that a wrong password is reported in seconds and
/// always before the client stops waiting. Time is monotonic milliseconds.
#[derive(Debug)]
pub struct TrialWatch {
    started_ms: u64,
    failed_attempts: u32,
}

impl TrialWatch {
    pub fn new(now_ms: u64) -> Self {
        Self {
            started_ms: now_ms,
            failed_attempts: 0,
        }
    }

    /// The station reported that a connection attempt ended without joining.
    pub fn attempt_failed(&mut self, now_ms: u64) -> TrialStep {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        match self.tick(now_ms) {
            TrialStep::Wait => TrialStep::Retry,
            step => step,
        }
    }

    /// Call while the station has no address.
    pub fn tick(&self, now_ms: u64) -> TrialStep {
        let waited = now_ms.saturating_sub(self.started_ms);
        if self.failed_attempts >= TRIAL_ATTEMPTS || waited >= TRIAL_GIVE_UP_MS {
            TrialStep::GiveUp
        } else {
            TrialStep::Wait
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the station. `deadline_ms` is set by the first tick of the trial.
    Connecting { deadline_ms: Option<u64> },
    /// Connected; waiting for the write. The write cannot be recalled, so nothing replaces or
    /// times out a trial in this phase.
    Persisting,
}

#[derive(Debug)]
struct Trial {
    id: TrialId,
    credentials: Credentials,
    phase: Phase,
    url: Option<String>,
}

/// The provisioning state machine. See the module documentation.
#[derive(Debug)]
pub struct Controller {
    info: DeviceInfo,
    committed: Option<Credentials>,
    trial: Option<Trial>,
    next_trial: u32,
    /// The dashboard address of the committed network, while it is online.
    url: Option<String>,
    /// The error state the client was last told.
    error: ErrorCode,
    scanning: bool,
    runtime: bool,
    restart_requested: bool,
    /// The update setting as the firmware last reported it, without the token.
    updates: Status,
}

impl Controller {
    /// `stored` is the record loaded at boot, if there is one. `updates` is the update setting
    /// in effect at boot.
    pub fn new(info: DeviceInfo, stored: Option<Credentials>, updates: Status) -> Self {
        Self {
            info,
            committed: stored,
            trial: None,
            next_trial: 0,
            url: None,
            error: ErrorCode::None,
            scanning: false,
            runtime: false,
            restart_requested: false,
            updates,
        }
    }

    /// Whether the board accepts over-the-air updates, as the "read the setting" reply says it.
    pub fn updates(&self) -> Status {
        self.updates
    }

    /// Whether the board has committed credentials. `/api/health` reports this value, and
    /// [`Controller::state`] agrees with it whenever no trial is running.
    pub fn is_provisioned(&self) -> bool {
        self.committed.is_some()
    }

    /// The credentials in effect: the stored record as of the last successful write.
    pub fn committed(&self) -> Option<&Credentials> {
        self.committed.as_ref()
    }

    /// The Improv "current state". A board restarting to try new credentials is provisioning.
    pub fn state(&self) -> State {
        if self.trial.is_some() || self.restart_requested {
            State::Provisioning
        } else if self.is_provisioned() {
            State::Provisioned
        } else {
            State::Ready
        }
    }

    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        let mut actions = Vec::new();
        match event {
            Event::Command(command) => self.command(command, &mut actions),
            Event::DecodeFailed(_) => self.report(ErrorCode::InvalidRpc, &mut actions),
            Event::Tick { now_ms } => self.tick(now_ms, &mut actions),
            Event::TrialConnected { trial, url } => {
                if let Some(live) = self.live(trial, false) {
                    live.phase = Phase::Persisting;
                    live.url = bounded_url(url);
                    actions.push(Action::Persist {
                        trial,
                        credentials: live.credentials.clone(),
                    });
                }
            }
            Event::TrialFailed { trial } => {
                if self.live(trial, false).is_some() {
                    self.end_trial(ErrorCode::UnableToConnect, &mut actions);
                }
            }
            Event::Persisted { trial } => {
                if self.live(trial, true).is_some() {
                    if let Some(done) = self.trial.take() {
                        self.committed = Some(done.credentials);
                        self.url = done.url;
                    }
                    actions.push(self.state_reply());
                    actions.push(self.url_result(Rpc::WifiSettings));
                    actions.push(Action::SetupComplete);
                }
            }
            Event::PersistFailed { trial } => {
                if self.live(trial, true).is_some() {
                    self.end_trial(ErrorCode::Unknown, &mut actions);
                }
            }
            Event::ScanFinished(networks) => {
                if std::mem::take(&mut self.scanning) {
                    scan_replies(&networks, &mut actions);
                }
            }
            Event::ScanFailed => {
                if std::mem::take(&mut self.scanning) {
                    self.report(ErrorCode::Unknown, &mut actions);
                }
            }
            Event::Online { url } => self.url = bounded_url(url),
            Event::Offline => self.url = None,
            Event::RuntimeStarted => {
                self.runtime = true;
                if matches!(&self.trial, Some(trial) if trial.phase != Phase::Persisting) {
                    self.end_trial(ErrorCode::UnableToConnect, &mut actions);
                }
            }
            Event::UpdatesSet(setting) => {
                self.updates = setting.status();
                let mut strings = vec![self.updates.as_str().to_owned()];
                // The one place a token leaves the board: the reply to the person who holds
                // the cable and just turned updates on.
                if let Setting::On(token) = &setting {
                    strings.push(token.expose_secret().to_owned());
                }
                actions.push(Action::Reply(Response::RpcResult {
                    command: Rpc::SetUpdates,
                    strings,
                }));
            }
            Event::UpdatesNotSet => self.report(ErrorCode::Unknown, &mut actions),
        }
        actions
    }

    fn command(&mut self, command: Command, actions: &mut Vec<Action>) {
        if self.restart_requested {
            // The board is about to restart; a reply now would only confuse the client.
            return;
        }
        // The specification clears the error state when a command arrives.
        if self.error != ErrorCode::None {
            self.error = ErrorCode::None;
            actions.push(Action::Reply(Response::ErrorState(ErrorCode::None)));
        }
        match command {
            Command::WifiSettings { ssid, password } => {
                match Credentials::from_bytes(&ssid, &password) {
                    Ok(credentials) => self.offer(credentials, actions),
                    Err(_) => self.report(ErrorCode::InvalidRpc, actions),
                }
            }
            Command::RequestCurrentState => {
                actions.push(self.state_reply());
                // A provisioned board also sends the result that follows a successful setup.
                if self.state() == State::Provisioned {
                    actions.push(self.url_result(Rpc::CurrentState));
                }
            }
            Command::RequestDeviceInfo => actions.push(Action::Reply(self.info.response())),
            Command::RequestScan => {
                if !std::mem::replace(&mut self.scanning, true) {
                    actions.push(Action::StartScan);
                }
            }
            Command::RequestUpdateSetting => actions.push(Action::Reply(Response::RpcResult {
                command: Rpc::UpdateSetting,
                strings: vec![self.updates.as_str().to_owned()],
            })),
            Command::SetUpdates { on } => actions.push(Action::SetUpdates { on }),
            Command::Unknown(_) => self.report(ErrorCode::UnknownRpc, actions),
        }
    }

    /// Valid credentials arrived.
    fn offer(&mut self, credentials: Credentials, actions: &mut Vec<Action>) {
        if self.runtime {
            self.restart_requested = true;
            actions.push(self.state_reply());
            actions.push(Action::RestartIntoSetup { credentials });
            return;
        }
        match &self.trial {
            Some(trial) if trial.phase == Phase::Persisting => {
                self.report(ErrorCode::Unknown, actions);
                return;
            }
            Some(trial) => actions.push(Action::AbandonTrial { trial: trial.id }),
            None => {}
        }
        let id = TrialId(self.next_trial);
        self.next_trial = self.next_trial.wrapping_add(1);
        self.trial = Some(Trial {
            id,
            credentials: credentials.clone(),
            phase: Phase::Connecting { deadline_ms: None },
            url: None,
        });
        actions.push(self.state_reply());
        actions.push(Action::StartTrial {
            trial: id,
            credentials,
        });
    }

    fn tick(&mut self, now_ms: u64, actions: &mut Vec<Action>) {
        let Some(Trial {
            phase: Phase::Connecting { deadline_ms },
            ..
        }) = &mut self.trial
        else {
            return;
        };
        // Commands carry no time, so the trial's clock starts at its first tick: it may run one
        // tick period long, never short.
        let deadline = *deadline_ms.get_or_insert(now_ms.saturating_add(TRIAL_TIMEOUT_MS));
        if now_ms >= deadline {
            self.end_trial(ErrorCode::UnableToConnect, actions);
        }
    }

    /// The trial named `id`, if it is the live one and in the wanted phase.
    fn live(&mut self, id: TrialId, persisting: bool) -> Option<&mut Trial> {
        self.trial
            .as_mut()
            .filter(|trial| trial.id == id && (trial.phase == Phase::Persisting) == persisting)
    }

    /// Ends the live trial without committing it.
    fn end_trial(&mut self, code: ErrorCode, actions: &mut Vec<Action>) {
        if let Some(trial) = self.trial.take() {
            actions.push(Action::AbandonTrial { trial: trial.id });
            self.report(code, actions);
            actions.push(self.state_reply());
        }
    }

    fn report(&mut self, code: ErrorCode, actions: &mut Vec<Action>) {
        self.error = code;
        actions.push(Action::Reply(Response::ErrorState(code)));
    }

    fn state_reply(&self) -> Action {
        Action::Reply(Response::CurrentState(self.state()))
    }

    /// The result that carries the dashboard address; the list is empty while there is none.
    fn url_result(&self, command: Rpc) -> Action {
        Action::Reply(Response::RpcResult {
            command,
            strings: self.url.iter().cloned().collect(),
        })
    }
}

fn bounded_url(url: String) -> Option<String> {
    (url.len() <= MAX_URL_BYTES).then_some(url)
}

/// One result per network name and then the empty result that ends the list. A name heard from
/// several access points is listed once, with its strongest signal, and as protected when any
/// of them asks for a password.
fn scan_replies(networks: &[Network], actions: &mut Vec<Action>) {
    let mut listed: Vec<Network> = Vec::new();
    for network in networks {
        if !(1..=MAX_SSID_BYTES).contains(&network.ssid.len()) {
            continue;
        }
        if let Some(seen) = listed.iter_mut().find(|seen| seen.ssid == network.ssid) {
            seen.rssi = seen.rssi.max(network.rssi);
            seen.auth_required |= network.auth_required;
        } else if listed.len() < MAX_SCAN_RESULTS {
            listed.push(network.clone());
        }
    }
    for network in listed {
        let auth = if network.auth_required { "YES" } else { "NO" };
        actions.push(scan_result(vec![
            network.ssid,
            network.rssi.to_string(),
            auth.to_owned(),
        ]));
    }
    actions.push(scan_result(Vec::new()));
}

fn scan_result(strings: Vec<String>) -> Action {
    Action::Reply(Response::RpcResult {
        command: Rpc::Scan,
        strings,
    })
}
