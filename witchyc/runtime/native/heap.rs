//! Native allocator ABI. Workers can allocate concurrently. The compiler
//! enforces lifetime and aliasing rules for addresses given to guest code.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use core::{ffi::c_void, ptr};

#[path = "heap_checked.rs"]
pub(crate) mod checked;

#[cfg(test)]
#[test]
fn pointer_arrays_transfer_ranges_and_release() {
    use checked::{witchy_checked_allocate_array as allocate, witchy_checked_array_range as range,
        witchy_checked_release_array as release};

    witchy_allow_allocator();
    unsafe {
        for count in 0..=4usize {
            for offset in 0..=4usize {
                let source = allocate(2, 4, 1, 1);
                let target = allocate(2, 8, 1, 1);
                assert!(!source.is_null() && !target.is_null());
                let word = [0x55, 0x66, 0x77, 0x88];
                witchy_copy_slice(range(source, 0, count, INIT), word.as_ptr(), count);
                let from = range(source, 0, count, TAKE);
                let to = range(target, offset, count, INIT);
                witchy_copy_slice(to, from, count);
                release(source, 4, 1);

                let bytes = range(target, offset, count, TAKE);
                assert_eq!(core::slice::from_raw_parts(bytes, count), &word[..count]);
                release(target, 8, 1);
            }
        }
        let empty = allocate(2, 0, 8, 8);
        assert_eq!(empty.addr(), 8);
        assert_eq!(range(empty, 0, 0, READ), empty);
        // Exercise growth in this test so it has exclusive use of the shadow table.
        let small = checked::witchy_checked_grow_array(2, empty, 0, 0, 4, 8, 8);
        assert!(!small.is_null());
        range(small, 0, 1, INIT).cast::<u64>().write(73);
        let failed = checked::witchy_checked_grow_array(2, small, 4, 1, usize::MAX, 8, 8);
        assert!(failed.is_null());
        assert_eq!(range(small, 0, 1, READ).cast::<u64>().read(), 73);
        let large = checked::witchy_checked_grow_array(2, small, 4, 1, 8, 8, 8);
        assert!(!large.is_null());
        range(large, 1, 1, INIT).cast::<u64>().write(42);
        let words = range(large, 0, 2, TAKE).cast::<u64>();
        assert_eq!(core::slice::from_raw_parts(words, 2), &[73, 42]);
        release(large, 8, 8);

        let units = allocate(2, 2, 0, 1);
        range(units, 0, 2, INIT);
        let more = checked::witchy_checked_grow_array(2, units, 2, 2, 5, 0, 1);
        assert!(!more.is_null());
        range(more, 0, 2, TAKE);
        release(more, 5, 0);
    }
}

