// ABOUTME: Improv Serial v1 framing: a byte-at-a-time decoder for client commands and an encoder for
// ABOUTME: device replies. Fixed buffers, no clock and no I/O; written from https://www.improv-wifi.com/serial/.

//! A frame is `IMPROV`, the version byte `1`, a type byte, a length byte, that many data bytes and
//! a checksum. The specification does not define the checksum; the reference SDKs (improv-wifi
//! sdk-cpp and sdk-serial-js) use the 8-bit sum of every byte before it, and so does this module.
//!
//! The reference client writes a newline after each frame and resynchronizes on newlines, but the
//! newline is not part of a frame. [`encode`] returns the frame alone; line framing belongs to
//! the transport. The decoder skips anything between frames, newlines and log text included.
//!
//! # Two commands of our own
//!
//! The standard numbers its RPC commands upward from `0x01`; the reference SDKs define `0x01` to
//! `0x07` (improv-wifi sdk-cpp `improv.h`, sdk-serial-js `const.ts`). sdk-cpp also keeps `0x00`
//! and `0xFF` for "unknown" and "bad checksum", and the error codes use `0xFE` and `0xFF`. This
//! firmware adds [`Rpc::UpdateSetting`] at `0xE0` and [`Rpc::SetUpdates`] at `0xE1`: far above
//! the numbers the standard is growing into and below the values it uses as markers. A standard
//! client never sends them, so it sees no difference. A device that does not know them answers
//! "unknown RPC command", as this one does for the standard commands it leaves out.

use std::fmt;

const HEADER: [u8; 6] = *b"IMPROV";
const VERSION: u8 = 1;
const TYPE_CURRENT_STATE: u8 = 0x01;
const TYPE_ERROR_STATE: u8 = 0x02;
const TYPE_RPC_COMMAND: u8 = 0x03;
const TYPE_RPC_RESULT: u8 = 0x04;
/// Header, version, type and length come before the data.
const DATA_START: usize = 9;

/// The length field is one byte, so no frame carries more data than this.
pub const MAX_PAYLOAD_BYTES: usize = 255;
/// A frame that stops arriving for this long is abandoned. See [`Decoder::idle`].
pub const FRAME_IDLE_MS: u64 = 1_000;

/// The "current state" values of the serial specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// Provisioning is unavailable.
    Stopped = 0x00,
    /// Ready to accept credentials. The specification calls it "Ready (Authorized)".
    Ready = 0x02,
    /// Credentials received; a connection attempt is running.
    Provisioning = 0x03,
    Provisioned = 0x04,
}

/// The "error state" values of the serial specification that this firmware sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrorCode {
    None = 0x00,
    /// The RPC packet was malformed.
    InvalidRpc = 0x01,
    UnknownRpc = 0x02,
    UnableToConnect = 0x03,
    Unknown = 0xFF,
}

/// The RPC commands this firmware answers. An RPC result names the command it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Rpc {
    WifiSettings = 0x01,
    CurrentState = 0x02,
    DeviceInfo = 0x03,
    Scan = 0x04,
    /// Not in the standard: read whether the board accepts over-the-air updates. No data. The
    /// result is one string, `undecided`, `off` or `on`.
    UpdateSetting = 0xE0,
    /// Not in the standard: turn over-the-air updates off (one data byte, `0x00`) or on (`0x01`).
    /// The result is `off`, or `on` and then the board's new update token.
    SetUpdates = 0xE1,
}

/// One decoded RPC command.
#[derive(Clone, PartialEq, Eq)]
pub enum Command {
    /// The fields are the client's raw bytes; the provisioning controller validates them.
    WifiSettings {
        ssid: Vec<u8>,
        password: Vec<u8>,
    },
    RequestCurrentState,
    RequestDeviceInfo,
    RequestScan,
    RequestUpdateSetting,
    SetUpdates {
        on: bool,
    },
    /// A well-formed command this firmware does not implement, with its id.
    Unknown(u8),
}

