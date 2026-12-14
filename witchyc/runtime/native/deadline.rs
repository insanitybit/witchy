//! Monotonic time and signal dispositions.

use core::ffi::c_int;

pub(super) fn monotonic_ms() -> Option<u64> {
    monotonic_ns().map(|ns| ns / 1_000_000)
}

#[cfg(target_os = "macos")]
pub(super) fn monotonic_ns() -> Option<u64> {
    unsafe extern "C" {
        safe fn clock_gettime_nsec_np(clock: c_int) -> u64;
    }
    Some(clock_gettime_nsec_np(8))
}

#[cfg(target_os = "linux")]
pub(super) fn monotonic_ns() -> Option<u64> {
    use super::clock_random::Timespec;
    unsafe extern "C" {
        fn clock_gettime(clock: c_int, out: *mut Timespec) -> c_int;
    }
    let mut time = Timespec {
        seconds: 0,
        nanos: 0,
    };
    // SAFETY: the call writes one `Timespec`, and `time` is one.
    if unsafe { clock_gettime(1, &mut time) } != 0 {
        return None;
    }
    if time.seconds < 0 || !(0..1_000_000_000).contains(&time.nanos) {
        return None;
    }
    Some(
        (time.seconds as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(time.nanos as u64),
    )
}

#[cfg(target_os = "macos")]
pub(super) type SignalSet = u32;
#[cfg(target_os = "linux")]
#[repr(C)]
pub(super) struct SignalSet {
    words: [u64; 16],
}

#[cfg(target_os = "macos")]
pub(super) fn empty_signal_set() -> SignalSet {
    0
}
#[cfg(target_os = "linux")]
pub(super) fn empty_signal_set() -> SignalSet {
    SignalSet { words: [0; 16] }
}

#[repr(C)]
pub(super) struct SignalAction {
    pub(super) handler: usize,
    pub(super) mask: SignalSet,
    pub(super) flags: c_int,
    #[cfg(target_os = "linux")]
    restorer: usize,
}

impl SignalAction {
    pub(super) fn new(handler: usize) -> Self {
        Self {
            handler,
            mask: empty_signal_set(),
            flags: 0,
            #[cfg(target_os = "linux")]
            restorer: 0,
        }
    }
}

const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(SignalAction, handler) == 0);
    assert!(offset_of!(SignalAction, mask) == 8);
    assert!(align_of::<SignalAction>() == 8);
    #[cfg(target_os = "macos")]
    {
        assert!(size_of::<SignalSet>() == 4 && align_of::<SignalSet>() == 4);
        assert!(size_of::<SignalAction>() == 16);
        assert!(offset_of!(SignalAction, flags) == 12);
    }
    #[cfg(target_os = "linux")]
    {
        assert!(size_of::<SignalSet>() == 128 && align_of::<SignalSet>() == 8);
        assert!(size_of::<SignalAction>() == 152);
        assert!(offset_of!(SignalAction, flags) == 136);
        assert!(offset_of!(SignalAction, restorer) == 144);
    }
};



