// ABOUTME: The stored Wi-Fi record: a version byte, then the SSID and the password, each behind a length byte.
// ABOUTME: Decoding accepts exactly one whole valid record, and its errors carry none of the record's bytes.

use crate::provisioning::{CredentialError, Credentials, MAX_PASSWORD_BYTES, MAX_SSID_BYTES};
use std::fmt;

/// The record layout's version. Stored on devices: a new layout takes a new number.
pub const VERSION: u8 = 1;
/// The longest record: version, two length bytes and both fields at their limits.
pub const MAX_RECORD_BYTES: usize = 3 + MAX_SSID_BYTES + MAX_PASSWORD_BYTES;

/// Why stored bytes are not a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Truncated,
    UnsupportedVersion,
    TrailingData,
    /// The record is whole, but its fields break a credential rule.
    Invalid(CredentialError),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Truncated => write!(f, "stored Wi-Fi record is truncated"),
            ConfigError::UnsupportedVersion => {
                write!(f, "stored Wi-Fi record has an unsupported version")
            }
            ConfigError::TrailingData => write!(f, "stored Wi-Fi record has trailing data"),
            ConfigError::Invalid(reason) => write!(f, "stored Wi-Fi record is invalid: {reason}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The record for these credentials, at most [`MAX_RECORD_BYTES`] long.
pub fn encode(credentials: &Credentials) -> Vec<u8> {
    let (ssid, password) = (credentials.ssid(), credentials.password());
    let mut record = Vec::with_capacity(3 + ssid.len() + password.len());
    record.push(VERSION);
    // `Credentials` bounds both fields far below a length byte's range.
    record.push(ssid.len() as u8);
    record.extend_from_slice(ssid.as_bytes());
    record.push(password.len() as u8);
    record.extend_from_slice(password.as_bytes());
    record
}

pub fn decode(record: &[u8]) -> Result<Credentials, ConfigError> {
    let (&version, rest) = record.split_first().ok_or(ConfigError::Truncated)?;
    if version != VERSION {
        return Err(ConfigError::UnsupportedVersion);
    }
    let (ssid, rest) = take_field(rest)?;
    let (password, rest) = take_field(rest)?;
    if !rest.is_empty() {
        return Err(ConfigError::TrailingData);
    }
    Credentials::from_bytes(ssid, password).map_err(ConfigError::Invalid)
}

/// Splits one length-prefixed field off the front.
fn take_field(bytes: &[u8]) -> Result<(&[u8], &[u8]), ConfigError> {
    let (&length, rest) = bytes.split_first().ok_or(ConfigError::Truncated)?;
    rest.split_at_checked(usize::from(length))
        .ok_or(ConfigError::Truncated)
}
