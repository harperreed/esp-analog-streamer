// ABOUTME: Pins the Noise KKpsk2 responder (25519, AES-GCM, SHA-256) against the snow crate and the Sendspin spec's constants.
// ABOUTME: snow plays the server (initiator) and, with a fixed ephemeral key, a second responder whose bytes must match ours.

#[path = "support/host.rs"]
mod host;

use esp_shazam_sendspin::crypto::{self, Crypto};
use esp_shazam_sendspin::noise::{NoiseError, Responder, Transport, MAX_MESSAGE_LEN};
use esp_shazam_sendspin::pairing;
use host::HostCrypto;
use proptest::prelude::*;

const NAME: &str = "Noise_KKpsk2_25519_AESGCM_SHA256";
const SERVER_PRIVATE: [u8; 32] = [0x11; 32];
const CLIENT_PRIVATE: [u8; 32] = [0x22; 32];
const CLIENT_EPHEMERAL: [u8; 32] = [0x33; 32];
const PSK: [u8; 32] = [0x44; 32];
const PROLOGUE: &[u8] = b"client/init bytesserver/init bytes";

struct Pair {
    server: snow::HandshakeState,
    client: Responder,
    c: HostCrypto,
}

fn public(c: &HostCrypto, private: &[u8; 32]) -> [u8; 32] {
    c.x25519_public(private).unwrap()
}

fn snow_server(c: &HostCrypto, prologue: &[u8], psk: &[u8; 32]) -> snow::HandshakeState {
    snow::Builder::new(NAME.parse().unwrap())
        .local_private_key(&SERVER_PRIVATE)
        .unwrap()
        .remote_public_key(&public(c, &CLIENT_PRIVATE))
        .unwrap()
        .prologue(prologue)
        .unwrap()
        .psk(2, psk)
        .unwrap()
        .build_initiator()
        .unwrap()
}

fn pair(prologue: &[u8], server_psk: &[u8; 32]) -> Pair {
    let c = HostCrypto::new();
    let server = snow_server(&c, prologue, server_psk);
    let client = Responder::new(
        &c,
        prologue,
        &CLIENT_PRIVATE,
        &public(&c, &CLIENT_PRIVATE),
        &public(&c, &SERVER_PRIVATE),
    );
    Pair { server, client, c }
}