// Written by hand so that no log line or assertion message can print a network name or password.
impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::WifiSettings { .. } => {
                write!(
                    f,
                    "WifiSettings {{ ssid: <redacted>, password: <redacted> }}"
                )
            }
            Command::RequestCurrentState => write!(f, "RequestCurrentState"),
            Command::RequestDeviceInfo => write!(f, "RequestDeviceInfo"),
            Command::RequestScan => write!(f, "RequestScan"),
            Command::RequestUpdateSetting => write!(f, "RequestUpdateSetting"),
            Command::SetUpdates { on } => write!(f, "SetUpdates {{ on: {on} }}"),
            Command::Unknown(id) => write!(f, "Unknown({id})"),
        }
    }
}

/// Why a complete frame produced no command. Neither variant carries frame bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    BadChecksum,
    /// The checksum matched but the RPC payload's lengths do not fit its frame.
    InvalidRpc,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::BadChecksum => write!(f, "Improv frame checksum mismatch"),
            DecodeError::InvalidRpc => write!(f, "malformed Improv RPC payload"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Finds client frames in a serial byte stream.
///
/// Bytes outside a frame are skipped without a report, so log text and line endings do no harm.
/// Inside a frame every byte value is data. A frame of another protocol version is skipped, and so
/// is a well-formed frame of a device-to-client type: answering one would loop on an echoing line.
///
/// A frame cut short swallows the bytes after it, up to its declared length, unless the transport
/// reports the pause with [`Decoder::idle`]. Memory is the fixed payload buffer.
pub struct Decoder {
    /// Bytes of the current frame seen so far; 0 between frames.
    position: usize,
    packet_type: u8,
    length: usize,
    sum: u8,
    data: [u8; MAX_PAYLOAD_BYTES],
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            position: 0,
            packet_type: 0,
            length: 0,
            sum: 0,
            data: [0; MAX_PAYLOAD_BYTES],
        }
    }

    /// Takes the next received byte. Returns a result when the byte completes an RPC frame.
    pub fn push(&mut self, byte: u8) -> Option<Result<Command, DecodeError>> {
        let position = self.position;
        if position < HEADER.len() + 1 {
            let expected = HEADER.get(position).copied().unwrap_or(VERSION);
            if byte != expected {
                if position > 0 {
                    self.reset();
                }
                // The header holds one `I`, so a mismatch can only begin a new header with it.
                if byte != HEADER[0] {
                    return None;
                }
            }
        } else if position == 7 {
            self.packet_type = byte;
        } else if position == 8 {
            self.length = usize::from(byte);
        } else if position < DATA_START + self.length {
            self.data[position - DATA_START] = byte;
        } else {
            let outcome = if byte != self.sum {
                Some(Err(DecodeError::BadChecksum))
            } else if self.packet_type == TYPE_RPC_COMMAND {
                Some(parse_rpc(&self.data[..self.length]))
            } else {
                None
            };
            self.reset();
            return outcome;
        }
        self.sum = self.sum.wrapping_add(byte);
        self.position += 1;
        None
    }

    /// Reports that no byte has arrived for `silent_ms`. A partial frame is abandoned once that
    /// reaches [`FRAME_IDLE_MS`]; the return value says whether one was.
    pub fn idle(&mut self, silent_ms: u64) -> bool {
        let abandon = self.position > 0 && silent_ms >= FRAME_IDLE_MS;
        if abandon {
            self.reset();
        }
        abandon
    }

    /// Returns to the gap between frames and wipes the payload, which may hold a password.
    fn reset(&mut self) {
        self.position = 0;
        self.length = 0;
        self.sum = 0;
        self.data.fill(0);
    }
}

