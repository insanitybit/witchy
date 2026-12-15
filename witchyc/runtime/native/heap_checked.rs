//! Shadow state for independently checking compiler-proved array operations.
//! Payloads use the same layout as ordinary allocations. The checker stores
//! live allocations by address and represents initialized cells as ranges.

use super::{INIT, READ, TAKE, allocate_bytes, free, malloc, realloc, trap, witchy_release_bytes};
use core::{mem::size_of, ptr, slice};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Span {
    start: usize,
    end: usize,
}

/// Sorted, disjoint, nonadjacent half-open runs. Vectors and most other
/// allocations only need the inline run, including when it grows one cell at a time.
struct Initialized {
    inline: Span,
    runs: *mut Span,
    len: usize,
    limit: usize,
}

impl Initialized {
    const fn new() -> Self {
        Self {
            inline: Span { start: 0, end: 0 },
            runs: ptr::null_mut(),
            len: 0,
            limit: 1,
        }
    }

    fn spans(&self) -> &[Span] {
        if self.runs.is_null() {
            &slice::from_ref(&self.inline)[..self.len]
        } else {
            unsafe { slice::from_raw_parts(self.runs, self.len) }
        }
    }

    fn data(&mut self) -> *mut Span {
        if self.runs.is_null() {
            &mut self.inline
        } else {
            self.runs
        }
    }

    fn insert(&mut self, at: usize, span: Span) {
        if self.len == self.limit {
            let limit = self.limit.checked_mul(2).unwrap_or_else(|| trap());
            let bytes = limit
                .checked_mul(size_of::<Span>())
                .unwrap_or_else(|| trap());
            let runs = unsafe { realloc(self.runs.cast(), bytes) }.cast::<Span>();
            if runs.is_null() {
                trap();
            }
            if self.runs.is_null() {
                unsafe {
                    runs.write(self.inline);
                }
            }
            self.runs = runs;
            self.limit = limit;
        }
        unsafe {
            let entry = self.data().add(at);
            ptr::copy(entry, entry.add(1), self.len - at);
            entry.write(span);
        }
        self.len += 1;
    }

    fn remove(&mut self, at: usize) {
        self.len -= 1;
        unsafe {
            let cell = self.data().add(at);
            ptr::copy(cell.add(1), cell, self.len - at);
        }
    }

    fn update(&mut self, start: usize, end: usize, mode: u8) -> bool {
        if mode > READ || start > end {
            return false;
        }
        if start == end {
            return true;
        }
        let spans = self.spans();
        let at = spans.partition_point(|span| span.end <= start);
        let next = spans.get(at).copied();
        if mode == INIT {
            if next.is_some_and(|span| span.start < end) {
                return false;
            }
            let previous = at.checked_sub(1).map(|index| spans[index]);
            let left = previous.filter(|span| span.end == start);
            let right = next.filter(|span| span.start == end);
            match (left, right) {
                (Some(left), Some(right)) => {
                    unsafe {
                        self.data().add(at - 1).write(Span {
                            start: left.start,
                            end: right.end,
                        });
                    }
                    self.remove(at);
                }
                (Some(_), None) => unsafe {
                    (*self.data().add(at - 1)).end = end;
                },
                (None, Some(_)) => unsafe {
                    (*self.data().add(at)).start = start;
                },
                (None, None) => self.insert(at, Span { start, end }),
            }
            return true;
        }
        let Some(span) = next.filter(|span| span.start <= start && end <= span.end) else {
            return false;
        };
        if mode == TAKE {
            match (span.start == start, end == span.end) {
                (true, true) => self.remove(at),
                (true, false) => unsafe {
                    (*self.data().add(at)).start = end;
                },
                (false, true) => unsafe {
                    (*self.data().add(at)).end = start;
                },
                (false, false) => {
                    unsafe {
                        (*self.data().add(at)).end = start;
                    }
                    self.insert(
                        at + 1,
                        Span {
                            start: end,
                            end: span.end,
                        },
                    );
                }
            }
        }
        true
    }
}

impl Drop for Initialized {
    fn drop(&mut self) {
        if !self.runs.is_null() {
            unsafe {
                free(self.runs.cast());
            }
        }
    }
}

struct Allocation {
    data: *mut u8,
    count: usize,
    stride: usize,
    charged: usize,
    init: Initialized,
    next: *mut Allocation,
}

impl Allocation {
    fn is_empty(&self) -> bool {
        self.init.len == 0
    }

    fn range(&mut self, index: usize, count: usize, mode: u8) -> Option<*mut u8> {
        let end = index.checked_add(count)?;
        if end > self.count || !self.init.update(index, end, mode) {
            return None;
        }
        Some(unsafe { self.data.add(index * self.stride) })
    }
}

// The runtime lock serializes checked allocate, access and release. Checked builds
// record each live payload in one bucket, independent of its placement.
const BUCKETS: usize = 1024;
static mut LIVE: [*mut Allocation; BUCKETS] = [ptr::null_mut(); BUCKETS];

