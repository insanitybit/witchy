//! How long a package test's own code runs, told to the runner that asks.
//!
//! The compiler writes the `test-time` record for a test image alone, and no grant document can
//! spell it, so an ordinary executable ignores the runner's `WITCHY_TEST_CASE_TIME`.

use super::{deadline, sys};
use core::{
    ffi::c_char,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

static WANTED: AtomicBool = AtomicBool::new(false);

/// Read what the runner asks, before the guest can start a thread.
pub(super) fn admit() {
    unsafe extern "C" {
        fn getenv(name: *const c_char) -> *const c_char;
    }
    // SAFETY: a NUL-terminated name. The launch has not started a thread or
    // changed its environment.
    let asked = unsafe { getenv(c"WITCHY_TEST_CASE_TIME".as_ptr()) };
    WANTED.store(!asked.is_null(), Relaxed);
}

/// The time the guest is entered, when the runner wants it.
pub(super) fn start() -> Option<u64> {
    if WANTED.load(Relaxed) { deadline::monotonic_ns() } else { None }
}

/// Nanoseconds since `start`, as eight little-endian bytes after the case's answer. The answer
/// must have been flushed.
pub(super) fn report(ns: u64) -> bool {
    let bytes = ns.to_le_bytes();
    sys::write(1, &bytes) == bytes.len() as isize
}
