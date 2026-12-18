//! Report package test execution time and optional ready-task choices.
//!
//! The compiler writes the `test-time` record for a test image alone, and no grant document can
//! spell it, so an ordinary executable ignores the runner's time and order variables.

use super::{deadline, sys};
use core::{
    ffi::{CStr, c_char},
    sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering::Relaxed},
};

// The runner sends a one-based prefix. Zero in the unused suffix means
// take the first choice. The count and bounds are shared by all schedulers
// in this test process, even if a test explicitly creates its own threads.
const MAX_DEPTH: usize = 64;
static ORDER: AtomicU64 = AtomicU64::new(0);
static SEARCH: AtomicBool = AtomicBool::new(false);
static PREFIX: [AtomicU16; MAX_DEPTH] = [const { AtomicU16::new(0) }; MAX_DEPTH];
static BOUNDS: [AtomicU16; MAX_DEPTH] = [const { AtomicU16::new(0) }; MAX_DEPTH];
static DEPTH: AtomicUsize = AtomicUsize::new(0);

// A zero bound asks for the seed (zero disables ordering). One asks if
// the seed should be used. Larger bounds ask for a zero-based choice.
// A result equal to the bound stops a search that cannot be completed.
#[unsafe(no_mangle)]
extern "C" fn witchy_test_order(bound: u64) -> u64 {
    if bound == 0 { return ORDER.load(Relaxed); }
    if bound == 1 { return u64::from(!SEARCH.load(Relaxed)); }
    let index = DEPTH.fetch_add(1, Relaxed);
    if index >= MAX_DEPTH { return bound; }
    BOUNDS[index].store(bound as u16, Relaxed);
    u64::from(PREFIX[index].load(Relaxed).saturating_sub(1)).min(bound)
}

static TEST_IMAGE: AtomicBool = AtomicBool::new(false);
pub(super) fn admitted() -> bool {
    TEST_IMAGE.load(Relaxed)
}

// A test can return early without explicitly closing its controller.
// Check outstanding expectations also on the ordinary return path.
static PENDING: AtomicUsize = AtomicUsize::new(0);
pub(super) fn expect_fault() { PENDING.fetch_add(1, Relaxed); }
pub(super) fn used_fault() { PENDING.fetch_sub(1, Relaxed); }
pub(super) fn unused_fault() -> bool { PENDING.load(Relaxed) != 0 }

static WANTED: AtomicBool = AtomicBool::new(false);

/// Read what the runner asks, before the guest can start a thread.
pub(super) fn admit() {
    TEST_IMAGE.store(true, Relaxed);
    unsafe extern "C" {
        fn getenv(name: *const c_char) -> *const c_char;
    }
    // SAFETY: a NUL-terminated name. The launch has not started a thread or
    // changed its environment.
    let asked = unsafe { getenv(c"WITCHY_TEST_CASE_TIME".as_ptr()) };
    WANTED.store(!asked.is_null(), Relaxed);
    let path = unsafe { getenv(c"WITCHY_TEST_TASK_PATH".as_ptr()) };
    if !path.is_null() {
        let raw = unsafe { CStr::from_ptr(path) };
        if let Ok(s) = raw.to_str() {
            for (slot, word) in PREFIX.iter().zip(s.split('.')) {
                slot.store(word.parse().unwrap_or(0), Relaxed);
            }
            SEARCH.store(true, Relaxed);
            ORDER.store(1, Relaxed);
        }
        return;
    }
    let seed = unsafe { getenv(c"WITCHY_TEST_TASK_SEED".as_ptr()) };
    if !seed.is_null() {
        let raw = unsafe { CStr::from_ptr(seed) };
        ORDER.store(raw.to_str().ok().and_then(|s| s.parse().ok()).unwrap_or(0), Relaxed);
    }
}

/// The time the guest is entered, when the runner wants it.
pub(super) fn start() -> Option<u64> {
    if WANTED.load(Relaxed) { deadline::monotonic_ns() } else { None }
}

/// Nanoseconds since `start`, as eight little-endian bytes after the case's answer. The answer
/// must have been flushed.
pub(super) fn report(ns: u64) -> bool {
    if SEARCH.load(Relaxed) {
        // A depth over the limit is never reported as a complete search.
        let depth = DEPTH.load(Relaxed).min(MAX_DEPTH + 1);
        let mut bytes = [0u8; (MAX_DEPTH + 1) * 2];
        let mut len = 0;
        for bound in BOUNDS.iter().take(depth) {
            bytes[len..len + 2].copy_from_slice(&bound.load(Relaxed).to_le_bytes());
            len += 2;
        }
        bytes[len..len + 2].copy_from_slice(&(depth as u16).to_le_bytes());
        len += 2;
        if sys::write(1, &bytes[..len]) != len as isize { return false; }
    }
    let bytes = ns.to_le_bytes();
    sys::write(1, &bytes) == bytes.len() as isize
}
