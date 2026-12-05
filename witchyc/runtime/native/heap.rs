//! Native allocator ABI. Calls are serialized on the guest thread and never
//! suspend. Forked workers have private heap state. The compiler owns the
//! lifetime and aliasing discipline for addresses returned to guest code.

use core::{ffi::c_void, ptr};

#[path = "heap_checked.rs"]
mod checked;

#[cfg(test)]
#[test]
fn allocated_buffers_transfer_and_release() {
    witchy_allow_allocator();
    unsafe {
        let first = witchy_allocate(2, 1, 1, 4);
        assert!(first > 2);
        let second = witchy_allocate(2, 1, 1, 4);
        assert!(second > 2);
        assert_eq!(witchy_cell(first, 1, 4, u64::from(READ)), 1);
        assert_eq!(witchy_cell(first, 1, 0, u64::from(READ)), 2);
        let value = 7u8;
        witchy_fill(first, 1, 4, &value);
        let address = witchy_cell(first, 1, 0, u64::from(READ));
        assert!(address > 2);
        let payload = witchy_buffer_pointer(first, 1);
        assert_eq!(address as usize, payload.addr());
        assert_eq!(payload.read(), value);
        assert_eq!(witchy_read_word(first, 1, 0, 4), 0x07070707);
        witchy_transfer(first, second, 1, 0, 4, 1);
        assert_eq!(witchy_release(first, 1), 0);
        assert_eq!(witchy_read_word(second, 1, 0, 4), 0x07070707);
        witchy_take_prefix(second, 1, 4);
        assert_eq!(witchy_release(second, 1), 0);

        // Exercise actual ABI operations across empty and partial ranges. The
        // independent word/mask model does not inspect the buffer metadata.
        for count in 0..=4usize {
            for offset in 0..=4usize {
                let source = witchy_allocate(2, 1, 1, 4);
                assert!(source > 2);
                let target = witchy_allocate(2, 1, 1, 8);
                assert!(target > 2);
                let word = 0x8877_6655u64;
                let expected = word & ((1u64 << (count * 8)) - 1);
                witchy_init_word(source, 1, 0, count, word);
                assert_eq!(witchy_read_word(source, 1, 0, count), expected);
                witchy_transfer(source, target, 1, offset, count, 1);
                assert_eq!(witchy_release(source, 1), 0);
                assert_eq!(witchy_read_word(target, 1, offset, count), expected);
                assert_eq!(witchy_release(target, 1), u64::from(count != 0));
                if count != 0 {
                    for index in offset..offset + count {
                        assert!(witchy_cell(target, 1, index, u64::from(TAKE)) > 2);
                    }
                    assert_eq!(witchy_release(target, 1), 0);
                }
            }
        }
        let owner = witchy_allocate(2, 1, 1, 8);
        witchy_init_word(owner, 1, 0, 4, 0x8877_6655);
        let payload = witchy_buffer_pointer(owner, 1);
        let copy_from = payload.add(1);
        witchy_init_slice(owner, 1, 4, copy_from, 3);
        assert_eq!(witchy_read_word(owner, 1, 4, 3), 0x88_7766);
        witchy_take_prefix(owner, 1, 7);
        assert_eq!(witchy_release(owner, 1), 0);

        // Empty owners remain distinct while live, and own no elements.
        let first = witchy_allocate(2, 1, 8, 0);
        let second = witchy_allocate(2, 1, 8, 0);
        assert!(first > 2 && second > 2 && first != second);
        assert_eq!(witchy_cell(first, 1, 0, u64::from(INIT)), 1);
        assert_eq!(witchy_release(first, 1), 0);
        assert_eq!(witchy_release(second, 1), 0);
    }
}

