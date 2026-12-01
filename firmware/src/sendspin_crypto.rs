// ABOUTME: Sendspin's primitives on ESP-IDF's mbedTLS: X25519, AES-256-GCM, SHA-256, SHA-1 and the hardware random number generator.
// ABOUTME: `core::sendspin::crypto::self_test` checks this binding against published answers before a session may use it.

//! No crate brings these in: Wi-Fi already links mbedTLS's SHA-256, its bignum and its
//! Curve25519 (`ecp_mod_p255` is in the image without this module), and the hardware AES
//! driver. This module adds ESP-IDF's GCM on top of that AES.
//!
//! What each call needs in `sdkconfig`, all ESP-IDF v5.5.5 defaults that this project leaves
//! alone (`components/mbedtls/Kconfig`):
//!
//! - `CONFIG_MBEDTLS_ECP_C` and `CONFIG_MBEDTLS_ECP_DP_CURVE25519_ENABLED` for X25519.
//! - `CONFIG_MBEDTLS_GCM_C` for GCM. With `CONFIG_MBEDTLS_HARDWARE_AES` the header
//!   `port/include/gcm_alt.h` maps the `mbedtls_gcm_*` names onto `esp_aes_gcm_*`,
//!   which are the functions bindgen sees. On the ESP32 they run GHASH in software over the
//!   hardware AES block.
//! - `CONFIG_MBEDTLS_HARDWARE_SHA` and `CONFIG_MBEDTLS_HARDWARE_MPI` only choose the engine.
//! - `CONFIG_MBEDTLS_HKDF_C` is not set and not needed: Noise defines its HKDF on HMAC, and
//!   core builds HMAC on [`Crypto::sha256`].
//!
//! mbedTLS allocates its bignums from internal RAM (`CONFIG_MBEDTLS_INTERNAL_MEM_ALLOC`): a few
//! hundred bytes for the length of one scalar multiplication, twice per handshake message.
//!
//! # Failure
//!
//! The hashes cannot return an error through the trait, and a wrong hash must never key a
//! session. A failing hash therefore poisons this value: every later fallible call fails, so
//! no handshake message or ciphertext can be produced from it, and [`Mbed::healthy`] is false.
//!
//! # Random numbers
//!
//! `esp_fill_random` returns true random numbers while Wi-Fi is enabled
//! (`components/esp_hw_support/include/esp_random.h`). The Sendspin thread starts after the
//! station is up, as `ota_auth.rs` relies on for its tokens.

use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;

use esp_idf_svc::sys;
use esp_shazam_sendspin::crypto::{wipe, Crypto, CryptoError};

pub struct Mbed {
    poisoned: Cell<bool>,
}

impl Mbed {
    pub fn new() -> Self {
        Self {
            poisoned: Cell::new(false),
        }
    }

    /// False once a hash failed: the value must not be used again.
    pub fn healthy(&self) -> bool {
        !self.poisoned.get()
    }

    fn check(&self) -> Result<(), CryptoError> {
        if self.poisoned.get() {
            Err(CryptoError)
        } else {
            Ok(())
        }
    }
}

fn ok(code: c_int) -> Result<(), CryptoError> {
    if code == 0 {
        Ok(())
    } else {
        Err(CryptoError)
    }
}

/// The blinding generator `mbedtls_ecp_mul` requires ("This must not be NULL").
unsafe extern "C" fn fill_random(_context: *mut c_void, out: *mut u8, len: usize) -> c_int {
    // SAFETY: mbedTLS passes a buffer writable for `len` bytes.
    unsafe { sys::esp_fill_random(out.cast(), len) };
    0
}

