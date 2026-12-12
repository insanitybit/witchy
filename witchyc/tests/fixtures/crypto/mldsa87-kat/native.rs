#![no_std]

#[unsafe(no_mangle)]
static witchy_crypto_requirements: u8 = 2 | 8;
#[unsafe(no_mangle)]
static witchy_entry_grants: u64 = 0;
#[unsafe(no_mangle)]
static witchy_launch_plan: [u8; 1] = [0];
#[unsafe(no_mangle)]
static witchy_secret_slots: [u8; 1] = [0];
// The compiler marks a program that links package C code; this one links none.
#[unsafe(no_mangle)]
static witchy_foreign_code: u8 = 0;

static VECTOR: &[u8; 7257] = include_bytes!("vector.bin");

unsafe extern "C" {
    safe fn _exit(status: i32) -> !;
    fn witchy_public_mldsa_verify(
        algorithm: u64,
        key: u64,
        key_len: u64,
        message: u64,
        message_len: u64,
        signature: u64,
        signature_len: u64,
    ) -> u64;
}

#[unsafe(no_mangle)]
extern "C" fn witchy_entry_status(grants: u64) -> u64 {
    if grants != 0 {
        _exit(2);
    }
    let key = VECTOR.as_ptr();
    let message = VECTOR[2592..2630].as_ptr();
    let signature = VECTOR[2630..].as_ptr();
    // Both calls use readable ranges of the immutable known-answer vector.
    if unsafe {
        witchy_public_mldsa_verify(
            87,
            key as u64,
            2592,
            message as u64,
            38,
            signature as u64,
            4627,
        )
    } != 1
    {
        _exit(3);
    }
    if unsafe {
        witchy_public_mldsa_verify(
            87,
            key as u64,
            2592,
            message as u64,
            37,
            signature as u64,
            4627,
        )
    } != 0
    {
        _exit(4);
    }
    0
}