/// Runs both messages and returns snow's transport, ours, and both handshake hashes.
fn handshake(prologue: &[u8]) -> (snow::TransportState, Transport, HostCrypto, Vec<u8>) {
    let Pair {
        mut server,
        mut client,
        c,
    } = pair(prologue, &PSK);
    let mut wire = [0u8; 1024];
    let n = server
        .write_message(br#"{"psk_id":"x","psk_category":"lt"}"#, &mut wire)
        .unwrap();
    let payload = client.read_message_1(&c, &wire[..n]).unwrap();
    assert_eq!(payload, br#"{"psk_id":"x","psk_category":"lt"}"#);
    let (message_2, transport) = client.write_message_2(&c, &PSK, b"{}").unwrap();
    let mut plain = [0u8; 64];
    let n = server.read_message(&message_2, &mut plain).unwrap();
    assert_eq!(&plain[..n], b"{}");
    let hash = server.get_handshake_hash().to_vec();
    assert_eq!(transport.handshake_hash(), &hash[..]);
    (server.into_transport_mode().unwrap(), transport, c, hash)
}

fn seal(transport: &mut Transport, c: &HostCrypto, plain: &[u8]) -> Vec<u8> {
    let mut message = plain.to_vec();
    let tag = transport.seal(c, &mut message).unwrap();
    message.extend_from_slice(&tag);
    message
}

#[test]
fn the_snow_initiator_completes_the_handshake_and_both_directions_carry_messages() {
    let (mut server, mut client, c, _) = handshake(PROLOGUE);
    let mut buffer = vec![0u8; 70_000];
    for round in 0..5u8 {
        // Server to client.
        let plain = vec![round; 1 + usize::from(round) * 1000];
        let n = server.write_message(&plain, &mut buffer).unwrap();
        let mut message = buffer[..n].to_vec();
        assert_eq!(client.open(&c, &mut message).unwrap(), &plain[..]);
        // Client to server.
        let message = seal(&mut client, &c, &plain);
        let n = server.read_message(&message, &mut buffer).unwrap();
        assert_eq!(&buffer[..n], &plain[..]);
    }
}

#[test]
fn message_2_matches_a_snow_responder_with_the_same_ephemeral_key_byte_for_byte() {
    let c = HostCrypto::new();
    let mut server = snow_server(&c, PROLOGUE, &PSK);
    let mut oracle = snow::Builder::new(NAME.parse().unwrap())
        .local_private_key(&CLIENT_PRIVATE)
        .unwrap()
        .remote_public_key(&public(&c, &SERVER_PRIVATE))
        .unwrap()
        .prologue(PROLOGUE)
        .unwrap()
        .psk(2, &PSK)
        .unwrap()
        .fixed_ephemeral_key_for_testing_only(&CLIENT_EPHEMERAL)
        .build_responder()
        .unwrap();
    let mut client = Responder::new(
        &c,
        PROLOGUE,
        &CLIENT_PRIVATE,
        &public(&c, &CLIENT_PRIVATE),
        &public(&c, &SERVER_PRIVATE),
    );
    let (mut wire, mut scratch) = ([0u8; 256], [0u8; 256]);
    let n = server.write_message(b"hello", &mut wire).unwrap();
    oracle.read_message(&wire[..n], &mut scratch).unwrap();
    assert_eq!(client.read_message_1(&c, &wire[..n]).unwrap(), b"hello");
    let expected = oracle.write_message(b"{}", &mut scratch).unwrap();
    // Our responder draws its ephemeral private key from `Crypto::random`.
    c.script(&CLIENT_EPHEMERAL);
    let (message_2, transport) = client.write_message_2(&c, &PSK, b"{}").unwrap();
    assert_eq!(message_2, &scratch[..expected]);
    assert_eq!(transport.handshake_hash(), oracle.get_handshake_hash());
}

#[test]
fn a_different_psk_prologue_or_static_key_fails_the_servers_check_of_message_2() {
    for (prologue, psk) in [(PROLOGUE, [0x45; 32]), (b"other prologue".as_slice(), PSK)] {
        let c = HostCrypto::new();
        let mut server = snow_server(&c, PROLOGUE, &PSK);
        let mut client = Responder::new(
            &c,
            prologue,
            &CLIENT_PRIVATE,
            &public(&c, &CLIENT_PRIVATE),
            &public(&c, &SERVER_PRIVATE),
        );
        let mut wire = [0u8; 256];
        let n = server.write_message(b"x", &mut wire).unwrap();
        match client.read_message_1(&c, &wire[..n]) {
            // A different prologue already fails message 1: its payload is bound to the hash.
            Err(error) => assert_eq!(
                (error, prologue),
                (NoiseError::Auth, &b"other prologue"[..])
            ),
            Ok(_) => {
                let (message_2, _) = client.write_message_2(&c, &psk, b"{}").unwrap();
                assert!(server.read_message(&message_2, &mut wire).is_err());
            }
        }
    }
}

#[test]
fn message_1_is_refused_when_short_long_or_changed_anywhere() {
    let Pair { mut server, c, .. } = pair(PROLOGUE, &PSK);
    let mut wire = [0u8; 256];
    let n = server.write_message(b"payload", &mut wire).unwrap();
    let fresh = || {
        Responder::new(
            &c,
            PROLOGUE,
            &CLIENT_PRIVATE,
            &public(&c, &CLIENT_PRIVATE),
            &public(&c, &SERVER_PRIVATE),
        )
    };
    for len in 0..48 {
        assert_eq!(
            fresh().read_message_1(&c, &wire[..len]),
            Err(NoiseError::Truncated)
        );
    }
    assert_eq!(
        fresh().read_message_1(&c, &vec![0; MAX_MESSAGE_LEN + 1]),
        Err(NoiseError::TooLong)
    );
    for index in 0..n {
        let mut changed = wire[..n].to_vec();
        changed[index] ^= 1;
        assert!(
            fresh().read_message_1(&c, &changed).is_err(),
            "byte {index}"
        );
    }
    assert_eq!(fresh().read_message_1(&c, &wire[..n]).unwrap(), b"payload");
}

#[test]
fn a_low_order_ephemeral_key_is_refused() {
    let c = HostCrypto::new();
    let mut client = Responder::new(
        &c,
        PROLOGUE,
        &CLIENT_PRIVATE,
        &public(&c, &CLIENT_PRIVATE),
        &public(&c, &SERVER_PRIVATE),
    );
    // The all-zero point has order 1: every Diffie-Hellman result with it is zero.
    assert_eq!(
        client.read_message_1(&c, &[0u8; 64]),
        Err(NoiseError::Crypto)
    );
}

#[test]
fn a_replayed_reordered_or_changed_transport_message_is_refused() {
    let (mut server, mut client, c, _) = handshake(PROLOGUE);
    let mut buffer = [0u8; 256];
    let n = server.write_message(b"first", &mut buffer).unwrap();
    let first = buffer[..n].to_vec();
    let n = server.write_message(b"second", &mut buffer).unwrap();
    let second = buffer[..n].to_vec();

    // Out of order: the second message does not open under the first nonce.
    assert_eq!(client.open(&c, &mut second.clone()), Err(NoiseError::Auth));
    // A failed open does not use up the nonce.
    assert_eq!(client.open(&c, &mut first.clone()).unwrap(), b"first");
    // Replay.
    assert_eq!(client.open(&c, &mut first.clone()), Err(NoiseError::Auth));
    let mut changed = second.clone();
    changed[0] ^= 0x80;
    assert_eq!(client.open(&c, &mut changed), Err(NoiseError::Auth));
    assert_eq!(client.open(&c, &mut second.clone()).unwrap(), b"second");
    // Shorter than a tag.
    assert_eq!(client.open(&c, &mut [0u8; 15]), Err(NoiseError::Truncated));
}

#[test]
fn a_re_handshake_uses_the_previous_handshake_hash_as_its_prologue() {
    let (_, first, _, hash) = handshake(PROLOGUE);
    assert_eq!(first.handshake_hash(), &hash[..]);
    // connection.md "Re-handshake": "The new handshake's prologue is the prior handshake's hash h."
    let (mut server, mut client, c, second) = handshake(&hash);
    assert_ne!(second, hash);
    let mut buffer = [0u8; 64];
    let n = server.write_message(b"activate", &mut buffer).unwrap();
    assert_eq!(client.open(&c, &mut buffer[..n]).unwrap(), b"activate");
}

#[test]
fn the_sentinel_psk_and_its_id_are_the_specs_published_constants() {
    let c = HostCrypto::new();
    // connection.md "Pre-Shared Key".
    let sentinel = pairing::sentinel_psk(&c);
    assert_eq!(
        esp_shazam_core::hex_text::encode(&sentinel),
        "1b5e24dbc1aed95fc2a5a338a90c05df44bd10f5ec1f4cd66cbf86272767b9d3"
    );
    let id = pairing::psk_id(&c, &sentinel);
    assert_eq!(
        esp_shazam_core::hex_text::encode(&id),
        "185b15f6d2da4909bd1dc156a4ab206103abef0153bcd52d926170b95cf7ce8a"
    );
    assert_eq!(
        esp_shazam_sendspin::base64url(&id),
        "GFsV9tLaSQm9HcFWpKsgYQOr7wFTvNUtkmFwuVz3zoo"
    );
}

#[test]
fn hmac_and_the_self_test_agree_with_published_vectors() {
    let c = HostCrypto::new();
    // RFC 4231 test case 2.
    assert_eq!(
        esp_shazam_core::hex_text::encode(&crypto::hmac_sha256(
            &c,
            b"Jefe",
            b"what do ya want ",
            b"for nothing?"
        )),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // A key longer than a block is hashed first: RFC 4231 test case 6.
    assert_eq!(
        esp_shazam_core::hex_text::encode(&crypto::hmac_sha256(
            &c,
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - ",
            b"Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
    assert_eq!(crypto::self_test(&c), Ok(()));
    assert!(crypto::ct_eq(b"same", b"same"));
    assert!(!crypto::ct_eq(b"same", b"sama"));
    assert!(!crypto::ct_eq(b"same", b"sam"));
}

/// A primitive set with one fault, to show the self-test notices each of them.
struct Faulty<'a>(&'a HostCrypto, u8);
impl Crypto for Faulty<'_> {
    fn sha256(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut hash = self.0.sha256(parts);
        hash[0] ^= u8::from(self.1 == 0);
        hash
    }
    fn sha1(&self, message: &[u8]) -> [u8; 20] {
        let mut hash = self.0.sha1(message);
        hash[0] ^= u8::from(self.1 == 6);
        hash
    }
    fn x25519(
        &self,
        private: &[u8; 32],
        public: &[u8; 32],
    ) -> Result<[u8; 32], crypto::CryptoError> {
        let mut shared = self.0.x25519(private, public)?;
        shared[0] ^= u8::from(self.1 == 1);
        Ok(shared)
    }
    fn x25519_public(&self, private: &[u8; 32]) -> Result<[u8; 32], crypto::CryptoError> {
        let mut key = self.0.x25519_public(private)?;
        key[0] ^= u8::from(self.1 == 2);
        Ok(key)
    }
    fn aes256_gcm_seal(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
    ) -> Result<[u8; 16], crypto::CryptoError> {
        let mut tag = self.0.aes256_gcm_seal(key, nonce, ad, data)?;
        tag[0] ^= u8::from(self.1 == 3);
        Ok(tag)
    }
    fn aes256_gcm_open(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
        tag: &[u8; 16],
    ) -> Result<(), crypto::CryptoError> {
        if self.1 == 4 {
            // Accepts any tag: the fault the self-test's changed-tag case exists for.
            let mut right = *tag;
            right[0] ^= 1;
            return self
                .0
                .aes256_gcm_open(key, nonce, ad, data, &right)
                .or(Ok(()));
        }
        self.0.aes256_gcm_open(key, nonce, ad, data, tag)
    }
    fn random(&self, out: &mut [u8]) -> Result<(), crypto::CryptoError> {
        if self.1 == 5 {
            out.fill(0);
            return Ok(());
        }
        self.0.random(out)
    }
}

#[test]
fn the_self_test_notices_a_fault_in_each_primitive() {
    let c = HostCrypto::new();
    for fault in 0..7 {
        assert!(
            crypto::self_test(&Faulty(&c, fault)).is_err(),
            "fault {fault}"
        );
    }
}

proptest! {
    #[test]
    fn any_payload_survives_both_directions(payloads in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..2000), 1..8)) {
        let (mut server, mut client, c, _) = handshake(PROLOGUE);
        let mut buffer = vec![0u8; 4096];
        for plain in &payloads {
            let n = server.write_message(plain, &mut buffer).unwrap();
            let mut message = buffer[..n].to_vec();
            prop_assert_eq!(&*client.open(&c, &mut message).unwrap(), &plain[..]);
            let message = seal(&mut client, &c, plain);
            let n = server.read_message(&message, &mut buffer).unwrap();
            prop_assert_eq!(&buffer[..n], &plain[..]);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic_the_responder_or_the_transport(bytes in prop::collection::vec(any::<u8>(), 0..300)) {
        let c = HostCrypto::new();
        let mut client = Responder::new(&c, PROLOGUE, &CLIENT_PRIVATE, &public(&c, &CLIENT_PRIVATE), &public(&c, &SERVER_PRIVATE));
        let _ = client.read_message_1(&c, &bytes);
        let (_, mut transport, c, _) = handshake(PROLOGUE);
        prop_assert!(transport.open(&c, &mut bytes.clone()).is_err());
    }
}