unsafe extern "C" {
    fn malloc(bytes: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

const INIT: u8 = 0;
const TAKE: u8 = 1;
const READ: u8 = 2;

const BYTE_LIMIT: usize = 512 << 20;

struct Heap {
    bytes: usize,
    granted: bool,
}

static mut HEAP: Heap = Heap { bytes: 0, granted: false };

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
    unsafe { core::arch::asm!("brk #0", options(noreturn, nostack)) }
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
    if bytes > BYTE_LIMIT - heap.bytes {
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

// Buffer's checked operations use the same payload layout and shadow
// allocation state as diagnostic Allocation operations. The temporary ABI
// carries addresses as words because it also returns small error codes.
fn address(owner: u64) -> *mut u8 {
    ptr::without_provenance_mut(owner as usize)
}

fn typed(owner: u64, kind: u64) -> *mut checked::Allocation {
    if kind == 0 {
        trap();
    }
    checked::lookup(address(owner), kind)
}

unsafe fn range(allocation: *mut checked::Allocation, from: usize, count: usize, mode: u8) -> *mut u8 {
    unsafe { (*allocation).range(from, count, mode).unwrap_or_else(|| trap()) }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_allocate(grant: u64, kind: u64, stride: u64, count: u64) -> u64 {
    if grant != 2 || unsafe { !HEAP.granted } || kind == 0 || stride == 0 || stride > 2048 {
        trap();
    }
    if count > BYTE_LIMIT as u64 / stride {
        unsafe { ALLOCATIONS += 1 };
        return 1;
    }
    let data = checked::allocate(grant, count as usize, stride as usize, 8, kind);
    if data.is_null() { 2 } else { data.expose_provenance() as u64 }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_capacity(owner: u64, kind: u64) -> u64 {
    unsafe { (*typed(owner, kind)).count as u64 }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_release(owner: u64, kind: u64) -> u64 {
    let allocation = unsafe { &*typed(owner, kind) };
    if !allocation.is_empty() {
        return 1;
    }
    checked::release(address(owner), kind, allocation.count, allocation.stride);
    0
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_cell(owner: u64, kind: u64, index: usize, mode: u64) -> u64 {
    let allocation = unsafe { &mut *typed(owner, kind) };
    if mode > u64::from(READ) {
        trap();
    }
    if index >= allocation.count {
        return 1;
    }
    allocation.range(index, 1, mode as u8)
        .map_or(2, |cell| cell.expose_provenance() as u64)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_read_range(owner: u64, kind: u64, from: usize, count: usize) -> u64 {
    unsafe { range(typed(owner, kind), from, count, READ).expose_provenance() as u64 }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_take_prefix(owner: u64, kind: u64, count: usize) {
    unsafe { range(typed(owner, kind), 0, count, TAKE); }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_transfer(
    source: u64,
    target: u64,
    kind: u64,
    at: usize,
    count: usize,
    take: u64,
) {
    let src = typed(source, kind);
    let dst = typed(target, kind);
    let stride = unsafe { (*src).stride };
    if stride != unsafe { (*dst).stride } || take > 1 || (take != 0 && source == target) {
        trap();
    }
    unsafe {
        let from = range(src, 0, count, if take == 0 { READ } else { TAKE });
        let to = range(dst, at, count, INIT);
        ptr::copy(from, to, count * stride);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_fill(owner: u64, kind: u64, count: usize, element: *const u8) {
    let allocation = typed(owner, kind);
    unsafe {
        let base = range(allocation, 0, count, INIT);
        witchy_fill_array(base, count, (*allocation).stride, element);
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
pub(super) extern "C" fn witchy_read_word(
    handle: u64,
    kind: u64,
    from: usize,
    count: usize,
) -> u64 {
    let buffer = typed(handle, kind);
    if unsafe { (*buffer).stride } != 1 || count > 8 {
        trap();
    }
    let mut word = [0; 8];
    unsafe {
        ptr::copy_nonoverlapping(
            range(buffer, from, count, READ),
            word.as_mut_ptr(),
            count,
        );
    }
    u64::from_le_bytes(word)
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_init_word(
    handle: u64,
    kind: u64,
    from: usize,
    count: usize,
    word: u64,
) {
    let buffer = typed(handle, kind);
    if unsafe { (*buffer).stride } != 1 || count > 8 {
        trap();
    }
    unsafe {
        let bytes = range(buffer, from, count, INIT);
        ptr::copy_nonoverlapping(word.to_le_bytes().as_ptr(), bytes, count);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_init_slice(
    token: u64, kind: u64, at: usize, source: *const u8, count: usize,
) {
    let buffer = typed(token, kind);
    unsafe {
        let target = range(buffer, at, count, INIT);
        if count != 0 {
            // The compiler supplies a live shared slice with this element layout.
            ptr::copy(source, target, count * (*buffer).stride);
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_copy_slice(target: *mut u8, source: *const u8, bytes: usize) {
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

#[unsafe(no_mangle)]
extern "C" fn witchy_buffer_pointer(owner: u64, kind: u64) -> *mut u8 {
    unsafe { range(typed(owner, kind), 0, 0, READ) }
}
