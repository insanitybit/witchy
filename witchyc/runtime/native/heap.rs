//! Native buffer ABI. Calls are serialized on the guest thread and never
//! suspend. Forked workers have private heap state. The compiler owns the
//! lifetime and aliasing discipline for addresses returned to guest code.

use super::{heap_layout, heap_range, heap_slots::Slots};
use core::{ffi::c_void, mem::size_of, ptr, slice};

#[cfg(test)]
#[test]
fn allocated_buffers_transfer_and_release() {
    witchy_allow_allocator();
    unsafe {
        let first = witchy_allocate(2, 1, 1, 4);
        assert!(first > u64::from(u32::MAX));
        let second = witchy_allocate(2, 1, 1, 4);
        assert!(second > u64::from(u32::MAX));
        assert_eq!(witchy_cell(first, 1, 4, u64::from(READ)), 1);
        assert_eq!(witchy_cell(first, 1, 0, u64::from(READ)), 2);
        let value = 7u8;
        witchy_fill(first, 1, 4, &value);
        let address = witchy_cell(first, 1, 0, u64::from(READ));
        assert!(address > 2);
        #[cfg(not(miri))]
        assert_eq!(
            ptr::with_exposed_provenance::<u8>(address as usize).read(),
            value
        );
        #[cfg(miri)]
        {
            let payload = Buffer::payload(live(first));
            assert_eq!(address as usize, payload.addr());
            assert_eq!(payload.read(), value);
        }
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
                assert!(source > u64::from(u32::MAX));
                let target = witchy_allocate(2, 1, 1, 8);
                assert!(target > u64::from(u32::MAX));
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
        // A legacy checked buffer is named by slot and generation. After
        // its release, a buffer made at the same address is not reached through the old name.
        let mut old = witchy_allocate(2, 1, 8, 4);
        let mut reused = false;
        for _ in 0..64 {
            let address = live(old) as usize;
            assert_eq!(witchy_release(old, 1), 0);
            let next = witchy_allocate(2, 1, 8, 4);
            let again = live(next) as usize == address;
            if again {
                reused = true;
                assert_ne!(next, old);
                assert!((&*(&raw const HEAP)).slots.get(old).is_none(), "a stale handle names the new buffer");
                assert_eq!(witchy_read_range(next, 1, 0, 0) as usize, address + size_of::<Buffer>());
            }
            old = next;
            if again {
                break;
            }
        }
        assert!(reused, "the allocator gave no address again in 64 tries");
        assert_eq!(witchy_release(old, 1), 0);

    }
}

unsafe extern "C" {
    fn malloc(bytes: usize) -> *mut c_void;
    fn free(address: *mut c_void);
}

const INIT: u8 = 0;
const TAKE: u8 = 1;
const READ: u8 = 2;

#[repr(C)]
struct Buffer {
    capacity: usize,
    stride: usize,
    bytes: usize,
    occupied: u32,
    prefix: u32,
    kind: u64,
}

#[cfg(not(kani))]
const HEAP_SLOTS: usize = 1 << 18;
#[cfg(kani)]
const HEAP_SLOTS: usize = 4;

