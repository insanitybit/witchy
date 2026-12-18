//! Native clock and platform randomness adapters.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use core::{
    ffi::{CStr, c_char, c_int},
    mem::MaybeUninit,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};

#[repr(C)]
pub(super) struct Timespec {
    pub(super) seconds: i64,
    pub(super) nanos: i64,
}

const _: () = {
    use core::mem::offset_of;
    assert!(size_of::<Timespec>() == 16 && align_of::<Timespec>() == 8);
    assert!(offset_of!(Timespec, seconds) == 0);
    assert!(offset_of!(Timespec, nanos) == 8);
};

/// A package test's clock. It is pinned at launch, before the guest can start
/// a thread, and only by the `test-clock` record: the compiler writes one for
/// a test image alone, and no grant document can spell it. Once pinned it
/// moves only when a wait has nothing but timers left to wait for.
static PINNED: AtomicBool = AtomicBool::new(false);
static PINNED_NOW: AtomicU64 = AtomicU64::new(0);

fn milliseconds(text: &CStr) -> Option<u64> {
    let bytes = text.to_bytes();
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = core::str::from_utf8(bytes).ok()?.parse().ok()?;
    (value <= i64::MAX as u64).then_some(value)
}

/// Pin the clock at the runner's instant for this case, or at the plan's.
pub(super) fn pin(planned: &CStr) -> bool {
    unsafe extern "C" {
        fn getenv(name: *const c_char) -> *const c_char;
    }
    // SAFETY: a NUL-terminated name. The launch has not started a thread or
    // changed its environment.
    let chosen = unsafe { getenv(c"WITCHY_TEST_CLOCK_MS".as_ptr()) };
    let start = if chosen.is_null() {
        milliseconds(planned)
    } else {
        // SAFETY: getenv returned a live NUL-terminated value.
        milliseconds(unsafe { CStr::from_ptr(chosen) })
    };
    let Some(start) = start else { return false };
    PINNED_NOW.store(start, Relaxed);
    SET_BACK.store(0, Relaxed);
    PINNED.store(true, Relaxed);
    true
}

pub(super) fn pinned() -> bool {
    PINNED.load(Relaxed)
}

/// Move a pinned clock to `due`. It never moves back.
pub(super) fn advance_to(due: u64) {
    PINNED_NOW.fetch_max(due.min(i64::MAX as u64), Relaxed);
}

unsafe extern "C" {
    fn clock_gettime(clock: c_int, out: *mut Timespec) -> c_int;
    #[cfg(all(not(witchy_native_aws_lc), target_os = "macos"))]
    fn arc4random_buf(out: *mut core::ffi::c_void, size: usize);
    #[cfg(all(not(witchy_native_aws_lc), target_os = "linux"))]
    fn getrandom(out: *mut core::ffi::c_void, size: usize, flags: u32) -> isize;
    #[cfg(witchy_native_aws_lc)]
    #[link_name = "aws_lc_fips_0_14_4_RAND_bytes"]
    fn rand_bytes(out: *mut u8, size: usize) -> c_int;
}

fn trap() -> ! {
    hardware_trap::trap()
}

