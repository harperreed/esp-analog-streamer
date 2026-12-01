// ABOUTME: The device's Sendspin credentials: its static key, its pairing PSK, up to five pairing records and the two settings.
// ABOUTME: Selects the PSK a handshake names, builds the pairing token, and owns the text the device stores in NVS.

//! connection.md, "Pre-Shared Key" and "Sentinel Fallback"; pairing.md, "Pairing Records",
//! "Pairing PSK Flow" and "Pairing Token". Only the Pairing PSK method is implemented; the
//! code-based methods are optional for a client ("clients MUST implement Pairing PSK and MAY
//! implement additionally other methods").

use super::crypto::{ct_eq, wipe, Crypto, CryptoError, Secret};

/// connection.md: "Sentinel PSK = SHA-256("sendspin-sentinel-psk-v1")".
pub const SENTINEL_LABEL: &[u8] = b"sendspin-sentinel-psk-v1";
/// connection.md: "psk_id = base64url(SHA-256("sendspin-psk-id-v1" || PSK))".
pub const PSK_ID_LABEL: &[u8] = b"sendspin-psk-id-v1";
/// pairing.md: "A client MUST be able to store at least 5 pairing records".
pub const MAX_RECORDS: usize = 5;

const LAYOUT_VERSION: u8 = 1;
const FLAG_ENABLED: u8 = 1;
const FLAG_UNPAIRED_ACCESS: u8 = 2;
const HEAD_BYTES: usize = 1 + 1 + 32 + 32 + 1;
const RECORD_BYTES: usize = 32 + 32;
/// The longest stored text: every byte as two hexadecimal digits.
pub const MAX_TEXT_BYTES: usize = 2 * (HEAD_BYTES + MAX_RECORDS * RECORD_BYTES);

pub fn sentinel_psk(c: &impl Crypto) -> [u8; 32] {
    c.sha256(&[SENTINEL_LABEL])
}

/// The identifier a server names a PSK by, before base64url.
pub fn psk_id(c: &impl Crypto, psk: &[u8; 32]) -> [u8; 32] {
    c.sha256(&[PSK_ID_LABEL, psk])
}

/// messaging.md, Noise message 1 payload: "psk_category: 'lt' | 'pr' | 'sn' - the category the
/// server is using the referenced PSK as: long-term, pairing, or Sentinel".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PskCategory {
    LongTerm,
    Pairing,
    Sentinel,
}

impl PskCategory {
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "lt" => Some(Self::LongTerm),
            "pr" => Some(Self::Pairing),
            "sn" => Some(Self::Sentinel),
            _ => None,
        }
    }
}

/// pairing.md: "the new long-term PSK persisted together with the server's `server_id`".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub server_id: [u8; 32],
    pub psk: Secret,
}

/// What the PSK named in Noise message 1 turned out to be.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolved {
    Psk(Secret, PskCategory),
    /// No candidate of the declared category has this identifier.
    Miss,
    /// A long-term PSK matched, but it belongs to another server.
    Misbound,
}

/// The stored text is not one this code wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidText;

impl std::fmt::Display for InvalidText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the stored Sendspin record is not valid")
    }
}

/// Everything the device stores for Sendspin, in one record so a change is all or nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    /// The Settings switch. Off: nothing listens and nothing is advertised.
    pub enabled: bool,
    /// pairing.md, "Unpaired Access": whether a server with no pairing record may use the source.
    pub unpaired_access: bool,
    identity: Secret,
    pairing_psk: Secret,
    /// Most recently stored first.
    records: Vec<Record>,
}

impl Store {
    /// A device's first record: off, with a fresh static key and pairing PSK. Unpaired access
    /// starts on, because until the pairing token is shown on a page it is the only way in, and
    /// the same audio is already an open HTTP stream on the same network.
    pub fn generate(c: &impl Crypto) -> Result<Self, CryptoError> {
        let (mut identity, mut psk) = ([0u8; 32], [0u8; 32]);
        c.random(&mut identity)?;
        c.random(&mut psk)?;
        let store = Self {
            enabled: false,
            unpaired_access: true,
            identity: Secret::new(identity),
            pairing_psk: Secret::new(psk),
            records: Vec::new(),
        };
        wipe(&mut identity);
        wipe(&mut psk);
        Ok(store)
    }