/// Compiled code reads the slot table in place at `witchy_heap` (its first field) for a proved
/// cell access; see src/compiler/native/body/cells.rs. The slot count is `SLOTS` there.
#[repr(C)]
struct Heap {
    slots: Slots<ptr::NonNull<Buffer>, HEAP_SLOTS>,
    bytes: usize,
    granted: bool,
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

// The layout compiled code reads in place (src/compiler/native/body/cells.rs): a change here
// that does not change that file too fails to compile.
const _: () = {
    assert!(size_of::<Buffer>() == 40);
    assert!(core::mem::offset_of!(Buffer, capacity) == 0);
    assert!(core::mem::offset_of!(Buffer, stride) == 8);
    assert!(core::mem::offset_of!(Buffer, occupied) == 24);
    assert!(core::mem::offset_of!(Buffer, prefix) == 28);
    assert!(core::mem::offset_of!(Buffer, kind) == 32);
    assert!(core::mem::offset_of!(Heap, slots) == 0);
    assert!(super::heap_slots::SLOT_BYTES == 16 && super::heap_slots::SLOT_GENERATION == 8);
    #[cfg(not(kani))]
    assert!(size_of::<Slots<ptr::NonNull<Buffer>, HEAP_SLOTS>>() == (1 << 18) * 16 + 8);
};

#[unsafe(export_name = "witchy_heap")]
static mut HEAP: Heap = Heap {
    slots: Slots::new(),
    bytes: 0,
    granted: false,
};

#[cfg(not(kani))]
fn trap() -> ! {
    // The prior runtime used a hardware trap on ABI contract violations.
    unsafe { core::arch::asm!("brk #0", options(noreturn, nostack)) }
}

#[cfg(kani)]
fn trap() -> ! {
    panic!("native buffer contract violation")
}

impl Buffer {
    // The metadata reference ends at the header. Derive payload and bitmap
    // pointers from the original malloc pointer to retain allocation provenance.
    unsafe fn payload(buffer: *mut Self) -> *mut u8 {
        unsafe { buffer.add(1).cast() }
    }

    unsafe fn permits(buffer: *mut Self, from: usize, end: usize, mode: u8) -> bool {
        let header = unsafe { &*buffer };
        let start = unsafe { Self::payload(buffer).add(header.capacity * header.stride) };
        let bitmap = unsafe { slice::from_raw_parts(start, header.capacity.div_ceil(8)) };
        heap_range::permits(bitmap, header.prefix as usize, from, end, mode)
    }

    unsafe fn mark(buffer: *mut Self, from: usize, end: usize, mode: u8) {
        if from == end || mode == READ {
            return;
        }
        let header = unsafe { &*buffer };
        let start = unsafe { Self::payload(buffer).add(header.capacity * header.stride) };
        let bitmap = unsafe { slice::from_raw_parts_mut(start, header.capacity.div_ceil(8)) };
        let Some((prefix, occupied)) = heap_range::mark(
            bitmap,
            header.prefix,
            header.occupied,
            from as u32,
            end as u32,
            mode,
        ) else {
            trap()
        };
        unsafe {
            (*buffer).prefix = prefix;
            (*buffer).occupied = occupied;
        }
    }

