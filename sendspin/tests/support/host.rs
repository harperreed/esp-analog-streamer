// ABOUTME: The host's primitives behind `sendspin::crypto::Crypto`: sha2, x25519-dalek and aes-gcm, for tests and the interop harness.
// ABOUTME: Random bytes come from a script when a test needs fixed keys, and from /dev/urandom otherwise.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Read;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce, Tag};
use esp_shazam_sendspin::crypto::{Crypto, CryptoError};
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

    fn sha1(&self, message: &[u8]) -> [u8; 20] {
        sha1(message)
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

/// SHA-1 (FIPS 180-4) in plain Rust: the host's side of `Crypto::sha1`, checked against
/// published vectors in tests/ws.rs. The firmware uses mbedTLS's.
#[allow(dead_code)] // called directly only by the test that checks it
pub fn sha1(message: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut block = [0u8; 64];
    let mut chunks = message.chunks_exact(64);
    for chunk in &mut chunks {
        block.copy_from_slice(chunk);
        sha1_block(&mut state, &block);
    }
    let rest = chunks.remainder();
    block = [0; 64];
    block[..rest.len()].copy_from_slice(rest);
    block[rest.len()] = 0x80;
    if rest.len() >= 56 {
        sha1_block(&mut state, &block);
        block = [0; 64];
    }
    block[56..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    sha1_block(&mut state, &block);
    let mut digest = [0u8; 20];
    for (out, word) in digest.chunks_exact_mut(4).zip(state) {
        out.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes(bytes.try_into().expect("four bytes"));
    }
    for t in 16..80 {
        w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (t, word) in w.iter().enumerate() {
        let (f, k) = match t / 20 {
            0 => ((b & c) | (!b & d), 0x5a827999),
            1 => (b ^ c ^ d, 0x6ed9eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(*word);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    for (value, add) in state.iter_mut().zip([a, b, c, d, e]) {
        *value = value.wrapping_add(add);
    }
}