    /// The static private key; its public half is the `client_id`.
    pub fn identity_private(&self) -> &[u8; 32] {
        self.identity.bytes()
    }

    pub fn pairing_psk(&self) -> &[u8; 32] {
        self.pairing_psk.bytes()
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// connection.md: the client "compares the included psk_id to the hash of each candidate
    /// PSK of the declared psk_category, and selects the one that matches."
    pub fn resolve(
        &self,
        c: &impl Crypto,
        id: &[u8; 32],
        category: PskCategory,
        server_id: &[u8; 32],
    ) -> Resolved {
        let matches = |psk: &[u8; 32]| ct_eq(&psk_id(c, psk), id);
        match category {
            PskCategory::Sentinel => {
                let sentinel = sentinel_psk(c);
                if matches(&sentinel) {
                    return Resolved::Psk(Secret::new(sentinel), category);
                }
            }
            PskCategory::Pairing => {
                if matches(self.pairing_psk.bytes()) {
                    return Resolved::Psk(self.pairing_psk.clone(), category);
                }
            }
            PskCategory::LongTerm => {
                let mut misbound = false;
                for record in &self.records {
                    if matches(record.psk.bytes()) {
                        if ct_eq(&record.server_id, server_id) {
                            return Resolved::Psk(record.psk.clone(), category);
                        }
                        misbound = true;
                    }
                }
                if misbound {
                    return Resolved::Misbound;
                }
            }
        }
        Resolved::Miss
    }

    /// Stores a pairing's record, "replacing any record it already holds for the server". At
    /// capacity the least recently stored record goes: with one session at a time, and that
    /// session keyed by the pairing PSK, no other record backs an open connection.
    pub fn remember(&mut self, server_id: &[u8; 32], psk: Secret) {
        self.records.retain(|record| record.server_id != *server_id);
        self.records.truncate(MAX_RECORDS - 1);
        self.records.insert(
            0,
            Record {
                server_id: *server_id,
                psk,
            },
        );
    }

    /// Removes the server's record; whether there was one.
    pub fn forget(&mut self, server_id: &[u8; 32]) -> bool {
        let before = self.records.len();
        self.records.retain(|record| record.server_id != *server_id);
        self.records.len() != before
    }

    /// The version-0 pairing token an operator enters into a server. It is a credential:
    /// "anyone holding it can pair any server with the client at any time".
    pub fn token(&self, c: &impl Crypto) -> Result<String, CryptoError> {
        Ok(pairing_token(
            &c.x25519_public(self.identity.bytes())?,
            self.pairing_psk.bytes(),
        ))
    }

    /// The record as hexadecimal text for an NVS string: version, flags, static private key,
    /// pairing PSK, record count, then each record's server key and PSK.
    pub fn to_text(&self) -> String {
        let mut bytes = Vec::with_capacity(HEAD_BYTES + self.records.len() * RECORD_BYTES);
        bytes.push(LAYOUT_VERSION);
        bytes.push(
            (u8::from(self.enabled) * FLAG_ENABLED)
                | (u8::from(self.unpaired_access) * FLAG_UNPAIRED_ACCESS),
        );
        bytes.extend_from_slice(self.identity.bytes());
        bytes.extend_from_slice(self.pairing_psk.bytes());
        bytes.push(self.records.len() as u8);
        for record in &self.records {
            bytes.extend_from_slice(&record.server_id);
            bytes.extend_from_slice(record.psk.bytes());
        }
        // Encoded into a string of the final size, so no partial copy of a key is left behind
        // in a buffer that grew.
        let mut text = String::with_capacity(2 * bytes.len());
        for &byte in &bytes {
            for nibble in [byte >> 4, byte & 15] {
                text.push(char::from(b"0123456789abcdef"[usize::from(nibble)]));
            }
        }
        wipe(&mut bytes);
        text
    }

    pub fn from_text(text: &str) -> Result<Self, InvalidText> {
        if text.len() > MAX_TEXT_BYTES || text.len() % 2 == 1 {
            return Err(InvalidText);
        }
        let mut bytes = Vec::with_capacity(text.len() / 2);
        let mut valid = true;
        for pair in text.as_bytes().chunks_exact(2) {
            let digit = |digit: u8| char::from(digit).to_digit(16);
            match (digit(pair[0]), digit(pair[1])) {
                (Some(high), Some(low)) => bytes.push((high << 4 | low) as u8),
                _ => valid = false,
            }
        }
        let store = if valid {
            Self::from_bytes(&bytes)
        } else {
            Err(InvalidText)
        };
        wipe(&mut bytes);
        store
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, InvalidText> {
        let key = |at: usize| -> [u8; 32] { bytes[at..at + 32].try_into().expect("32 bytes") };
        if bytes.len() < HEAD_BYTES || bytes[0] != LAYOUT_VERSION {
            return Err(InvalidText);
        }
        let (flags, count) = (bytes[1], usize::from(bytes[HEAD_BYTES - 1]));
        if flags & !(FLAG_ENABLED | FLAG_UNPAIRED_ACCESS) != 0
            || count > MAX_RECORDS
            || bytes.len() != HEAD_BYTES + count * RECORD_BYTES
        {
            return Err(InvalidText);
        }
        Ok(Self {
            enabled: flags & FLAG_ENABLED != 0,
            unpaired_access: flags & FLAG_UNPAIRED_ACCESS != 0,
            identity: Secret::new(key(2)),
            pairing_psk: Secret::new(key(34)),
            records: (0..count)
                .map(|index| {
                    let at = HEAD_BYTES + index * RECORD_BYTES;
                    Record {
                        server_id: key(at),
                        psk: Secret::new(key(at + 32)),
                    }
                })
                .collect(),
        })
    }
}

/// A fresh long-term PSK for a pairing. pairing.md, "Protocol Errors", forbids "a delivered
/// long-term PSK equal to the Sentinel PSK or to the pairing PSK the connection is keyed by".
pub fn new_long_term_psk(c: &impl Crypto, pairing_psk: &[u8; 32]) -> Result<Secret, CryptoError> {
    let sentinel = sentinel_psk(c);
    for _ in 0..4 {
        let mut psk = [0u8; 32];
        c.random(&mut psk)?;
        let secret = Secret::new(psk);
        wipe(&mut psk);
        if !ct_eq(secret.bytes(), &sentinel) && !ct_eq(secret.bytes(), pairing_psk) {
            return Ok(secret);
        }
    }
    // Four collisions in 256 bits means the generator is broken.
    Err(CryptoError)
}

/// pairing.md, "Pairing Token": `"SP:" || version || body`, where the body is the payload in
/// RFC 4648 base32 without padding and with every `2` written as `9`. Version 0's payload is
/// `client_key (32 bytes) || pairing_psk (32 bytes)`.
pub fn pairing_token(client_key: &[u8; 32], pairing_psk: &[u8; 32]) -> String {
    let mut payload = [0u8; 64];
    payload[..32].copy_from_slice(client_key);
    payload[32..].copy_from_slice(pairing_psk);
    let token = format!("SP:0{}", base32(&payload).replace('2', "9"));
    wipe(&mut payload);
    token
}

/// RFC 4648 base32 (alphabet `A-Z`, `2-7`) without padding.
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut text = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut bits, mut count) = (0u32, 0u32);
    for &byte in bytes {
        bits = bits << 8 | u32::from(byte);
        count += 8;
        while count >= 5 {
            count -= 5;
            text.push(char::from(ALPHABET[(bits >> count) as usize & 31]));
        }
    }
    if count > 0 {
        text.push(char::from(ALPHABET[(bits << (5 - count)) as usize & 31]));
    }
    text
}
