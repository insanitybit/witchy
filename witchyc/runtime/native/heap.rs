//! Native allocator ABI. Calls are serialized on the guest thread and never
//! suspend. Forked workers have private heap state. The compiler owns the
//! lifetime and aliasing discipline for addresses returned to guest code.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use core::{ffi::c_void, ptr};

#[path = "heap_limit.rs"]
mod limit;
pub(super) use limit::MAX_HEAP_BYTES;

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
        release(empty, 0, 8);

        set_limit(8);
        let full = allocate_bytes(2, 8, 1);
        assert!(!full.is_null());
        assert!(allocate_bytes(2, 1, 1).is_null());
        witchy_release_bytes(full, 8);
        let reused = allocate_bytes(2, 8, 1);
        assert!(!reused.is_null());
        witchy_release_bytes(reused, 8);
        set_limit(MAX_HEAP_BYTES);
    }
}

unsafe extern "C" {
    fn malloc(bytes: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

const INIT: u8 = 0;
const TAKE: u8 = 1;
const READ: u8 = 2;

struct Heap {
    bytes: usize,
    limit: usize,
    granted: bool,
}

static mut HEAP: Heap = Heap { bytes: 0, limit: MAX_HEAP_BYTES, granted: false };

/// Set the manifest's per-guest budget before any guest code can allocate.
pub(super) fn set_limit(limit: usize) {
    unsafe { HEAP.limit = limit };
}

/// How many times the program asked for an allocation (granted or not). A run with
/// `WITCHY_COUNT_ALLOCATIONS` set in its environment says the number on standard output when
/// the program returns: the measure behind "a parse allocates a fixed number of times".
static mut ALLOCATIONS: u64 = 0;

pub(super) fn report_allocations() {
    unsafe extern "C" {
        fn getenv(name: *const core::ffi::c_char) -> *const core::ffi::c_char;
    }
    if !unsafe { getenv(c"WITCHY_COUNT_ALLOCATIONS".as_ptr()) }.is_null() {
        say(*b"allocations: 00000000000000000000\n", unsafe { ALLOCATIONS });
    }
    // `WITCHY_REPORT_LIVE`: the bytes of every allocation not released when the program
    // returns. A program that released each owner once says 0 (scripts/native-vec-fuzz.py).
    if !unsafe { getenv(c"WITCHY_REPORT_LIVE".as_ptr()) }.is_null() {
        say(*b"live bytes:  00000000000000000000\n", unsafe { (*(&raw const HEAP)).bytes } as u64);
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
    unsafe { HEAP.granted = true };
}

/// Issue a checked position identity. Zero is reserved for exhaustion.
#[unsafe(no_mangle)]
extern "C" fn witchy_fresh_position(grant: u64) -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static LAST_POSITION: AtomicU64 = AtomicU64::new(0);
    if grant != 2 || unsafe { !HEAP.granted } {
        trap();
    }
    LAST_POSITION.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| last.checked_add(1))
        .map_or(0, |last| last + 1)
}

/// Allocate uninitialized storage with the guest's allocator capability and byte budget.
/// The caller supplies the target layout. All current guest alignments fit malloc's alignment.
#[unsafe(no_mangle)]
extern "C" fn witchy_allocate_bytes(grant: u64, bytes: usize, align: usize) -> *mut u8 {
    allocate_bytes(grant, bytes, align)
}

fn allocate_bytes(grant: u64, bytes: usize, align: usize) -> *mut u8 {
    let heap = unsafe { &mut *(&raw mut HEAP) };
    if !heap.granted || grant != 2 || !align.is_power_of_two() || align > 8 {
        trap();
    }
    if bytes == 0 {
        return ptr::without_provenance_mut(align);
    }
    unsafe { ALLOCATIONS += 1 };
    if bytes > heap.limit - heap.bytes {
        return ptr::null_mut();
    }
    let data = unsafe { malloc(bytes) }.cast::<u8>();
    if !data.is_null() {
        heap.bytes += bytes;
    }
    data
}

/// Allocate contiguous element storage. Overflow follows the ordinary out-of-space path.
#[unsafe(no_mangle)]
extern "C" fn witchy_allocate_array(grant: u64, count: usize, stride: usize, align: usize) -> *mut u8 {
    witchy_allocate_bytes(grant, count.saturating_mul(stride), align)
}

/// The consuming operation supplies the exact live allocation and its original size.
/// For an empty layout, the pointer is an aligned sentinel and owns no bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_release_bytes(data: *mut u8, bytes: usize) {
    if bytes != 0 {
        unsafe {
            HEAP.bytes -= bytes;
            free(data.cast());
        }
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
    let original: [u16; 4] = kani::any();
    let count: usize = kani::any_where(|count| *count <= original.len());
    let from: usize = kani::any_where(|from| *from < original.len());
    let mut actual = original;
    let base = actual.as_mut_ptr();
    unsafe { witchy_fill_array(base.cast(), count, size_of::<u16>(), base.add(from).cast()); }
    for (index, word) in actual.into_iter().enumerate() {
        assert_eq!(word, if index < count { original[from] } else { original[index] });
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
