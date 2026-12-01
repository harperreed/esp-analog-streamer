// ABOUTME: The Sendspin settings API's formats: the change `POST /api/sendspin` asks for and the status `GET /api/sendspin` reports.
// ABOUTME: The status is for the Settings and System pages; it carries no key, PSK or pairing token.

use super::json::{write_string, Kind, Malformed, Reader};
use super::session::{Phase, Status};

/// The longest request body: both switches, with room for spacing.
pub const MAX_BODY_BYTES: usize = 128;

/// What a request changes. A field left out stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub enabled: Option<bool>,
    pub unpaired_access: Option<bool>,
}

/// Reads `{"enabled": bool, "unpaired_access": bool}` with at least one of the two, each at
/// most once, and no other member.
pub fn parse_request(body: &[u8]) -> Result<Change, &'static str> {
    const SHAPE: &str = "expected {\"enabled\": bool, \"unpaired_access\": bool}";
    let text = std::str::from_utf8(body).map_err(|_| SHAPE)?;
    let mut change = Change {
        enabled: None,
        unpaired_access: None,
    };
    let mut reader = Reader::new(text, 1);
    reader
        .object(&mut |reader, name| {
            let slot = if name.is("enabled") {
                &mut change.enabled
            } else if name.is("unpaired_access") {
                &mut change.unpaired_access
            } else {
                return Err(Malformed);
            };
            if slot.is_some() || !matches!(reader.kind()?, Kind::True | Kind::False) {
                return Err(Malformed);
            }
            *slot = Some(reader.boolean()?);
            Ok(())
        })
        .and_then(|()| reader.end())
        .map_err(|_| SHAPE)?;
    if change.enabled.is_none() && change.unpaired_access.is_none() {
        return Err(SHAPE);
    }
    Ok(change)
}

/// What the pages show for the feature as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The switch is off: nothing listens and nothing is advertised.
    Off,
    /// Advertised and waiting for a server to connect.
    Listening,
    /// A server is connected and the handshake or hello is in progress.
    Connecting,
    /// A server is connected and no audio is being sent.
    Connected,
    Streaming,
    /// The feature is on and cannot run; `detail` says why.
    Fault,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Listening => "listening",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Streaming => "streaming",
            Self::Fault => "fault",
        }
    }
}

pub fn state(enabled: bool, fault: Option<&str>, session: Option<Status>) -> State {
    if !enabled {
        return State::Off;
    }
    if fault.is_some() {
        return State::Fault;
    }
    match session {
        None => State::Listening,
        Some(status) => match status.phase {
            Phase::Handshake | Phase::Hello | Phase::Provisional => State::Connecting,
            Phase::Active if status.streaming => State::Streaming,
            Phase::Active => State::Connected,
            Phase::Closed => State::Listening,
        },
    }
}

/// Everything the status reports.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub enabled: bool,
    pub unpaired_access: bool,
    pub fault: Option<&'a str>,
    /// How many servers hold a pairing record with this device.
    pub paired_servers: usize,
    pub session: Option<Status>,
}

pub fn status_json(view: &View<'_>) -> String {
    let state = state(view.enabled, view.fault, view.session);
    let session = match view.session.filter(|status| status.phase != Phase::Closed) {
        Some(status) => format!(
            "{{\"paired\":{},\"playback\":{},\"source\":{},\"streaming\":{},\"synced\":{}}}",
            status.paired, status.playback, status.source_active, status.streaming, status.synced
        ),
        None => "null".to_owned(),
    };
    let mut detail = String::from("null");
    if let (State::Fault, Some(fault)) = (state, view.fault) {
        detail.clear();
        write_string(&mut detail, fault);
    }
    format!(
        "{{\"enabled\":{},\"unpaired_access\":{},\"state\":\"{}\",\"detail\":{detail},\"paired_servers\":{},\"session\":{session}}}",
        view.enabled,
        view.unpaired_access,
        state.as_str(),
        view.paired_servers
    )
}
