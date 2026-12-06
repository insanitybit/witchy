//! Verification of OIDC RS256 and WebAuthn ES256 signatures with pinned AWS-LC.

use super::{
    digest::fips_mode,
    p384::{key_free, key_new},
    pkix::ffi::{self, Digest, EcKey, PublicKey},
    tls_signer::free_key,
};
use core::{ffi::c_int, ptr::null_mut, slice};

#[repr(transparent)]
struct BigNum(core::ffi::c_void);
#[repr(transparent)]
struct Rsa(core::ffi::c_void);

unsafe extern "C" {
    #[link_name = "aws_lc_fips_0_14_4_BN_bin2bn"]
    fn import_number(bytes: *const u8, length: usize, number: *mut BigNum) -> *mut BigNum;
    #[link_name = "aws_lc_fips_0_14_4_BN_free"]
    fn free_number(number: *mut BigNum);
    #[link_name = "aws_lc_fips_0_14_4_RSA_new"]
    fn new_rsa() -> *mut Rsa;
    #[link_name = "aws_lc_fips_0_14_4_RSA_free"]
    fn free_rsa(key: *mut Rsa);
    #[link_name = "aws_lc_fips_0_14_4_RSA_set0_key"]
    fn set_rsa(
        key: *mut Rsa,
        modulus: *mut BigNum,
        exponent: *mut BigNum,
        private: *mut BigNum,
    ) -> c_int;
    #[link_name = "aws_lc_fips_0_14_4_EC_KEY_set_public_key_affine_coordinates"]
    fn set_ec(key: *mut EcKey, x: *const BigNum, y: *const BigNum) -> c_int;
    #[link_name = "aws_lc_fips_0_14_4_EVP_PKEY_new"]
    fn new_key() -> *mut PublicKey;
    #[link_name = "aws_lc_fips_0_14_4_EVP_PKEY_set1_RSA"]
    fn attach_rsa(key: *mut PublicKey, rsa: *mut Rsa) -> c_int;
    #[link_name = "aws_lc_fips_0_14_4_EVP_PKEY_set1_EC_KEY"]
    fn attach_ec(key: *mut PublicKey, ec: *mut EcKey) -> c_int;
    #[link_name = "aws_lc_fips_0_14_4_EVP_sha256"]
    fn sha256() -> *const Digest;
}

/// Attach the public components, using the same canonical encoding and
/// modulus size as the Wasmtime provider.
fn rsa_key(key: *mut PublicKey, modulus: &[u8], exponent: &[u8]) -> bool {
    if modulus[0] == 0 || exponent[0] == 0 || modulus.len() == 256 && modulus[0] < 128 {
        return false;
    }
    // Each constructor either allocates its object or returns null. RSA_set0_key
    // takes both numbers on success. EVP_PKEY_set1_RSA acquires its own reference.
    unsafe {
        let n = import_number(modulus.as_ptr(), modulus.len(), null_mut());
        let e = import_number(exponent.as_ptr(), exponent.len(), null_mut());
        let rsa = new_rsa();
        let loaded =
            !n.is_null() && !e.is_null() && !rsa.is_null() && set_rsa(rsa, n, e, null_mut()) == 1;
        if !loaded {
            free_number(n);
            free_number(e);
        }
        let attached = loaded && attach_rsa(key, rsa) == 1;
        free_rsa(rsa);
        attached
    }
}

fn ec_key(key: *mut PublicKey, point: &[u8]) -> bool {
    if point[0] != 4 {
        return false;
    }
    let (x, y) = point[1..].split_at(32);
    // The coordinates are copied by the provider, which checks the point is
    // on P-256. EVP_PKEY_set1_EC_KEY acquires its own reference.
    unsafe {
        let x = import_number(x.as_ptr(), x.len(), null_mut());
        let y = import_number(y.as_ptr(), y.len(), null_mut());
        let ec = key_new(ffi::P256);
        let attached = !x.is_null()
            && !y.is_null()
            && !ec.is_null()
            && set_ec(ec, x, y) == 1
            && attach_ec(key, ec) == 1;
        free_number(x);
        free_number(y);
        key_free(ec);
        attached
    }
}

fn verify(message: &[u8], signature: &[u8], load: impl FnOnce(*mut PublicKey) -> bool) -> u64 {
    // The context reads the spans synchronously. With a new RSA key, the
    // provider chooses PKCS#1 v1.5 padding, as in the Wasmtime backend.
    unsafe {
        let key = new_key();
        let context = if !key.is_null() && load(key) {
            ffi::new_digest_context()
        } else {
            null_mut()
        };
        let verified = !context.is_null()
            && ffi::digest_verify_init(context, null_mut(), sha256(), null_mut(), key) == 1
            && ffi::digest_verify(
                context,
                signature.as_ptr(),
                signature.len(),
                message.as_ptr(),
                message.len(),
            ) == 1;
        ffi::free_digest_context(context);
        free_key(key);
        ffi::clear_error();
        u64::from(verified)
    }
}

/// The emitter supplies readable spans. An empty message may have no address.
unsafe fn input<'a>(address: *const u8, length: usize) -> &'a [u8] {
    if length == 0 {
        c"".to_bytes()
    } else {
        unsafe { slice::from_raw_parts(address, length) }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_public_rsa_pkcs1_sha256_verify(
    modulus: *const u8,
    modulus_len: usize,
    exponent: *const u8,
    exponent_len: usize,
    message: *const u8,
    message_len: usize,
    signature: *const u8,
    signature_len: usize,
) -> u64 {
    if !(256..=1024).contains(&modulus_len)
        || !(1..=5).contains(&exponent_len)
        || signature_len != modulus_len
        || message_len > 64 << 20
        || fips_mode() == 0
    {
        return 0;
    }
    // All nonempty spans are readable as guaranteed by the emitter.
    let (modulus, exponent, message, signature) = unsafe {
        (
            input(modulus, modulus_len),
            input(exponent, exponent_len),
            input(message, message_len),
            input(signature, signature_len),
        )
    };
    verify(message, signature, |key| rsa_key(key, modulus, exponent))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_public_p256_verify(
    key: *const u8,
    key_len: usize,
    message: *const u8,
    message_len: usize,
    signature: *const u8,
    signature_len: usize,
) -> u64 {
    if key_len != 65
        || !(8..=72).contains(&signature_len)
        || message_len > 64 << 20
        || fips_mode() == 0
    {
        return 0;
    }
    // All nonempty spans are readable as guaranteed by the emitter.
    let (point, message, signature) = unsafe {
        (
            input(key, key_len),
            input(message, message_len),
            input(signature, signature_len),
        )
    };
    verify(message, signature, |key| ec_key(key, point))
}