/// `private` times `point`, or times the base point when `point` is `None`.
fn scalar_multiply(private: &[u8; 32], point: Option<&[u8; 32]>) -> Result<[u8; 32], CryptoError> {
    // RFC 7748 section 5: clear the low three bits and the top bit, set bit 254. mbedTLS
    // refuses a Curve25519 scalar that is not in this form.
    let mut scalar = *private;
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;
    let mut out = [0u8; 32];
    // SAFETY: each context is initialized by its `_init` before any other use and freed once
    // below, on every path. All buffers are valid for the lengths passed. `group.G` is the
    // curve's base point, which `mbedtls_ecp_group_load` filled in.
    let result = unsafe {
        let mut group = MaybeUninit::<sys::mbedtls_ecp_group>::zeroed().assume_init();
        let mut multiplier = MaybeUninit::<sys::mbedtls_mpi>::zeroed().assume_init();
        let mut peer = MaybeUninit::<sys::mbedtls_ecp_point>::zeroed().assume_init();
        let mut product = MaybeUninit::<sys::mbedtls_ecp_point>::zeroed().assume_init();
        sys::mbedtls_ecp_group_init(&mut group);
        sys::mbedtls_mpi_init(&mut multiplier);
        sys::mbedtls_ecp_point_init(&mut peer);
        sys::mbedtls_ecp_point_init(&mut product);
        let result = (|| {
            ok(sys::mbedtls_ecp_group_load(
                &mut group,
                sys::mbedtls_ecp_group_id_MBEDTLS_ECP_DP_CURVE25519,
            ))?;
            ok(sys::mbedtls_mpi_read_binary_le(
                &mut multiplier,
                scalar.as_ptr(),
                scalar.len(),
            ))?;
            // Raw pointers from here on: the base point is a field of the group that the same
            // call takes mutably, which C allows and two Rust references would not.
            let group: *mut sys::mbedtls_ecp_group = &mut group;
            let base: *const sys::mbedtls_ecp_point = match point {
                // For Curve25519 this reads the u-coordinate little-endian and clears its top
                // bit, as RFC 7748 section 5 prescribes.
                Some(point) => {
                    ok(sys::mbedtls_ecp_point_read_binary(
                        group,
                        &mut peer,
                        point.as_ptr(),
                        point.len(),
                    ))?;
                    &peer
                }
                None => std::ptr::addr_of!((*group).G),
            };
            // Checks the scalar and the point (low-order points are refused), then runs the
            // constant-time Montgomery ladder.
            ok(sys::mbedtls_ecp_mul(
                group,
                &mut product,
                &multiplier,
                base,
                Some(fill_random),
                std::ptr::null_mut(),
            ))?;
            let mut written = 0usize;
            ok(sys::mbedtls_ecp_point_write_binary(
                group,
                &product,
                sys::MBEDTLS_ECP_PF_UNCOMPRESSED as c_int,
                &mut written,
                out.as_mut_ptr(),
                out.len(),
            ))?;
            if written == out.len() {
                Ok(())
            } else {
                Err(CryptoError)
            }
        })();
        sys::mbedtls_ecp_point_free(&mut product);
        sys::mbedtls_ecp_point_free(&mut peer);
        sys::mbedtls_mpi_free(&mut multiplier);
        sys::mbedtls_ecp_group_free(&mut group);
        result
    };
    wipe(&mut scalar);
    // Noise section 12.1 lets an implementation refuse the all-zero result; this one does,
    // whatever the library's own point check decided.
    if result.is_err() || out.iter().all(|&byte| byte == 0) {
        wipe(&mut out);
        return Err(CryptoError);
    }
    Ok(out)
}

/// Runs `operate` with a GCM context keyed by `key`.
fn with_gcm(
    key: &[u8; 32],
    operate: impl FnOnce(*mut sys::esp_gcm_context) -> c_int,
) -> Result<(), CryptoError> {
    // SAFETY: the context is initialized before use and freed once, on every path; the key
    // is valid for 32 bytes.
    unsafe {
        let mut context = MaybeUninit::<sys::esp_gcm_context>::zeroed().assume_init();
        sys::esp_aes_gcm_init(&mut context);
        let result = ok(sys::esp_aes_gcm_setkey(
            &mut context,
            sys::mbedtls_cipher_id_t_MBEDTLS_CIPHER_ID_AES,
            key.as_ptr(),
            256,
        ))
        .and_then(|()| ok(operate(&mut context)));
        // Frees and zeroes the key schedule.
        sys::esp_aes_gcm_free(&mut context);
        result
    }
}

