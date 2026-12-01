// ABOUTME: The host's primitives behind `sendspin::crypto::Crypto`: sha2, x25519-dalek and aes-gcm, for tests and the interop harness.
// ABOUTME: Random bytes come from a script when a test needs fixed keys, and from /dev/urandom otherwise.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Read;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce, Tag};
use esp_shazam_core::sendspin::crypto::{Crypto, CryptoError};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

/// Scripted random bytes are handed out first, in order; after that the operating system's.
#[derive(Default)]
pub struct HostCrypto {
    scripted: RefCell<VecDeque<u8>>,
}

impl HostCrypto {
    pub fn new() -> Self {
        Self::default()
    }

    /// The next `random` calls return these bytes.
    #[allow(dead_code)] // not every test binary scripts its random bytes
    pub fn script(&self, bytes: &[u8]) {
        self.scripted.borrow_mut().extend(bytes);
    }
}

impl Crypto for HostCrypto {
    fn sha256(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update(part);
        }
        hash.finalize().into()
    }

    fn x25519(&self, private: &[u8; 32], public: &[u8; 32]) -> Result<[u8; 32], CryptoError> {
        let shared = StaticSecret::from(*private).diffie_hellman(&PublicKey::from(*public));
        // The firmware's mbedTLS refuses a low-order point; the host refuses the same inputs.
        if shared.as_bytes().iter().all(|&byte| byte == 0) {
            return Err(CryptoError);
        }
        Ok(shared.to_bytes())
    }

    fn x25519_public(&self, private: &[u8; 32]) -> Result<[u8; 32], CryptoError> {
        Ok(PublicKey::from(&StaticSecret::from(*private)).to_bytes())
    }

    fn aes256_gcm_seal(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
    ) -> Result<[u8; 16], CryptoError> {
        Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
            .encrypt_in_place_detached(Nonce::from_slice(nonce), ad, data)
            .map(Into::into)
            .map_err(|_| CryptoError)
    }

    fn aes256_gcm_open(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
        tag: &[u8; 16],
    ) -> Result<(), CryptoError> {
        Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
            .decrypt_in_place_detached(Nonce::from_slice(nonce), ad, data, Tag::from_slice(tag))
            .map_err(|_| CryptoError)
    }

    fn random(&self, out: &mut [u8]) -> Result<(), CryptoError> {
        let mut scripted = self.scripted.borrow_mut();
        if scripted.len() >= out.len() {
            for byte in out.iter_mut() {
                *byte = scripted.pop_front().unwrap();
            }
            return Ok(());
        }
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(out))
            .map_err(|_| CryptoError)
    }
}
