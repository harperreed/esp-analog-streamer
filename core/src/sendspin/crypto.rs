// ABOUTME: The primitives Sendspin's Noise suite needs, as a trait the host tests and the firmware each implement.
// ABOUTME: Builds HMAC-SHA-256 on the trait's SHA-256, compares and wipes secrets, and checks an implementation against known answers.

use std::fmt;

/// A primitive refused its input or failed. Carries no detail on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CryptoError;

/// X25519, AES-256-GCM, SHA-256 and random bytes: the `25519_AESGCM_SHA256` suite of
/// connection.md, "Cipher Suites". The firmware implements it on ESP-IDF's mbedTLS.
pub trait Crypto {
    /// SHA-256 of the parts, concatenated.
    fn sha256(&self, parts: &[&[u8]]) -> [u8; 32];
    /// The X25519 shared secret (RFC 7748). An all-zero result, which a low-order public key
    /// produces, is an error.
    fn x25519(&self, private: &[u8; 32], public: &[u8; 32]) -> Result<[u8; 32], CryptoError>;
    /// The public key of `private`.
    fn x25519_public(&self, private: &[u8; 32]) -> Result<[u8; 32], CryptoError>;
    /// Encrypts `data` in place and returns the 16-byte tag.
    fn aes256_gcm_seal(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
    ) -> Result<[u8; 16], CryptoError>;
    /// Decrypts `data` in place when `tag` is right, and leaves no plaintext behind when it is not.
    fn aes256_gcm_open(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
        tag: &[u8; 16],
    ) -> Result<(), CryptoError>;
    /// Bytes from a cryptographically secure generator.
    fn random(&self, out: &mut [u8]) -> Result<(), CryptoError>;
}

/// Thirty-two secret bytes: wiped when dropped, never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; 32]);

impl Secret {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites `bytes` with zeros in a way the optimizer may not remove.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, exclusive reference to one initialized byte.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Whether the slices are equal, in time that depends only on their lengths.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0u8;
    for (x, y) in a.iter().zip(b) {
        difference |= x ^ y;
    }
    std::hint::black_box(difference) == 0
}

const BLOCK: usize = 64;

/// HMAC-SHA-256 (RFC 2104) of `a` followed by `b`.
pub fn hmac_sha256(c: &impl Crypto, key: &[u8], a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&c.sha256(&[key]));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut pad = [0u8; BLOCK];
    for (out, byte) in pad.iter_mut().zip(&block) {
        *out = byte ^ 0x36;
    }
    let mut inner = c.sha256(&[&pad, a, b]);
    for (out, byte) in pad.iter_mut().zip(&block) {
        *out = byte ^ 0x5c;
    }
    let mac = c.sha256(&[&pad, &inner]);
    wipe(&mut block);
    wipe(&mut pad);
    wipe(&mut inner);
    mac
}

fn hex32(text: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&crate::hex_text::decode(text).expect("a hexadecimal constant"));
    out
}

/// Checks an implementation against published answers, so a wrong binding to the platform's
/// library is found at start-up and not as a handshake that never completes. Names the first
/// primitive that fails.
pub fn self_test(c: &impl Crypto) -> Result<(), &'static str> {
    // FIPS 180-2, appendix B.1, split to exercise the multi-part interface.
    if c.sha256(&[b"a", b"", b"bc"])
        != hex32("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    {
        return Err("sha256");
    }
    // RFC 7748 section 6.1.
    let alice = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let alice_public = hex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let bob_public = hex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared = hex32("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    if c.x25519_public(&alice) != Ok(alice_public) {
        return Err("x25519 public key");
    }
    if c.x25519(&alice, &bob_public) != Ok(shared) {
        return Err("x25519");
    }
    if c.x25519(&alice, &[0; 32]).is_ok() {
        return Err("x25519 low-order point");
    }
    // McGrew and Viega, "The Galois/Counter Mode of Operation", test case 16: AES-256, 60 bytes
    // of plaintext, 20 of associated data.
    let key = hex32("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308");
    let nonce: [u8; 12] = [
        0xca, 0xfe, 0xba, 0xbe, 0xfa, 0xce, 0xdb, 0xad, 0xde, 0xca, 0xf8, 0x88,
    ];
    let ad = crate::hex_text::decode("feedfacedeadbeeffeedfacedeadbeefabaddad2").expect("constant");
    let plain = crate::hex_text::decode("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39").expect("constant");
    let cipher = crate::hex_text::decode("522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662").expect("constant");
    let tag: [u8; 16] = [
        0x76, 0xfc, 0x6e, 0xce, 0x0f, 0x4e, 0x17, 0x68, 0xcd, 0xdf, 0x88, 0x53, 0xbb, 0x2d, 0x55,
        0x1b,
    ];
    let mut data = plain.clone();
    if c.aes256_gcm_seal(&key, &nonce, &ad, &mut data) != Ok(tag) || data != cipher {
        return Err("aes-256-gcm seal");
    }
    if c.aes256_gcm_open(&key, &nonce, &ad, &mut data, &tag) != Ok(()) || data != plain {
        return Err("aes-256-gcm open");
    }
    let mut wrong = tag;
    wrong[15] ^= 1;
    let mut data = cipher;
    if c.aes256_gcm_open(&key, &nonce, &ad, &mut data, &wrong)
        .is_ok()
    {
        return Err("aes-256-gcm tag check");
    }
    // A generator that returns the same bytes twice, or nothing but zeros, is not one.
    let (mut first, mut second) = ([0u8; 32], [0u8; 32]);
    if c.random(&mut first).is_err() || c.random(&mut second).is_err() || first == second {
        return Err("random");
    }
    Ok(())
}