impl Crypto for Mbed {
    fn sha256(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut digest = [0u8; 32];
        // SAFETY: the context is initialized before use and freed once; every part is valid
        // for its length, and the digest for 32 bytes.
        let result = unsafe {
            let mut context = MaybeUninit::<sys::mbedtls_sha256_context>::zeroed().assume_init();
            sys::mbedtls_sha256_init(&mut context);
            let result = (|| {
                ok(sys::mbedtls_sha256_starts(&mut context, 0))?;
                for part in parts {
                    ok(sys::mbedtls_sha256_update(
                        &mut context,
                        part.as_ptr(),
                        part.len(),
                    ))?;
                }
                ok(sys::mbedtls_sha256_finish(
                    &mut context,
                    digest.as_mut_ptr(),
                ))
            })();
            sys::mbedtls_sha256_free(&mut context);
            result
        };
        if result.is_err() {
            self.poisoned.set(true);
            return [0; 32];
        }
        digest
    }

    fn sha1(&self, message: &[u8]) -> [u8; 20] {
        let mut digest = [0u8; 20];
        // SAFETY: the message is valid for its length and the digest for 20 bytes.
        let code =
            unsafe { sys::mbedtls_sha1(message.as_ptr(), message.len(), digest.as_mut_ptr()) };
        if code != 0 {
            self.poisoned.set(true);
            return [0; 20];
        }
        digest
    }

    fn x25519(&self, private: &[u8; 32], public: &[u8; 32]) -> Result<[u8; 32], CryptoError> {
        self.check()?;
        scalar_multiply(private, Some(public))
    }

    fn x25519_public(&self, private: &[u8; 32]) -> Result<[u8; 32], CryptoError> {
        self.check()?;
        scalar_multiply(private, None)
    }

    fn aes256_gcm_seal(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
    ) -> Result<[u8; 16], CryptoError> {
        self.check()?;
        let mut tag = [0u8; 16];
        // SAFETY: input and output are the same buffer, which ESP-IDF's GCM allows: it runs
        // CTR over each block and hashes the ciphertext afterwards. All lengths are the
        // buffers' own.
        with_gcm(key, |context| unsafe {
            sys::esp_aes_gcm_crypt_and_tag(
                context,
                sys::MBEDTLS_GCM_ENCRYPT as c_int,
                data.len(),
                nonce.as_ptr(),
                nonce.len(),
                ad.as_ptr(),
                ad.len(),
                data.as_ptr(),
                data.as_mut_ptr(),
                tag.len(),
                tag.as_mut_ptr(),
            )
        })?;
        Ok(tag)
    }

    fn aes256_gcm_open(
        &self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        ad: &[u8],
        data: &mut [u8],
        tag: &[u8; 16],
    ) -> Result<(), CryptoError> {
        self.check()?;
        // SAFETY: as in `aes256_gcm_seal`; for decryption the ciphertext is hashed before CTR
        // overwrites it. The library compares the tag in constant time.
        let opened = with_gcm(key, |context| unsafe {
            sys::esp_aes_gcm_auth_decrypt(
                context,
                data.len(),
                nonce.as_ptr(),
                nonce.len(),
                ad.as_ptr(),
                ad.len(),
                tag.as_ptr(),
                tag.len(),
                data.as_ptr(),
                data.as_mut_ptr(),
            )
        });
        if opened.is_err() {
            // No unauthenticated plaintext is left behind, whatever the library did.
            wipe(data);
        }
        opened
    }

    fn random(&self, out: &mut [u8]) -> Result<(), CryptoError> {
        self.check()?;
        // SAFETY: the buffer is writable for its length.
        unsafe { sys::esp_fill_random(out.as_mut_ptr().cast(), out.len()) };
        Ok(())
    }
}