#[cfg(test)]
#[test]
fn grow_from_empty_preserves_prefix_and_overflow_keeps_the_owner() {
    witchy_allow_allocator();
    unsafe {
        let empty = witchy_allocate_array(2, 0, 8, 8);
        let first = witchy_grow_array(2, empty, 0, 0, 2, 8, 8);
        assert!(!first.is_null());
        first.cast::<u64>().write(73);
        for impossible in [usize::MAX / 8, usize::MAX] {
            assert!(witchy_grow_array(2, first, 2, 1, impossible, 8, 8).is_null());
            assert_eq!(first.cast::<u64>().read(), 73);
        }
        let next = witchy_grow_array(2, first, 2, 1, 4096, 8, 8);
        assert!(!next.is_null());
        assert_eq!(next.cast::<u64>().read(), 73);
        next.cast::<u64>().add(4095).write(99);
        witchy_release_bytes(next, 4096 * 8);

        let units = witchy_allocate_array(2, 4, 0, 1);
        let more = witchy_grow_array(2, units, 4, 4, usize::MAX, 0, 1);
        assert_eq!(more.addr(), 1);
        witchy_release_bytes(more, 0);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn large_grow_crosses_a_cache_boundary_only_after_success() {
    witchy_allow_allocator();
    unsafe {
        let start = 2 * 1024 * 1024 + 1;
        let end = 2 * start;
        let old = witchy_allocate_array(2, start, 1, 1);
        assert!(!old.is_null());
        old.write(73);
        assert!(witchy_grow_array(2, old, start, 1, usize::MAX, 1, 1).is_null());
        assert_eq!(old.read(), 73);
        let old_address = old.addr();
        let new = witchy_grow_array(2, old, start, 1, end, 1, 1);
        assert!(!new.is_null());
        assert_ne!(new.addr(), old_address);
        assert_eq!(new.read(), 73);
        new.add(end - 1).write(99);
        witchy_release_bytes(new, end);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn large_growth_uses_only_the_backing_reserved_for_this_owner() {
    assert_eq!(spare(0, LARGE), 0);
    assert_eq!(spare(1, LARGE), 0);
    assert!(spare(usize::MAX, usize::MAX) <= 16 * 1024 * 1024);
    witchy_allow_allocator();
    unsafe {
        let n = LARGE / 2;
        let p = witchy_allocate_array(2, n, 1, 1);
        assert!(!p.is_null());
        p.write_bytes(73, n);
        let q = witchy_grow_array(2, p, n, n, LARGE, 1, 1);
        assert!(!q.is_null());
        assert_eq!(q.addr() % 8, 0);
        assert_eq!(q.read(), 73);
        assert_eq!(q.add(n - 1).read(), 73);
        q.add(n).write_bytes(99, n);
        // The header must fit too. Refusal leaves the old owner live.
        assert!(witchy_grow_array(2, q, LARGE, LARGE, isize::MAX as usize, 1, 1).is_null());
        let next = 2 * LARGE + 4;
        let r = witchy_grow_array(2, q, LARGE, LARGE, next, 1, 1);
        assert_eq!(r, q);
        assert_eq!(r.add(n - 1).read(), 73);
        assert_eq!(r.add(LARGE - 1).read(), 99);
        r.add(next - 1).write(11);
        witchy_release_bytes(r, next);
    }
}

unsafe extern "C" {
    fn malloc(bytes: usize) -> *mut c_void;
    fn realloc(address: *mut c_void, bytes: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

const INIT: u8 = 0;
const TAKE: u8 = 1;
const READ: u8 = 2;

use core::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// The bytes of live allocations, and whether `main` was given an allocator.
/// Atomic: any of the program's threads may allocate.
static BYTES: AtomicUsize = AtomicUsize::new(0);
static HIGH_WATER: AtomicUsize = AtomicUsize::new(0);
// Set once before guest threads start. Fold the optional diagnostics into
// the existing capability check so normal allocations never update a counter.
const GRANT: u8 = 1;
const COUNT: u8 = 2;
const LIVE: u8 = 4;
const PEAK: u8 = 8;
static MODE: AtomicU8 = AtomicU8::new(0);

/// How many times the program asked for an allocation (granted or not). A run with
/// `WITCHY_COUNT_ALLOCATIONS` set in its environment says the number on standard output when
/// the program returns: the measure behind "a parse allocates a fixed number of times".
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

fn diagnostics() -> u8 {
    unsafe extern "C" {
        fn getenv(name: *const core::ffi::c_char) -> *const core::ffi::c_char;
    }
    let count = !unsafe { getenv(c"WITCHY_COUNT_ALLOCATIONS".as_ptr()) }.is_null();
    let live = !unsafe { getenv(c"WITCHY_REPORT_LIVE".as_ptr()) }.is_null();
    let peak = !unsafe { getenv(c"WITCHY_REPORT_PEAK".as_ptr()) }.is_null();
    (if count { COUNT } else { 0 }) | (if live { LIVE } else { 0 }) | (if peak { PEAK } else { 0 })
}

pub(super) fn report_allocations() {
    // A program without an allocator can still request a zero report.
    let mode = MODE.load(Relaxed);
    let flags = if mode == 0 { diagnostics() } else { mode };
    if flags & COUNT != 0 {
        say(*b"allocations: 00000000000000000000\n", ALLOCATIONS.load(Relaxed));
    }
    // Guest allocation payload only. Excludes OS stacks and runtime bookkeeping.
    if flags & PEAK != 0 {
        say(*b"peak bytes:  00000000000000000000\n", HIGH_WATER.load(Relaxed) as u64);
    }
    // `WITCHY_REPORT_LIVE`: the bytes of every allocation not released when the program
    // returns. A program that released each owner once says 0 (scripts/native-vec-fuzz.py).
    if flags & LIVE != 0 {
        say(*b"live bytes:  00000000000000000000\n", BYTES.load(Relaxed) as u64);
    }
}

/// A 13-byte label and a number, on standard output (the stream a run always has; standard
/// error may be closed).
fn say(mut text: [u8; 34], number: u64) {
    unsafe extern "C" {
        fn write(fd: core::ffi::c_int, bytes: *const core::ffi::c_void, len: usize) -> isize;
    }
    let (mut left, mut first) = (number, 32);
    for at in (13..33).rev() {
        text[at] = b'0' + (left % 10) as u8;
        left /= 10;
        if text[at] != b'0' {
            first = at;
        }
    }
    // The number without its leading zeros, after the label.
    text.copy_within(first..34, 13);
    let length = 13 + 34 - first;
    unsafe { write(1, text.as_ptr().cast(), length) };
}

#[cfg(not(kani))]
fn trap() -> ! {
    // The prior runtime used a hardware trap on ABI contract violations.
    hardware_trap::trap()
}

#[cfg(kani)]
fn trap() -> ! {
    panic!("native allocator contract violation")
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_allow_allocator() {
    MODE.store(GRANT | diagnostics(), Relaxed);
}

/// Issue a checked position identity. Zero is reserved for exhaustion.
#[unsafe(no_mangle)]
extern "C" fn witchy_fresh_position(grant: u64) -> u64 {
    static LAST_POSITION: AtomicU64 = AtomicU64::new(0);
    if grant != 2 || MODE.load(Relaxed) & GRANT == 0 {
        trap();
    }
    LAST_POSITION.try_update(Relaxed, Relaxed, |last| last.checked_add(1))
        .map_or(0, |last| last + 1)
}

/// Allocate uninitialized storage with the guest's allocator capability, from the system
/// allocator.
/// The caller supplies the target layout. All current guest alignments fit malloc's alignment.
#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_allocate_bytes(grant: u64, bytes: usize, align: usize) -> *mut u8 {
    allocate_bytes(grant, bytes, align)
}

fn allocate_bytes(grant: u64, bytes: usize, align: usize) -> *mut u8 {
    // SAFETY: no previous storage.
    unsafe { request_bytes(grant, ptr::null_mut(), 0, 0, bytes, align) }
}

/// A nonzero previous extent names an exclusively owned payload. Its
/// initialized prefix fits that extent. No loan into the payload survives
/// growth. Only a successful request transfers the caller's ownership.
unsafe fn request_bytes(grant: u64, old: *mut u8, previous: usize, _prefix: usize, bytes: usize, align: usize) -> *mut u8 {
    let mode = MODE.load(Relaxed);
    if mode & GRANT == 0 || grant != 2 || !align.is_power_of_two() || align > 8 {
        trap();
    }
    if bytes == 0 {
        return ptr::without_provenance_mut(align);
    }
    if mode & COUNT != 0 {
        ALLOCATIONS.fetch_add(1, Relaxed);
    }
    // A single allocation must support pointer offsets throughout its
    // extent. Reject impossible layouts before calling the system allocator.
    if bytes > isize::MAX as usize {
        return ptr::null_mut();
    }
    #[cfg(target_os = "macos")]
    if bytes >= LARGE {
        // All payloads in this size class, including direct allocations,
        // have a private size word in front of the guest's storage.
        if previous >= LARGE && bytes <= unsafe { old.sub(HEADER).cast::<usize>().read() } {
            charge(mode, bytes - previous);
            return old;
        }
        let fresh = large_block(bytes, _prefix);
        if !fresh.is_null() {
            // Both extents count while they coexist. Hidden spare bytes
            // are not part of either guest-visible capacity.
            charge(mode, bytes);
            if previous != 0 {
                unsafe {
                    ptr::copy_nonoverlapping(old, fresh, _prefix);
                    witchy_release_bytes(old, previous);
                }
            }
        }
        return fresh;
    }
    // A small extent can only grow from a smaller one. Empty and
    // zero-stride allocations use sentinels, never libc pointers.
    let data = if previous == 0 {
        unsafe { malloc(bytes) }
    } else {
        unsafe { realloc(old.cast(), bytes) }
    }.cast::<u8>();
    if !data.is_null() {
        charge(mode, bytes - previous);
    }
    data
}

fn charge(mode: u8, added: usize) {
    if mode & (LIVE | PEAK) != 0 {
        let total = BYTES.fetch_add(added, Relaxed) + added;
        if mode & PEAK != 0 {
            HIGH_WATER.fetch_max(total, Relaxed);
        }
    }
}

// On Darwin, a sequence of large in-place reallocations can leave freed
// buffers too large for the system allocator to reuse on the next run.
// Keep the malloc backing stable for a bounded range of growth instead.
// A 16-byte header preserves alignment. Never use allocator padding.
#[cfg(target_os = "macos")]
const LARGE: usize = 2 * 1024 * 1024;
#[cfg(target_os = "macos")]
const HEADER: usize = 16;

#[cfg(target_os = "macos")]
fn spare(prefix: usize, bytes: usize) -> usize {
    // Allow one more geometric step with room for additive growth.
    // Initial allocations and sparse reserves get only their request.
    if prefix == 0 || bytes / 4 > prefix { return 0; }
    bytes.min(prefix.saturating_mul(2)).saturating_add(4096).min(16 * 1024 * 1024)
}

#[cfg(target_os = "macos")]
fn large_block(bytes: usize, prefix: usize) -> *mut u8 {
    let limit = isize::MAX as usize - HEADER;
    if bytes > limit { return ptr::null_mut(); }
    let mut physical = bytes + spare(prefix, bytes).min(limit - bytes);
    let mut base = unsafe { malloc(physical + HEADER) }.cast::<u8>();
    if base.is_null() && physical != bytes {
        // Retry without spare space when the larger request fails.
        physical = bytes;
        base = unsafe { malloc(bytes + HEADER) }.cast::<u8>();
    }
    if base.is_null() { return base; }
    // SAFETY: the system allocation covers the header and physical
    // payload and has natural word alignment. Only the runtime can
    // address the header. Release subtracts the same fixed displacement.
    unsafe {
        base.cast::<usize>().write(physical);
        base.add(HEADER)
    }
}

/// Allocate contiguous element storage. Overflow follows the ordinary out-of-space path.
#[unsafe(no_mangle)]
extern "C" fn witchy_allocate_array(grant: u64, count: usize, stride: usize, align: usize) -> *mut u8 {
    witchy_allocate_bytes(grant, count.saturating_mul(stride), align)
}

/// The caller proved the original extent, an initialized prefix of movable
/// elements, and no remaining loans. The grant and new byte size are checked
/// just as for a fresh request. Null leaves the original allocation intact.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_grow_array(
    grant: u64, data: *mut u8, capacity: usize, length: usize, requested: usize,
    stride: usize, align: usize,
) -> *mut u8 {
    if length > capacity || requested <= capacity {
        trap();
    }
    let previous = capacity * stride;
    let bytes = requested.saturating_mul(stride);
    unsafe { request_bytes(grant, data, previous, length * stride, bytes, align) }
}

/// The consuming operation supplies the exact live allocation and its original size.
/// For an empty layout, the pointer is an aligned sentinel and owns no bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn witchy_release_bytes(data: *mut u8, bytes: usize) {
    if bytes != 0 {
        if MODE.load(Relaxed) & (LIVE | PEAK) != 0 {
            BYTES.fetch_sub(bytes, Relaxed);
        }
        #[cfg(target_os = "macos")]
        let data = if bytes >= LARGE { unsafe { data.sub(HEADER) } } else { data };
        unsafe { free(data.cast()) };
    }
}

/// Initialize a proved vacant range with copies of a live element.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_fill_array(base: *mut u8, count: usize, stride: usize, element: *const u8) {
    if count == 0 || stride == 0 { return; }
    unsafe {
        if stride == 1 {
            ptr::write_bytes(base, element.read(), count);
            return;
        }
        // Copy the complete representation, including any uninitialized padding.
        // The source may overlap the destination. Take its value before extending the run.
        ptr::copy(element, base, stride);
        let mut filled = 1;
        while filled < count {
            let more = filled.min(count - filled);
            ptr::copy_nonoverlapping(base, base.add(filled * stride), more * stride);
            filled += more;
        }
    }
}

#[cfg(test)]
#[test]
fn fill_accepts_a_source_in_the_destination_allocation() {
    let mut bytes = [8u8, 9, 3, 4];
    let base = bytes.as_mut_ptr();
    unsafe { witchy_fill_array(base, 4, 1, base.add(2)); }
    assert_eq!(bytes, [3; 4]);

    let mut words = [1u64, 2, 3, 4];
    let base = words.as_mut_ptr();
    unsafe { witchy_fill_array(base.cast(), 4, size_of::<u64>(), base.add(2).cast()); }
    assert_eq!(words, [3; 4]);
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(6)]
fn filling_copies_an_aliased_element_within_the_target() {
    // Each length and source is a case of its own, over any contents: Kani 0.68 reports a
    // false counterexample for a copy whose length is symbolic.
    for count in 0..=4 {
        for from in 0..4 {
            let original: [u16; 4] = kani::any();
            let mut actual = original;
            let base = actual.as_mut_ptr();
            unsafe { witchy_fill_array(base.cast(), count, size_of::<u16>(), base.add(from).cast()); }
            for (index, word) in actual.into_iter().enumerate() {
                assert_eq!(word, if index < count { original[from] } else { original[index] });
            }
        }
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn witchy_copy_slice(target: *mut u8, source: *const u8, bytes: usize) {
    if bytes != 0 {
        unsafe { ptr::copy(source, target, bytes) };
    }
}

#[cfg(kani)]
#[kani::proof]
fn empty_slice_copy_does_not_access_null_pointers() {
    // Empty copies return before calling the pointer intrinsic.
    unsafe { witchy_copy_slice(ptr::null_mut(), ptr::null(), 0) };
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(9)]
fn slice_copy_preserves_bytes_outside_destination() {
    let original: [u8; 8] = kani::any();
    let source: usize = kani::any_where(|start| *start <= original.len());
    let target: usize = kani::any_where(|start| *start <= original.len());
    let count: usize = kani::any_where(|count| {
        *count <= original.len() - source && *count <= original.len() - target
    });
    let mut actual = original;
    let base = actual.as_mut_ptr();
    // Both ranges fit the same live allocation. They may overlap.
    unsafe { witchy_copy_slice(base.add(target), base.add(source), count) };
    for (index, byte) in actual.into_iter().enumerate() {
        let expected = if (target..target + count).contains(&index) {
            original[source + (index - target)]
        } else {
            original[index]
        };
        assert_eq!(byte, expected);
    }
}