    unsafe fn range(buffer: *mut Self, from: usize, count: usize, mode: u8) -> *mut u8 {
        let Some(end) = from.checked_add(count) else {
            trap()
        };
        let header = unsafe { &*buffer };
        if end > header.capacity || !unsafe { Self::permits(buffer, from, end, mode) } {
            trap();
        }
        let offset = from * header.stride;
        if mode == READ
            && from <= header.prefix as usize
            && end > header.prefix as usize
        {
            unsafe { (*buffer).prefix = end as u32 };
        }
        unsafe { Self::payload(buffer).add(offset) }
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(12)]
fn admitted_sparse_read_stays_in_payload() {
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [u8; 8],
        bitmap: u8,
    }
    let bitmap: u8 = kani::any();
    let from: u8 = kani::any();
    let end: u8 = kani::any();
    kani::assume(from <= end && end <= 8);
    let mut fixture = Fixture {
        header: Buffer {
            capacity: 8,
            stride: 1,
            bytes: size_of::<Fixture>(),
            occupied: bitmap.count_ones(),
            prefix: bitmap.trailing_ones(),
            kind: 1,
        },
        payload: [0; 8],
        bitmap,
    };
    kani::assume(heap_range::permits(
        &[bitmap],
        fixture.header.prefix as usize,
        from as usize,
        end as usize,
        READ,
    ));
    kani::cover(from == 0 && end == 8, "a full initialized buffer is read");
    let pointer = unsafe {
        Buffer::range(
            &raw mut fixture.header,
            from as usize,
            (end - from) as usize,
            READ,
        )
    };
    let expected = unsafe { fixture.payload.as_mut_ptr().add(from as usize) };
    assert_eq!(pointer, expected);
    assert!(fixture.header.prefix <= fixture.bitmap.trailing_ones());
}

/// With `WITCHY_HEAP_AUDIT` in the environment, a buffer's bookkeeping is recounted from its
/// bitmap whenever it is released: a count or prefix that disagrees with the cells traps. This
/// is how the inline cell accesses of proved code are checked against this runtime
/// (scripts/native-checked.py).
fn audit(buffer: *mut Buffer) {
    static mut CHECKED: u8 = 0;
    unsafe extern "C" {
        fn getenv(name: *const core::ffi::c_char) -> *const core::ffi::c_char;
    }
    unsafe {
        if CHECKED == 0 {
            CHECKED = if getenv(c"WITCHY_HEAP_AUDIT".as_ptr()).is_null() { 1 } else { 2 };
        }
        if CHECKED != 2 {
            return;
        }
    }
    let header = unsafe { &*buffer };
    let start = unsafe { Buffer::payload(buffer).add(header.capacity * header.stride) };
    let bitmap = unsafe { slice::from_raw_parts(start, header.capacity.div_ceil(8)) };
    if !heap_range::audit(bitmap, header.capacity, header.occupied, header.prefix as usize) {
        trap();
    }
}

fn live(handle: u64) -> *mut Buffer {
    let Some(buffer) = (unsafe { (&*(&raw const HEAP)).slots.get(handle) }) else {
        trap()
    };
    buffer.as_ptr()
}

fn typed(handle: u64, kind: u64) -> *mut Buffer {
    let buffer = live(handle);
    if unsafe { (*buffer).kind } != kind {
        trap();
    }
    buffer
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
    allocate_bytes(grant, bytes, align, 0)
}

fn allocate_bytes(grant: u64, bytes: usize, align: usize, overhead: usize) -> *mut u8 {
    let heap = unsafe { &mut *(&raw mut HEAP) };
    if !heap.granted || grant != 2 || !align.is_power_of_two() || align > 8 {
        trap();
    }
    if bytes == 0 {
        return ptr::without_provenance_mut(align);
    }
    unsafe { ALLOCATIONS += 1 };
    if bytes > heap_layout::BYTE_LIMIT as usize - heap.bytes {
        return ptr::null_mut();
    }
    let Some(actual) = bytes.checked_add(overhead) else { return ptr::null_mut() };
    let data = unsafe { malloc(actual) }.cast::<u8>();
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

/// Checked builds keep independent initialization bits behind the same thin-pointer interface.
#[unsafe(no_mangle)]
extern "C" fn witchy_checked_allocate_array(grant: u64, count: usize, stride: usize, align: usize) -> *mut u8 {
    let bytes = count.saturating_mul(stride);
    let bitmap = count.div_ceil(8);
    // An empty array uses a sentinel. A nonempty array with zero stride
    // still needs one checked initialization bit per logical element.
    if count == 0 { return allocate_bytes(grant, 0, align, 0); }
    if count > u32::MAX as usize { return ptr::null_mut(); }
    let overhead = size_of::<Buffer>() + bitmap;
    let allocation = if bytes == 0 {
        // Charge the instrumentation against the budget in checked mode.
        allocate_bytes(grant, overhead, align, 0)
    } else {
        allocate_bytes(grant, bytes, align, overhead)
    };
    if allocation.is_null() {
        return allocation;
    }
    unsafe {
        let header = allocation.cast::<Buffer>();
        header.write(Buffer { capacity: count, stride, bytes, occupied: 0, prefix: 0, kind: 1 });
        let data = Buffer::payload(header);
        data.add(bytes).write_bytes(0, bitmap);
        data
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_checked_array_range(data: *mut u8, index: usize, count: usize, mode: u8) -> *mut u8 {
    if data.addr() <= 8 {
        if data.is_null() || index != 0 || count != 0 { trap() }
        return data;
    }
    unsafe {
        let header = data.cast::<Buffer>().sub(1);
        let address = Buffer::range(header, index, count, mode);
        Buffer::mark(header, index, index + count, mode);
        address
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_checked_release_array(data: *mut u8, count: usize, stride: usize) {
    if data.addr() <= 8 {
        if data.is_null() || count != 0 { trap() }
        return;
    }
    unsafe {
        let header = data.cast::<Buffer>().sub(1);
        audit(header);
        if (*header).capacity != count || (*header).stride != stride || (*header).occupied != 0 { trap() }
        let charged = if stride == 0 { size_of::<Buffer>() + count.div_ceil(8) } else { (*header).bytes };
        witchy_release_bytes(header.cast(), charged);
    }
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

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_allocate(grant: u64, kind: u64, stride: u64, count: u64) -> u64 {
    unsafe { ALLOCATIONS += 1 };
    let heap = unsafe { &mut *(&raw mut HEAP) };
    if !heap.granted || grant != 2 || kind == 0 || stride == 0 || stride > 2048 {
        trap();
    }
    let Some(layout) = heap_layout::layout(
        stride,
        count,
        size_of::<Buffer>() as u64,
    ) else {
        return 1;
    };
    if !heap.slots.has_room() {
        return 3;
    }
    let bytes = layout.total as usize;
    if bytes > heap_layout::BYTE_LIMIT as usize - heap.bytes {
        return 2;
    }
    let Some(buffer) = ptr::NonNull::new(unsafe { malloc(bytes) }.cast::<Buffer>()) else {
        return 2;
    };
    unsafe {
        buffer.as_ptr().write(Buffer {
            capacity: count as usize,
            stride: stride as usize,
            bytes,
            occupied: 0,
            prefix: 0,
            kind,
        });
        Buffer::payload(buffer.as_ptr())
            .add(layout.payload as usize)
            .write_bytes(0, layout.bitmap as usize);
    }
    let Some(issued) = heap.slots.insert(buffer) else {
        unsafe { free(buffer.as_ptr().cast()) };
        return 3;
    };
    heap.bytes += bytes;
    issued
}

#[unsafe(no_mangle)]
extern "C" fn witchy_capacity(handle: u64, kind: u64) -> u64 {
    unsafe { (*typed(handle, kind)).capacity as u64 }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_release(handle: u64, kind: u64) -> u64 {
    let buffer = typed(handle, kind);
    audit(buffer);
    let header = unsafe { &*buffer };
    if header.prefix != 0 || header.occupied != 0 {
        return 1;
    }
    let heap = unsafe { &mut *(&raw mut HEAP) };
    if heap.slots.remove(handle).is_none() {
        trap();
    }
    heap.bytes -= header.bytes;
    unsafe { free(buffer.cast()) };
    0
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_cell(handle: u64, kind: u64, index: usize, mode: u64) -> u64 {
    let buffer = typed(handle, kind);
    if mode > u64::from(READ) {
        trap();
    }
    if index >= unsafe { (*buffer).capacity } {
        return 1;
    }
    if !unsafe { Buffer::permits(buffer, index, index + 1, mode as u8) } {
        return 2;
    }
    unsafe {
        Buffer::mark(buffer, index, index + 1, mode as u8);
        // The address points past the header of a live allocation, so it
        // cannot equal the small integer error codes.
        Buffer::payload(buffer)
            .add(index * (*buffer).stride)
            .expose_provenance() as u64
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_read_range(handle: u64, kind: u64, from: usize, count: usize) -> u64 {
    unsafe { Buffer::range(typed(handle, kind), from, count, READ).expose_provenance() as u64 }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_take_prefix(handle: u64, kind: u64, count: usize) {
    let buffer = typed(handle, kind);
    unsafe {
        Buffer::range(buffer, 0, count, TAKE);
        Buffer::mark(buffer, 0, count, TAKE);
    }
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
    unsafe { transfer_buffers(src, dst, at, count, stride, take != 0) }
}

unsafe fn transfer_buffers(
    src: *mut Buffer,
    dst: *mut Buffer,
    at: usize,
    count: usize,
    stride: usize,
    take: bool,
) {
    unsafe {
        let from = Buffer::range(src, 0, count, if take { TAKE } else { READ });
        let to = Buffer::range(dst, at, count, INIT);
        ptr::copy(from, to, count * stride);
        Buffer::mark(dst, at, at + count, INIT);
        if take {
            Buffer::mark(src, 0, count, TAKE);
        }
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(6)]
fn transfer_moves_only_initialized_cells() {
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [u8; 4],
        bitmap: u8,
    }
    let values: [u8; 4] = kani::any();
    let count: u8 = kani::any();
    let at: u8 = kani::any();
    let take: bool = kani::any();
    kani::assume(count <= 4 && at <= 4 - count);
    let initial = ((1u16 << count) - 1) as u8;
    let mut src = Fixture {
        header: Buffer {
            capacity: 4,
            stride: 1,
            bytes: size_of::<Fixture>(),
            occupied: u32::from(count),
            prefix: u32::from(count),
            kind: 1,
        },
        payload: values,
        bitmap: initial,
    };
    let mut dst = Fixture {
        header: Buffer {
            capacity: 4,
            stride: 1,
            bytes: size_of::<Fixture>(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        },
        payload: [0; 4],
        bitmap: 0,
    };
    unsafe {
        transfer_buffers(
            &raw mut src.header,
            &raw mut dst.header,
            at as usize,
            count as usize,
            1,
            take,
        )
    };
    for i in 0..4 {
        let expected = if i >= at as usize && i < (at + count) as usize {
            values[i - at as usize]
        } else {
            0
        };
        assert_eq!(dst.payload[i], expected);
    }
    assert_eq!(src.payload, values);
    assert_eq!(src.bitmap, if take { 0 } else { initial });
    assert_eq!(src.header.occupied, if take { 0 } else { u32::from(count) });
    assert_eq!(dst.bitmap, initial << at);
    assert_eq!(dst.header.occupied, u32::from(count));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_fill(handle: u64, kind: u64, count: usize, element: *const u8) {
    let buffer = typed(handle, kind);
    unsafe { fill_buffer(buffer, count, element) }
}

// The element may refer to the destination allocation. `copy` permits
// overlapping valid ranges, avoiding undefined behavior at the ABI boundary.
unsafe fn fill_buffer(buffer: *mut Buffer, count: usize, element: *const u8) {
    let stride = unsafe { (*buffer).stride };
    unsafe {
        let base = Buffer::range(buffer, 0, count, INIT);
        witchy_fill_array(base, count, stride, element);
        Buffer::mark(buffer, 0, count, INIT);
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
    use std::alloc::{Layout, alloc_zeroed, dealloc};
    let layout = Layout::from_size_align(size_of::<Buffer>() + 5, align_of::<Buffer>()).unwrap();
    unsafe {
        let allocation = alloc_zeroed(layout);
        assert!(!allocation.is_null());
        let buffer = allocation.cast::<Buffer>();
        buffer.write(Buffer {
            capacity: 4,
            stride: 1,
            bytes: layout.size(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        });
        let payload = Buffer::payload(buffer);
        ptr::copy_nonoverlapping([8, 9, 3, 4].as_ptr(), payload, 4);
        fill_buffer(buffer, 4, payload.add(2));
        assert_eq!(slice::from_raw_parts(payload, 4), &[3; 4]);
        assert_eq!(*payload.add(4), 0b1111);
        dealloc(allocation, layout);
    }
}

#[cfg(kani)]
#[kani::proof]
// The zero-fill scan can visit all 16 scratch bytes.
#[kani::unwind(17)]
fn filling_with_an_alias_stays_in_payload() {
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [u8; 8],
        bitmap: u8,
    }
    let payload: [u8; 8] = kani::any();
    let count: u8 = kani::any();
    let source: u8 = kani::any();
    kani::assume(count <= 8 && source < 8);
    let mut fixture = Fixture {
        header: Buffer {
            capacity: 8,
            stride: 1,
            bytes: size_of::<Fixture>(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        },
        payload,
        bitmap: 0,
    };
    let element = unsafe { fixture.payload.as_ptr().add(source as usize) };
    unsafe { fill_buffer(&raw mut fixture.header, count as usize, element) };
    for i in 0..8 {
        assert_eq!(
            fixture.payload[i],
            if i < count as usize {
                payload[source as usize]
            } else {
                payload[i]
            }
        );
    }
    assert_eq!(fixture.bitmap, ((1u16 << count) - 1) as u8);
    assert_eq!(fixture.header.occupied, u32::from(count));
    assert_eq!(fixture.header.prefix, u32::from(count));
}

#[cfg(kani)]
#[kani::proof]
// The zero-fill scan can visit all 16 scratch bytes.
#[kani::unwind(17)]
fn filling_multibyte_cells_with_an_alias_stays_in_payload() {
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [u8; 8],
        bitmap: u8,
    }
    let payload: [u8; 8] = kani::any();
    let count: u8 = kani::any();
    let source: u8 = kani::any();
    kani::assume(count <= 4 && source < 4);
    let mut fixture = Fixture {
        header: Buffer {
            capacity: 4,
            stride: 2,
            bytes: size_of::<Fixture>(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        },
        payload,
        bitmap: 0,
    };
    let element = unsafe { fixture.payload.as_ptr().add(2 * source as usize) };
    unsafe { fill_buffer(&raw mut fixture.header, count as usize, element) };
    for i in 0..8 {
        let expected = if i < 2 * count as usize {
            payload[2 * source as usize + i % 2]
        } else {
            payload[i]
        };
        assert_eq!(fixture.payload[i], expected);
    }
    assert_eq!(fixture.bitmap, ((1u16 << count) - 1) as u8);
    assert_eq!(fixture.header.occupied, u32::from(count));
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(17)]
fn word_initialization_round_trips_little_endian_bytes() {
    let word: u64 = kani::any();
    let original: [u8; 8] = kani::any();
    let count: u8 = kani::any();
    let at: u8 = kani::any();
    kani::assume(count <= 8 && at <= 8 - count);
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [u8; 8],
        bitmap: u8,
    }
    let mut fixture = Fixture {
        header: Buffer {
            capacity: 8,
            stride: 1,
            bytes: size_of::<Fixture>(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        },
        payload: original,
        bitmap: 0,
    };
    // SAFETY: the harness exclusively owns the table, and the fixture outlives the handle.
    let handle = unsafe {
        (&mut *(&raw mut HEAP)).slots.insert(ptr::NonNull::from(&mut fixture.header)).unwrap()
    };
    witchy_init_word(handle, 1, at as usize, count as usize, word);
    let read = witchy_read_word(handle, 1, at as usize, count as usize);
    let mask = ((1u128 << (u32::from(count) * 8)) - 1) as u64;
    assert_eq!(read, word & mask);
    let word_bytes = word.to_le_bytes();
    for index in 0..original.len() {
        let expected = if (usize::from(at)..usize::from(at + count)).contains(&index) {
            word_bytes[index - usize::from(at)]
        } else {
            original[index]
        };
        assert_eq!(fixture.payload[index], expected);
    }
    assert_eq!(fixture.bitmap, (((1u16 << count) - 1) << at) as u8);
    assert_eq!(fixture.header.occupied, u32::from(count));
    unsafe { (&mut *(&raw mut HEAP)).slots.remove(handle) }.unwrap();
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
            Buffer::range(buffer, from, count, READ),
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
        let bytes = Buffer::range(buffer, from, count, INIT);
        ptr::copy_nonoverlapping(word.to_le_bytes().as_ptr(), bytes, count);
        Buffer::mark(buffer, from, from + count, INIT);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_init_slice(
    token: u64, kind: u64, at: usize, source: *const u8, count: usize,
) {
    let buffer = typed(token, kind);
    unsafe {
        let target = Buffer::range(buffer, at, count, INIT);
        if count != 0 {
            // The compiler supplies a live shared slice with this element layout.
            ptr::copy(source, target, count * (*buffer).stride);
        }
        Buffer::mark(buffer, at, at + count, INIT);
    }
}

#[cfg(all(test, miri))]
#[test]
fn slice_initialization_uses_allocation_provenance() {
    use std::alloc::{Layout, alloc_zeroed, dealloc};

    let layout = Layout::from_size_align(size_of::<Buffer>() + 9, align_of::<Buffer>()).unwrap();
    unsafe {
        let allocation = alloc_zeroed(layout);
        let buffer = ptr::NonNull::new(allocation.cast::<Buffer>()).unwrap();
        buffer.as_ptr().write(Buffer {
            capacity: 4,
            stride: 2,
            bytes: layout.size(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        });
        let handle = (&mut *(&raw mut HEAP)).slots.insert(buffer).unwrap();
        let payload = Buffer::payload(buffer.as_ptr());
        let original = [1, 2, 3, 4, 5, 6, 7, 8];
        ptr::copy_nonoverlapping(original.as_ptr(), payload, original.len());

        witchy_init_slice(handle, 1, 4, ptr::null(), 0);
        assert_eq!(slice::from_raw_parts(payload, 8), &original);
        assert_eq!(*payload.add(8), 0);

        witchy_init_slice(handle, 1, 1, payload, 3);
        assert_eq!(slice::from_raw_parts(payload, 8), &[1, 2, 1, 2, 3, 4, 5, 6]);
        assert_eq!(*payload.add(8), 0b1110);

        assert_eq!((&mut *(&raw mut HEAP)).slots.remove(handle), Some(buffer));
        dealloc(allocation, layout);
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(17)]
fn slice_initialization_copies_overlapping_elements_and_marks_range() {
    #[repr(C)]
    struct Fixture {
        header: Buffer,
        payload: [[u8; 2]; 4],
        bitmap: u8,
    }
    let original: [[u8; 2]; 4] = kani::any();
    let count: u8 = kani::any();
    let at: u8 = kani::any();
    let from: u8 = kani::any();
    kani::assume(count <= 4 && at <= 4 - count && from <= 4 - count);
    let mut fixture = Fixture {
        header: Buffer {
            capacity: 4,
            stride: 2,
            bytes: size_of::<Fixture>(),
            occupied: 0,
            prefix: 0,
            kind: 1,
        },
        payload: original,
        bitmap: 0,
    };
    let buffer = &raw mut fixture.header;
    let handle = unsafe {
        (&mut *(&raw mut HEAP)).slots.insert(ptr::NonNull::new(buffer).unwrap()).unwrap()
    };
    // The source uses the fixture's allocation provenance. For an empty range
    // there is no source allocation to read.
    let source = if count == 0 {
        ptr::null()
    } else {
        unsafe { Buffer::payload(buffer).add(usize::from(from) * 2) }
    };
    unsafe { witchy_init_slice(handle, 1, usize::from(at), source, usize::from(count)) };
    for index in 0..4 {
        let expected = if at <= index && index < at + count {
            original[usize::from(from + (index - at))]
        } else {
            original[usize::from(index)]
        };
        assert_eq!(fixture.payload[usize::from(index)], expected);
    }
    assert_eq!(fixture.bitmap, (((1u16 << count) - 1) << at) as u8);
    assert_eq!(fixture.header.occupied, u32::from(count));
    unsafe { (&mut *(&raw mut HEAP)).slots.remove(handle) }.unwrap();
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
extern "C" fn witchy_buffer_pointer(handle: u64, kind: u64) -> *mut u8 {
    // Merely forming a pointer to the start of a buffer also works for an empty allocation.
    unsafe { Buffer::payload(typed(handle, kind)) }
}

#[cfg(kani)]
#[kani::proof]
fn scalar_cells_end_before_occupancy_bitmap() {
    let shift: u8 = kani::any();
    kani::assume(shift <= 3);
    let stride = 1u64 << shift;
    let count: u32 = kani::any();
    let index: u32 = kani::any();
    kani::assume(index < count);
    let index = u64::from(index);
    let header = size_of::<Buffer>() as u64;
    if let Some(layout) = heap_layout::layout(stride, u64::from(count), header) {
        let start = header + index * stride;
        assert!(start > 2);
        assert!(start + stride <= layout.total - layout.bitmap);
    }
}