fn link(data: *mut u8) -> *mut *mut Allocation {
    let block = data.addr() >> 4;
    let bucket = (block ^ (block >> 10)) & (BUCKETS - 1);
    unsafe {
        let mut link = (&raw mut LIVE).cast::<*mut Allocation>().add(bucket);
        while !(*link).is_null() && (**link).data != data {
            link = &raw mut (**link).next;
        }
        link
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn witchy_checked_allocate_array(
    grant: u64,
    count: usize,
    stride: usize,
    align: usize,
) -> *mut u8 {
    if count == 0 {
        return allocate_bytes(grant, 0, align);
    }
    // A nonempty zero-sized array needs an address unique among live checked
    // arrays so that its shadow state can still distinguish individual elements.
    let charged = count.saturating_mul(stride).max(1);
    let data = allocate_bytes(grant, charged, align);
    if data.is_null() {
        return data;
    }
    unsafe {
        let allocation = malloc(size_of::<Allocation>()).cast::<Allocation>();
        if allocation.is_null() {
            witchy_release_bytes(data, charged);
            return ptr::null_mut();
        }
        let link = link(data);
        allocation.write(Allocation {
            data,
            count,
            stride,
            charged,
            init: Initialized::new(),
            next: *link,
        });
        *link = allocation;
    }
    data
}

/// Independently check the incoming extent and prefix even when the request
/// will fail. Keep the table lock across the complete transfer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn witchy_checked_grow_array(
    grant: u64, data: *mut u8, capacity: usize, length: usize, requested: usize,
    stride: usize, align: usize,
) -> *mut u8 {
    if length > capacity || requested <= capacity {
        trap();
    }
    if capacity == 0 {
        if data.addr() != align { trap(); }
    } else {
        let old = unsafe { &*lookup(data) };
        let prefix = Span { start: 0, end: length };
        let expected = if length == 0 { &[][..] } else { slice::from_ref(&prefix) };
        if old.count != capacity || old.stride != stride || old.init.spans() != expected {
            trap();
        }
    }
    let fresh = witchy_checked_allocate_array(grant, requested, stride, align);
    if !fresh.is_null() {
        unsafe {
            let source = witchy_checked_array_range(data, 0, length, TAKE);
            let target = witchy_checked_array_range(fresh, 0, length, INIT);
            super::witchy_copy_slice(target, source, length * stride);
            witchy_checked_release_array(data, capacity, stride);
        }
    }
    fresh
}

fn lookup(data: *mut u8) -> *mut Allocation {
    unsafe {
        let allocation = *link(data);
        if allocation.is_null() {
            trap();
        }
        allocation
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn witchy_checked_array_range(
    data: *mut u8,
    index: usize,
    count: usize,
    mode: u8,
) -> *mut u8 {
    if data.addr() <= 8 {
        if data.is_null() || index != 0 || count != 0 || mode > READ {
            trap();
        }
        return data;
    }
    unsafe {
        (*lookup(data)).range(index, count, mode).unwrap_or_else(|| trap())
    }
}

/// Cells reached through a permission token (docs/pointer-memory.md, "Permission tokens"): the
/// code has the first cell's address, not its allocation's base, so the live arrays are searched
/// for the one holding it. Checked builds only; `mode` is as for `witchy_checked_array_range`.
/// No cells is no access.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn witchy_checked_cell(cell: *mut u8, count: usize, mode: u8) -> *mut u8 {
    if count == 0 {
        return cell;
    }
    unsafe {
        for bucket in 0..BUCKETS {
            let mut allocation = *(&raw mut LIVE).cast::<*mut Allocation>().add(bucket);
            while let Some(value) = allocation.as_mut() {
                let offset = cell.addr().wrapping_sub(value.data.addr());
                if cell.addr() >= value.data.addr() && value.stride != 0 && offset % value.stride == 0 && offset / value.stride < value.count {
                    return value.range(offset / value.stride, count, mode).unwrap_or_else(|| trap());
                }
                allocation = value.next;
            }
        }
        trap()
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn witchy_checked_release_array(data: *mut u8, count: usize, stride: usize) {
    if data.addr() <= 8 {
        if data.is_null() || count != 0 {
            trap();
        }
        return;
    }
    unsafe {
        let link = link(data);
        let allocation = *link;
        let Some(value) = allocation.as_ref() else {
            trap()
        };
        if value.count != count || value.stride != stride || !value.is_empty() {
            trap();
        }
        *link = value.next;
        witchy_release_bytes(value.data, value.charged);
        ptr::drop_in_place(allocation);
        free(allocation.cast());
    }
}

#[cfg(test)]
#[test]
fn checked_ranges_match_element_state() {
    // All possible occupied states in eight cells, and every single update.
    // This covers merges, splits, edges, rejected updates, and empty ranges.
    for occupied in 0u8..=255 {
        for from in 0..=8 {
            for to in from..=8 {
                for mode in [INIT, TAKE, READ] {
                    let mut initialized = Initialized::new();
                    let mut cells = [false; 8];
                    for (i, cell) in cells.iter_mut().enumerate() {
                        if occupied & (1 << i) != 0 {
                            *cell = true;
                            assert!(initialized.update(i, i + 1, INIT));
                        }
                    }
                    let expected = cells[from..to].iter().all(|cell| *cell == (mode != INIT));
                    assert_eq!(initialized.update(from, to, mode), expected);
                    if expected && mode != READ {
                        cells[from..to].fill(mode == INIT);
                    }
                    for (i, full) in cells.into_iter().enumerate() {
                        assert_eq!(initialized.update(i, i + 1, READ), full);
                    }
                    assert!(
                        initialized
                            .spans()
                            .windows(2)
                            .all(|pair| pair[0].end < pair[1].start)
                    );
                }
            }
        }
    }
}
