// ABOUTME: The responder side of Noise `KKpsk2` with X25519, AES-256-GCM and SHA-256, and the transport ciphers it ends in.
// ABOUTME: Follows the Noise Protocol Framework, revision 34; Sendspin makes the server the initiator and the client the responder.

//! connection.md, "Encryption": "Sendspin uses the `KKpsk2` Noise pattern." "The **server is the
//! Noise initiator**, the **client is the Noise responder**". The pattern, from the Noise
//! specification, sections 7.5 and 9.4:
//!
//! ```text
//! KKpsk2:
//!   -> s
//!   <- s
//!   ...
//!   -> e, es, ss
//!   <- e, ee, se, psk
//! ```
//!
//! With a `psk` modifier every `e` token is also mixed into the chaining key (section 9.2).
//! Nonces are the section 12 AES-GCM form: four zero bytes, then the counter big-endian.

use super::crypto::{hmac_sha256, wipe, Crypto, CryptoError, Secret};

/// The full protocol name for the suite this client announces in `client/init`.
pub const PROTOCOL_NAME: &[u8] = b"Noise_KKpsk2_25519_AESGCM_SHA256";
/// Noise specification, section 3: "All Noise messages are less than or equal to 65535 bytes".
pub const MAX_MESSAGE_LEN: usize = 65535;
pub const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseError {
    /// A primitive refused its input: a low-order public key, or a failing generator.
    Crypto,
    /// The message is shorter than its fixed parts.
    Truncated,
    /// The message is longer than Noise allows.
    TooLong,
    /// The authentication tag is wrong.
    Auth,
    /// The counter reached the value Noise reserves; the session must end.
    Exhausted,
    /// The handshake was used out of order.
    State,
}

impl From<CryptoError> for NoiseError {
    fn from(_: CryptoError) -> Self {
        Self::Crypto
    }
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

/// A key and its counter (Noise section 5.1, CipherState).
struct Cipher {
    key: Secret,
    counter: u64,
}

impl Cipher {
    fn seal(
        &mut self,
        c: &impl Crypto,
        ad: &[u8],
        data: &mut [u8],
    ) -> Result<[u8; 16], NoiseError> {
        // Section 5.1: the maximum counter value is reserved.
        if self.counter == u64::MAX {
            return Err(NoiseError::Exhausted);
        }
        let tag = c.aes256_gcm_seal(self.key.bytes(), &nonce(self.counter), ad, data)?;
        self.counter += 1;
        Ok(tag)
    }

    /// The counter advances only when the tag is right, as section 5.1 requires.
    fn open(
        &mut self,
        c: &impl Crypto,
        ad: &[u8],
        data: &mut [u8],
        tag: &[u8; 16],
    ) -> Result<(), NoiseError> {
        if self.counter == u64::MAX {
            return Err(NoiseError::Exhausted);
        }
        c.aes256_gcm_open(self.key.bytes(), &nonce(self.counter), ad, data, tag)
            .map_err(|_| NoiseError::Auth)?;
        self.counter += 1;
        Ok(())
    }
}

/// HKDF as Noise section 4.3 defines it, for up to three outputs.
fn hkdf(c: &impl Crypto, chaining_key: &[u8; 32], input: &[u8]) -> [[u8; 32]; 3] {
    let mut temp = hmac_sha256(c, chaining_key, input, &[]);
    let one = hmac_sha256(c, &temp, &[], &[1]);
    let two = hmac_sha256(c, &temp, &one, &[2]);
    let three = hmac_sha256(c, &temp, &two, &[3]);
    wipe(&mut temp);
    [one, two, three]
}

/// Noise section 5.2, SymmetricState.
struct Symmetric {
    hash: [u8; 32],
    chaining_key: Secret,
    cipher: Option<Cipher>,
}

impl Symmetric {
    fn new(c: &impl Crypto) -> Self {
        // The name is 32 bytes, exactly HASHLEN, so it is used as `h` without hashing.
        const _: () = assert!(PROTOCOL_NAME.len() == 32);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(PROTOCOL_NAME);
        let _ = c;
        Self {
            hash,
            chaining_key: Secret::new(hash),
            cipher: None,
        }
    }

