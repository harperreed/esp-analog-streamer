// ABOUTME: The Sendspin settings API's formats: the change `POST /api/sendspin` asks for and the status `GET /api/sendspin` reports.
// ABOUTME: The status is for the Settings and System pages; it carries no key, PSK or pairing token.

use serde::Deserialize;
use serde_json::json;

use super::session::{Phase, Status};

/// The longest request body: both switches, with room for spacing.
pub const MAX_BODY_BYTES: usize = 128;

/// What a request changes. A field left out stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub enabled: Option<bool>,
    pub unpaired_access: Option<bool>,
}

/// Reads `{"enabled": bool, "unpaired_access": bool}` with at least one of the two.
pub fn parse_request(body: &[u8]) -> Result<Change, &'static str> {
    const SHAPE: &str = "expected {\"enabled\": bool, \"unpaired_access\": bool}";
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(SHAPE);
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        // `Option<Option<bool>>` would accept null; a missing field and a boolean are the only forms.
        #[serde(default, deserialize_with = "boolean")]
        enabled: Option<bool>,
        #[serde(default, deserialize_with = "boolean")]
        unpaired_access: Option<bool>,
    }
    fn boolean<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
        bool::deserialize(d).map(Some)
    }
    let strict: Strict = serde_json::from_slice(body).map_err(|_| SHAPE)?;
    if strict.enabled.is_none() && strict.unpaired_access.is_none() {
        return Err(SHAPE);
    }
    Ok(Change {
        enabled: strict.enabled,
        unpaired_access: strict.unpaired_access,
    })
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
    let session = view
        .session
        .filter(|status| status.phase != Phase::Closed)
        .map(|status| {
            json!({
                "paired": status.paired,
                "playback": status.playback,
                "source": status.source_active,
                "streaming": status.streaming,
                "synced": status.synced,
            })
        });
    json!({
        "enabled": view.enabled,
        "unpaired_access": view.unpaired_access,
        "state": state.as_str(),
        "detail": if state == State::Fault { view.fault } else { None },
        "paired_servers": view.paired_servers,
        "session": session,
    })
    .to_string()
}
