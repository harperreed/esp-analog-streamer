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
    /// SHA-1, for the WebSocket handshake's accept value alone (RFC 6455 section 4.2.2). The
    /// firmware already links it for Wi-Fi; nothing secret depends on it.
    fn sha1(&self, message: &[u8]) -> [u8; 20];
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

/// Thirty-two secret bytes: wiped when dropped, never printed, compared in constant time.
#[derive(Clone)]
pub struct Secret([u8; 32]);

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        ct_eq(&self.0, &other.0)
    }
}

impl Eq for Secret {}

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

/// A published vector written as hexadecimal digits, turned into bytes when the crate is
/// compiled: the device carries the bytes and no decoder for them.
const fn hex<const N: usize>(text: &str) -> [u8; N] {
    const fn digit(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("a hexadecimal constant"),
        }
    }
    let text = text.as_bytes();
    assert!(text.len() == 2 * N);
    let mut out = [0u8; N];
    let mut index = 0;
    while index < N {
        out[index] = digit(text[2 * index]) << 4 | digit(text[2 * index + 1]);
        index += 1;
    }
    out
}

// FIPS 180-2, appendices A.1 and B.1.
const SHA1_ABC: [u8; 20] = hex("a9993e364706816aba3e25717850c26c9cd0d89d");
const SHA256_ABC: [u8; 32] =
    hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
// RFC 7748 section 6.1.
const X25519_PRIVATE: [u8; 32] =
    hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
const X25519_PUBLIC: [u8; 32] =
    hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
const X25519_PEER: [u8; 32] =
    hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
const X25519_SHARED: [u8; 32] =
    hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
// McGrew and Viega, "The Galois/Counter Mode of Operation", test case 16: AES-256, 60 bytes of
// plaintext, 20 of associated data.
const GCM_KEY: [u8; 32] = hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308");
const GCM_NONCE: [u8; 12] = hex("cafebabefacedbaddecaf888");
const GCM_AD: [u8; 20] = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
const GCM_PLAIN: [u8; 60] = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
const GCM_CIPHER: [u8; 60] = hex("522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662");
const GCM_TAG: [u8; 16] = hex("76fc6ece0f4e1768cddf8853bb2d551b");

/// Checks an implementation against published answers, so a wrong binding to the platform's
/// library is found at start-up and not as a handshake that never completes. Names the first
/// primitive that fails.
pub fn self_test(c: &impl Crypto) -> Result<(), &'static str> {
    // Split to exercise the multi-part interface.
    if c.sha256(&[b"a", b"", b"bc"]) != SHA256_ABC {
        return Err("sha256");
    }
    if c.sha1(b"abc") != SHA1_ABC {
        return Err("sha1");
    }
    if c.x25519_public(&X25519_PRIVATE) != Ok(X25519_PUBLIC) {
        return Err("x25519 public key");
    }
    if c.x25519(&X25519_PRIVATE, &X25519_PEER) != Ok(X25519_SHARED) {
        return Err("x25519");
    }
    if c.x25519(&X25519_PRIVATE, &[0; 32]).is_ok() {
        return Err("x25519 low-order point");
    }
    let mut data = GCM_PLAIN;
    if c.aes256_gcm_seal(&GCM_KEY, &GCM_NONCE, &GCM_AD, &mut data) != Ok(GCM_TAG)
        || data != GCM_CIPHER
    {
        return Err("aes-256-gcm seal");
    }
    if c.aes256_gcm_open(&GCM_KEY, &GCM_NONCE, &GCM_AD, &mut data, &GCM_TAG) != Ok(())
        || data != GCM_PLAIN
    {
        return Err("aes-256-gcm open");
    }
    let mut wrong = GCM_TAG;
    wrong[15] ^= 1;
    let mut data = GCM_CIPHER;
    if c.aes256_gcm_open(&GCM_KEY, &GCM_NONCE, &GCM_AD, &mut data, &wrong)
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