    fn mix_hash(&mut self, c: &impl Crypto, data: &[u8]) {
        self.hash = c.sha256(&[&self.hash, data]);
    }

    fn mix_key(&mut self, c: &impl Crypto, input: &[u8]) {
        let [mut chaining_key, mut key, mut unused] = hkdf(c, self.chaining_key.bytes(), input);
        self.chaining_key = Secret::new(chaining_key);
        self.cipher = Some(Cipher {
            key: Secret::new(key),
            counter: 0,
        });
        wipe(&mut chaining_key);
        wipe(&mut key);
        wipe(&mut unused);
    }

    fn mix_key_and_hash(&mut self, c: &impl Crypto, input: &[u8]) {
        let [mut chaining_key, mut temp_hash, mut key] = hkdf(c, self.chaining_key.bytes(), input);
        self.chaining_key = Secret::new(chaining_key);
        self.mix_hash(c, &temp_hash);
        self.cipher = Some(Cipher {
            key: Secret::new(key),
            counter: 0,
        });
        wipe(&mut chaining_key);
        wipe(&mut temp_hash);
        wipe(&mut key);
    }

    /// Appends the encrypted payload and its tag to `out`.
    fn encrypt_and_hash(
        &mut self,
        c: &impl Crypto,
        payload: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), NoiseError> {
        let start = out.len();
        out.extend_from_slice(payload);
        let cipher = self.cipher.as_mut().ok_or(NoiseError::State)?;
        let tag = cipher.seal(c, &self.hash, &mut out[start..])?;
        out.extend_from_slice(&tag);
        let hash = c.sha256(&[&self.hash, &out[start..]]);
        self.hash = hash;
        Ok(())
    }

    fn decrypt_and_hash(&mut self, c: &impl Crypto, sealed: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let Some(split) = sealed.len().checked_sub(TAG_LEN) else {
            return Err(NoiseError::Truncated);
        };
        let (body, tag) = sealed.split_at(split);
        let tag: [u8; 16] = tag.try_into().expect("split at the tag length");
        let mut plain = body.to_vec();
        let cipher = self.cipher.as_mut().ok_or(NoiseError::State)?;
        cipher.open(c, &self.hash, &mut plain, &tag)?;
        self.mix_hash(c, sealed);
        Ok(plain)
    }
}

/// The client's half of one handshake. Read message 1, choose the PSK it names, write message 2.
pub struct Responder {
    symmetric: Symmetric,
    static_private: Secret,
    remote_static: [u8; 32],
    remote_ephemeral: Option<[u8; 32]>,
}

impl Responder {
    /// `prologue` is the exact bytes of `client/init` then `server/init` (connection.md,
    /// "Prologue"), or the previous handshake's hash for a re-handshake.
    pub fn new(
        c: &impl Crypto,
        prologue: &[u8],
        static_private: &[u8; 32],
        static_public: &[u8; 32],
        remote_static: &[u8; 32],
    ) -> Self {
        let mut symmetric = Symmetric::new(c);
        symmetric.mix_hash(c, prologue);
        // Pre-messages, initiator's first: `-> s`, then `<- s`.
        symmetric.mix_hash(c, remote_static);
        symmetric.mix_hash(c, static_public);
        Self {
            symmetric,
            static_private: Secret::new(*static_private),
            remote_static: *remote_static,
            remote_ephemeral: None,
        }
    }

    /// `-> e, es, ss` and the payload, which the PSK does not protect. Call it once.
    pub fn read_message_1(
        &mut self,
        c: &impl Crypto,
        message: &[u8],
    ) -> Result<Vec<u8>, NoiseError> {
        if self.remote_ephemeral.is_some() {
            return Err(NoiseError::State);
        }
        if message.len() > MAX_MESSAGE_LEN {
            return Err(NoiseError::TooLong);
        }
        if message.len() < KEY_LEN + TAG_LEN {
            return Err(NoiseError::Truncated);
        }
        let (ephemeral, sealed) = message.split_at(KEY_LEN);
        let ephemeral: [u8; 32] = ephemeral.try_into().expect("split at the key length");
        self.symmetric.mix_hash(c, &ephemeral);
        self.symmetric.mix_key(c, &ephemeral);
        // es: the initiator's ephemeral with the responder's static.
        let mut shared = c.x25519(self.static_private.bytes(), &ephemeral)?;
        self.symmetric.mix_key(c, &shared);
        wipe(&mut shared);
        // ss
        let mut shared = c.x25519(self.static_private.bytes(), &self.remote_static)?;
        self.symmetric.mix_key(c, &shared);
        wipe(&mut shared);
        let payload = self.symmetric.decrypt_and_hash(c, sealed)?;
        self.remote_ephemeral = Some(ephemeral);
        Ok(payload)
    }