#[cfg(all(target_os = "linux", witchy_native_aws_lc))]
pub(super) fn prepare_random() -> bool {
    // Initialize the provider in the process that will use its DRBG. Its
    // startup checks the running kernel before the guest enters confinement.
    let mut unused = MaybeUninit::<u64>::uninit();
    super::digest::fips_mode() != 0
        && unsafe { rand_bytes(unused.as_mut_ptr().cast(), size_of::<u64>()) == 1 }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_clock_now_ms(grant: u64) -> u64 {
    const CLOCK: u64 = 16;
    const REALTIME: c_int = 0;
    if grant == CLOCK && pinned() {
        return PINNED_NOW.load(Relaxed);
    }
    let mut current = MaybeUninit::<Timespec>::uninit();
    if grant != CLOCK || unsafe { clock_gettime(REALTIME, current.as_mut_ptr()) } != 0 {
        trap();
    }
    let Timespec { seconds, nanos } = unsafe { current.assume_init() };
    if seconds < 0 {
        trap();
    }
    if seconds >= i64::MAX / 1000 {
        return i64::MAX as u64;
    }
    seconds as u64 * 1000 + nanos as u64 / 1_000_000
}

/// How far a pinned run's wall clock has been set back, in all: its monotonic clock reads
/// the wall clock and this, so setting the wall clock back does not take it back.
static SET_BACK: AtomicU64 = AtomicU64::new(0);

/// Nanoseconds on the monotonic clock. A pinned run reads its pinned instant, which moves
/// only as the test moves it, so a test's elapsed times are the same on every run.
#[unsafe(no_mangle)]
extern "C" fn witchy_clock_monotonic_ns(grant: u64) -> u64 {
    const CLOCK: u64 = 16;
    #[cfg(target_os = "macos")]
    const MONOTONIC: c_int = 6;
    #[cfg(not(target_os = "macos"))]
    const MONOTONIC: c_int = 1;
    if grant == CLOCK && pinned() {
        return PINNED_NOW.load(Relaxed).saturating_add(SET_BACK.load(Relaxed)).saturating_mul(1_000_000);
    }
    let mut current = MaybeUninit::<Timespec>::uninit();
    if grant != CLOCK || unsafe { clock_gettime(MONOTONIC, current.as_mut_ptr()) } != 0 {
        trap();
    }
    let Timespec { seconds, nanos } = unsafe { current.assume_init() };
    if seconds < 0 {
        trap();
    }
    (seconds as u64).saturating_mul(1_000_000_000).saturating_add(nanos as u64)
}

/// Set a pinned clock, forward or back as a wall clock may be. The compiler
/// refuses the operation in anything but a test image.
#[unsafe(no_mangle)]
extern "C" fn witchy_clock_set(grant: u64, now: u64) {
    if grant != 16 || !pinned() || now > i64::MAX as u64 {
        trap();
    }
    let before = PINNED_NOW.swap(now, Relaxed);
    SET_BACK.fetch_add(before.saturating_sub(now), Relaxed);
}

#[unsafe(no_mangle)]
extern "C" fn witchy_rand_next(grant: u64) -> u64 {
    const RAND: u64 = 32;
    if grant != RAND {
        trap();
    }
    let mut result = MaybeUninit::<u64>::uninit();
    unsafe {
        #[cfg(witchy_native_aws_lc)]
        if super::digest::fips_mode() == 0
            || rand_bytes(result.as_mut_ptr().cast(), size_of::<u64>()) != 1
        {
            trap();
        }
        #[cfg(all(not(witchy_native_aws_lc), target_os = "macos"))]
        arc4random_buf(result.as_mut_ptr().cast(), size_of::<u64>());
        #[cfg(all(not(witchy_native_aws_lc), target_os = "linux"))]
        {
            let mut filled = 0;
            while filled < size_of::<u64>() {
                let count = getrandom(
                    result.as_mut_ptr().cast::<u8>().add(filled).cast(),
                    size_of::<u64>() - filled,
                    0,
                );
                if count < 0 && super::errno::get() == 4 {
                    continue;
                }
                if count <= 0 || count as usize > size_of::<u64>() - filled {
                    trap();
                }
                filled += count as usize;
            }
        }
        result.assume_init()
    }
}

#[cfg(all(test, not(witchy_native_aws_lc)))]
#[test]
fn clock_and_random_call_platform_adapters() {
    assert!(witchy_clock_now_ms(16) > 0);
    let first = witchy_clock_monotonic_ns(16);
    assert!(first > 0 && witchy_clock_monotonic_ns(16) >= first);
    let _ = witchy_rand_next(32);
}

#[cfg(test)]
#[test]
fn a_pinned_instant_is_plain_decimal_milliseconds() {
    assert_eq!(milliseconds(c"0"), Some(0));
    assert_eq!(milliseconds(c"1767225600000"), Some(1_767_225_600_000));
    assert_eq!(milliseconds(c"9223372036854775807"), Some(i64::MAX as u64));
    for refused in [c"", c"+1", c"-1", c" 1", c"1 ", c"9223372036854775808", c"18446744073709551616"] {
        assert_eq!(milliseconds(refused), None);
    }
}
