// ABOUTME: Whether a board accepts over-the-air updates: undecided, off, or on with the board's own token.
// ABOUTME: The token, its comparison, the stored record's text, the build seed rule and the upload decision.

//! The person chooses over USB whether the board accepts updates over the network. Turning
//! updates on makes a new random token on the board; an upload must present it.
//!
//! The stored record is the only authority once it exists. No record means [`Setting::Undecided`],
//! which refuses uploads like [`Setting::Off`]. One exception keeps boards built at a workstation
//! updatable without USB: an undecided board adopts its build's token, once ([`Setting::seeded`]).
//!
//! A token is a secret. This module prints it nowhere: `Debug` is written by hand, there is no
//! `Display`, and the one way to read it is [`Token::expose_secret`].

use crate::hex_text;
use std::fmt;

/// The record layout's version. Stored on devices: a new layout takes a new number.
pub const VERSION: u8 = 1;
/// The board draws this many random bytes for a new token.
pub const RANDOM_BYTES: usize = 16;
/// A token made on the board is this many lowercase hexadecimal characters.
pub const GENERATED_TOKEN_CHARS: usize = 2 * RANDOM_BYTES;
/// The longest token a build can supply. It equals the HTTP server's limit on a request's whole
/// header block, so no longer token could ever have arrived in an upload.
pub const MAX_TOKEN_BYTES: usize = 1024;
/// The longest text form: two hexadecimal digits for the version, the choice and each token byte.
pub const MAX_TEXT_BYTES: usize = 2 * (2 + MAX_TOKEN_BYTES);

const CHOICE_OFF: u8 = 0;
const CHOICE_ON: u8 = 1;

/// The secret an upload presents.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    /// A new token from the board's random number generator.
    pub fn from_random(random: [u8; RANDOM_BYTES]) -> Self {
        Self(hex_text::encode(&random))
    }

    /// The token a build was given, if an upload could ever have presented it: not empty, at
    /// most [`MAX_TOKEN_BYTES`] and free of control characters other than a tab, which a header
    /// value may hold. Firmware that compiled its token in accepted any text, so this accepts
    /// more than [`Token::from_random`] writes.
    pub fn from_build(text: &str) -> Option<Self> {
        let usable = (1..=MAX_TOKEN_BYTES).contains(&text.len())
            && !text.contains(|c: char| c.is_control() && c != '\t');
        usable.then(|| Self(text.to_owned()))
    }

    /// Whether `presented` is this token: the same length and the same bytes, compared without
    /// stopping at the first difference.
    pub fn matches(&self, presented: &str) -> bool {
        let (expected, presented) = (self.0.as_bytes(), presented.as_bytes());
        let mut difference = usize::from(expected.len() != presented.len());
        for at in 0..expected.len().max(presented.len()) {
            let pair = (expected.get(at), presented.get(at));
            difference |= usize::from(pair.0.copied().unwrap_or(0) ^ pair.1.copied().unwrap_or(0));
        }
        difference == 0
    }

    /// The token itself. Only two callers may use it: the USB reply that hands a new token to
    /// the person, once, and the stored record.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

// Compared in constant time, like a presented value.
impl PartialEq for Token {
    fn eq(&self, other: &Self) -> bool {
        self.matches(&other.0)
    }
}

impl Eq for Token {}

// Written by hand so that no log line or assertion message can print a token.
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token(<redacted>)")
    }
}

/// The setting without its token: what the USB "read" reply and the System page show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Undecided,
    Off,
    On,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Undecided => "undecided",
            Status::Off => "off",
            Status::On => "on",
        }
    }
}

/// Why an upload is refused. Neither variant carries what was presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Updates are off, or nobody has chosen yet.
    NotOn,
    WrongToken,
}

/// Why stored text is not a record. No variant carries a byte of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    TooLong,
    NotHex,
    Truncated,
    UnsupportedVersion,
    UnknownChoice,
    TrailingData,
    InvalidToken,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self {
            RecordError::TooLong => "is too long",
            RecordError::NotHex => "is not hexadecimal",
            RecordError::Truncated => "is truncated",
            RecordError::UnsupportedVersion => "has an unsupported version",
            RecordError::UnknownChoice => "holds an unknown choice",
            RecordError::TrailingData => "has trailing data",
            RecordError::InvalidToken => "holds an unusable token",
        };
        write!(f, "stored update setting {reason}")
    }
}

impl std::error::Error for RecordError {}

/// Whether the board accepts updates over the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    /// Nobody has chosen and no build token was adopted. Uploads are refused.
    Undecided,
    Off,
    On(Token),
}

impl Setting {
    pub fn status(&self) -> Status {
        match self {
            Setting::Undecided => Status::Undecided,
            Setting::Off => Status::Off,
            Setting::On(_) => Status::On,
        }
    }

    /// Updates on, with a new token from `random`. Storing it ends whatever token was in use.
    pub fn turned_on(random: [u8; RANDOM_BYTES]) -> Setting {
        Setting::On(Token::from_random(random))
    }

    /// The build seed rule: an undecided board whose build carries a usable token adopts it.
    /// `None` means there is nothing to adopt: the board has a stored choice already, or the
    /// build has no usable token. The caller stores what this returns, and applies the rule
    /// only to a board with nothing stored: a stored value it cannot read may be a choice.
    pub fn seeded(&self, build_token: &str) -> Option<Setting> {
        match self {
            Setting::Undecided => Token::from_build(build_token).map(Setting::On),
            Setting::Off | Setting::On(_) => None,
        }
    }

    /// Judges an upload by the token it presented, if any.
    pub fn authorize(&self, presented: Option<&str>) -> Result<(), Refusal> {
        match self {
            Setting::Undecided | Setting::Off => Err(Refusal::NotOn),
            Setting::On(token) if token.matches(presented.unwrap_or("")) => Ok(()),
            Setting::On(_) => Err(Refusal::WrongToken),
        }
    }

    /// The record as lowercase hexadecimal text: the version, the choice and, for "on", the
    /// token's bytes. `None` for undecided, which is the absence of a record.
    pub fn to_text(&self) -> Option<String> {
        let mut record = vec![VERSION];
        match self {
            Setting::Undecided => return None,
            Setting::Off => record.push(CHOICE_OFF),
            Setting::On(token) => {
                record.push(CHOICE_ON);
                record.extend_from_slice(token.expose_secret().as_bytes());
            }
        }
        Some(hex_text::encode(&record))
    }

    /// Accepts exactly what [`Setting::to_text`] writes, in either letter case.
    pub fn from_text(text: &str) -> Result<Setting, RecordError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(RecordError::TooLong);
        }
        let record = hex_text::decode(text).ok_or(RecordError::NotHex)?;
        let (&[version, choice], token) =
            record.split_first_chunk().ok_or(RecordError::Truncated)?;
        if version != VERSION {
            return Err(RecordError::UnsupportedVersion);
        }
        match choice {
            CHOICE_OFF if token.is_empty() => Ok(Setting::Off),
            CHOICE_OFF => Err(RecordError::TrailingData),
            CHOICE_ON => std::str::from_utf8(token)
                .ok()
                .and_then(Token::from_build)
                .map(Setting::On)
                .ok_or(RecordError::InvalidToken),
            _ => Err(RecordError::UnknownChoice),
        }
    }
}
