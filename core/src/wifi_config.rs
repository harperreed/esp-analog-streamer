// ABOUTME: The stored Wi-Fi record: a version byte, then the SSID and the password, each behind a length byte.
// ABOUTME: Also its hex text form for flash and the checked block that carries credentials across a restart.

use crate::provisioning::{CredentialError, Credentials, MAX_PASSWORD_BYTES, MAX_SSID_BYTES};
use std::fmt;

/// The record layout's version. Stored on devices: a new layout takes a new number.
pub const VERSION: u8 = 1;
/// The longest record: version, two length bytes and both fields at their limits.
pub const MAX_RECORD_BYTES: usize = 3 + MAX_SSID_BYTES + MAX_PASSWORD_BYTES;
/// The longest text form: two hexadecimal digits for each record byte.
pub const MAX_TEXT_BYTES: usize = 2 * MAX_RECORD_BYTES;
/// The size of the block that carries credentials across a restart. A whole number of words, so
/// the device can keep it in word-sized atomics.
pub const CARRY_BYTES: usize = 108;

const CARRY_MAGIC: [u8; 4] = *b"WCR1";
/// Magic, the record's length, then the record.
const CARRY_RECORD_START: usize = 5;
const CARRY_CHECKSUM_START: usize = CARRY_BYTES - 4;
const _: () = assert!(CARRY_RECORD_START + MAX_RECORD_BYTES == CARRY_CHECKSUM_START);

/// Why stored bytes are not a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Truncated,
    UnsupportedVersion,
    TrailingData,
    /// The text form holds something other than pairs of hexadecimal digits.
    NotHex,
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
            ConfigError::NotHex => write!(f, "stored Wi-Fi record is not hexadecimal"),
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

/// The record as lowercase hexadecimal text. The device stores this form: its storage replaces a
/// string without a window in which neither the old nor the new one exists, and the text holds
/// no NUL, which the record itself can (an open network's zero password length).
pub fn to_text(credentials: &Credentials) -> String {
    encode(credentials)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Accepts exactly what [`to_text`] writes, in either letter case.
pub fn from_text(text: &str) -> Result<Credentials, ConfigError> {
    let digits = text.as_bytes();
    if digits.len() > MAX_TEXT_BYTES {
        return Err(ConfigError::TrailingData);
    }
    let pairs = digits.chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return Err(ConfigError::NotHex);
    }
    let mut record = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let high = hex_value(pair[0]).ok_or(ConfigError::NotHex)?;
        let low = hex_value(pair[1]).ok_or(ConfigError::NotHex)?;
        record.push(high << 4 | low);
    }
    decode(&record)
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).map(|value| value as u8)
}

/// Credentials for a restart to carry in memory that survives it: a magic word, the record's
/// length, the record, zero padding and a CRC-32 of everything before it.
pub fn carry_encode(credentials: &Credentials) -> [u8; CARRY_BYTES] {
    let record = encode(credentials);
    let mut block = [0; CARRY_BYTES];
    block[..4].copy_from_slice(&CARRY_MAGIC);
    block[4] = record.len() as u8;
    block[CARRY_RECORD_START..CARRY_RECORD_START + record.len()].copy_from_slice(&record);
    let checksum = crc32fast::hash(&block[..CARRY_CHECKSUM_START]);
    block[CARRY_CHECKSUM_START..].copy_from_slice(&checksum.to_le_bytes());
    block
}

/// `None` for anything [`carry_encode`] did not write: memory that lost power, a wiped block, or
/// a block that holds no valid record.
pub fn carry_decode(block: &[u8; CARRY_BYTES]) -> Option<Credentials> {
    let (body, checksum) = block.split_at(CARRY_CHECKSUM_START);
    if body[..4] != CARRY_MAGIC || checksum != crc32fast::hash(body).to_le_bytes() {
        return None;
    }
    let record = body[CARRY_RECORD_START..].get(..usize::from(body[4]))?;
    decode(record).ok()
}