/// An RPC payload is a command byte, a length byte and exactly that many bytes of command data.
fn parse_rpc(payload: &[u8]) -> Result<Command, DecodeError> {
    let (&[command, length], data) = payload.split_first_chunk().ok_or(DecodeError::InvalidRpc)?;
    if usize::from(length) != data.len() {
        return Err(DecodeError::InvalidRpc);
    }
    let no_data = |command| {
        if data.is_empty() {
            Ok(command)
        } else {
            Err(DecodeError::InvalidRpc)
        }
    };
    match command {
        0x01 => {
            let (ssid, rest) = take_field(data)?;
            let (password, rest) = take_field(rest)?;
            if !rest.is_empty() {
                return Err(DecodeError::InvalidRpc);
            }
            Ok(Command::WifiSettings {
                ssid: ssid.to_vec(),
                password: password.to_vec(),
            })
        }
        0x02 => no_data(Command::RequestCurrentState),
        0x03 => no_data(Command::RequestDeviceInfo),
        0x04 => no_data(Command::RequestScan),
        0xE0 => no_data(Command::RequestUpdateSetting),
        0xE1 => match data {
            [0x00] => Ok(Command::SetUpdates { on: false }),
            [0x01] => Ok(Command::SetUpdates { on: true }),
            _ => Err(DecodeError::InvalidRpc),
        },
        id => Ok(Command::Unknown(id)),
    }
}

/// Splits one length-prefixed field off the front.
fn take_field(bytes: &[u8]) -> Result<(&[u8], &[u8]), DecodeError> {
    let (&length, rest) = bytes.split_first().ok_or(DecodeError::InvalidRpc)?;
    rest.split_at_checked(usize::from(length))
        .ok_or(DecodeError::InvalidRpc)
}

/// One device-to-client packet.
#[derive(Clone, PartialEq, Eq)]
pub enum Response {
    CurrentState(State),
    ErrorState(ErrorCode),
    /// The answer to `command`: a list of strings, which may be empty.
    RpcResult {
        command: Rpc,
        strings: Vec<String>,
    },
}

// Written by hand so that no log line or assertion message can print an update token: the
// result of `Rpc::SetUpdates` carries one.
impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Response::CurrentState(state) => write!(f, "CurrentState({state:?})"),
            Response::ErrorState(code) => write!(f, "ErrorState({code:?})"),
            Response::RpcResult {
                command: Rpc::SetUpdates,
                ..
            } => write!(
                f,
                "RpcResult {{ command: SetUpdates, strings: <redacted> }}"
            ),
            Response::RpcResult { command, strings } => {
                write!(
                    f,
                    "RpcResult {{ command: {command:?}, strings: {strings:?} }}"
                )
            }
        }
    }
}

/// The response does not fit the one-byte payload length. It carries none of the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Improv response exceeds the 255-byte payload")
    }
}

impl std::error::Error for EncodeError {}

/// Builds the complete frame for one response, checksum included and nothing after it.
pub fn encode(response: &Response) -> Result<Vec<u8>, EncodeError> {
    let (packet_type, data) = match response {
        Response::CurrentState(state) => (TYPE_CURRENT_STATE, vec![*state as u8]),
        Response::ErrorState(code) => (TYPE_ERROR_STATE, vec![*code as u8]),
        Response::RpcResult { command, strings } => {
            // Command and inner length precede the strings; each string costs its length byte.
            let needed = strings
                .iter()
                .try_fold(2usize, |total, s| {
                    total.checked_add(s.len())?.checked_add(1)
                })
                .filter(|&total| total <= MAX_PAYLOAD_BYTES)
                .ok_or(EncodeError::TooLong)?;
            let mut data = Vec::with_capacity(needed);
            data.push(*command as u8);
            data.push((needed - 2) as u8);
            for string in strings {
                data.push(string.len() as u8);
                data.extend_from_slice(string.as_bytes());
            }
            (TYPE_RPC_RESULT, data)
        }
    };
    let mut frame = Vec::with_capacity(DATA_START + data.len() + 1);
    frame.extend_from_slice(&HEADER);
    frame.push(VERSION);
    frame.push(packet_type);
    frame.push(data.len() as u8);
    frame.extend_from_slice(&data);
    let sum = frame.iter().fold(0u8, |sum, &byte| sum.wrapping_add(byte));
    frame.push(sum);
    Ok(frame)
}