    /// `<- e, ee, se, psk` and the payload. Returns the message and the transport ciphers.
    pub fn write_message_2(
        mut self,
        c: &impl Crypto,
        psk: &[u8; 32],
        payload: &[u8],
    ) -> Result<(Vec<u8>, Transport), NoiseError> {
        let remote_ephemeral = self.remote_ephemeral.ok_or(NoiseError::State)?;
        if KEY_LEN + payload.len() + TAG_LEN > MAX_MESSAGE_LEN {
            return Err(NoiseError::TooLong);
        }
        let mut private = [0u8; 32];
        c.random(&mut private)?;
        let ephemeral_private = Secret::new(private);
        wipe(&mut private);
        let ephemeral_public = c.x25519_public(ephemeral_private.bytes())?;
        let mut message = Vec::with_capacity(KEY_LEN + payload.len() + TAG_LEN);
        message.extend_from_slice(&ephemeral_public);
        self.symmetric.mix_hash(c, &ephemeral_public);
        self.symmetric.mix_key(c, &ephemeral_public);
        // ee
        let mut shared = c.x25519(ephemeral_private.bytes(), &remote_ephemeral)?;
        self.symmetric.mix_key(c, &shared);
        wipe(&mut shared);
        // se: the initiator's static with the responder's ephemeral.
        let mut shared = c.x25519(ephemeral_private.bytes(), &self.remote_static)?;
        self.symmetric.mix_key(c, &shared);
        wipe(&mut shared);
        self.symmetric.mix_key_and_hash(c, psk);
        self.symmetric.encrypt_and_hash(c, payload, &mut message)?;
        // Split (section 5.2): the first key is the initiator's sending key.
        let [mut from_server, mut from_client, mut unused] =
            hkdf(c, self.symmetric.chaining_key.bytes(), &[]);
        let transport = Transport {
            receive: Cipher {
                key: Secret::new(from_server),
                counter: 0,
            },
            send: Cipher {
                key: Secret::new(from_client),
                counter: 0,
            },
            hash: self.symmetric.hash,
        };
        wipe(&mut from_server);
        wipe(&mut from_client);
        wipe(&mut unused);
        Ok((message, transport))
    }
}

/// The two transport ciphers a finished handshake leaves, and its hash.
pub struct Transport {
    send: Cipher,
    receive: Cipher,
    hash: [u8; 32],
}

impl Transport {
    /// The handshake hash `h`: the prologue of a re-handshake (connection.md, "Re-handshake").
    pub fn handshake_hash(&self) -> &[u8; 32] {
        &self.hash
    }

    /// Encrypts `data` in place and returns the tag to send after it.
    pub fn seal(&mut self, c: &impl Crypto, data: &mut [u8]) -> Result<[u8; 16], NoiseError> {
        if data.len() + TAG_LEN > MAX_MESSAGE_LEN {
            return Err(NoiseError::TooLong);
        }
        self.send.seal(c, &[], data)
    }

    /// Decrypts one transport message in place and returns its plaintext.
    pub fn open<'a>(
        &mut self,
        c: &impl Crypto,
        message: &'a mut [u8],
    ) -> Result<&'a mut [u8], NoiseError> {
        if message.len() > MAX_MESSAGE_LEN {
            return Err(NoiseError::TooLong);
        }
        let Some(split) = message.len().checked_sub(TAG_LEN) else {
            return Err(NoiseError::Truncated);
        };
        let (body, tag) = message.split_at_mut(split);
        let tag: [u8; 16] = (&*tag).try_into().expect("split at the tag length");
        self.receive.open(c, &[], body, &tag)?;
        Ok(body)
    }
}
