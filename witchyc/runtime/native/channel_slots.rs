//! Channel ownership under one gate. A slot is the opaque address of
//! one preallocated guest box. Only the party holding a removed slot
//! can access its contents. The gate never looks through an address.
//!
//! Two rings in a single allocation hold the empty and published slots.
//! Between reservation and publication a writer owns its slot even if
//! the reader closes. A failed publish returns that ownership to it.
use super::trap;
use core::mem::MaybeUninit;

pub(super) const SEED: u64 = 1;
pub(super) const RESERVE: u64 = 2;
pub(super) const PUBLISH: u64 = 3;
pub(super) const RECEIVE: u64 = 4;
pub(super) const RELEASE: u64 = 5;
pub(super) const SHARE: u64 = 7;
pub(super) const DROP_WRITER: u64 = 8;
pub(super) const CLOSE: u64 = 9;
pub(super) const DRAIN: u64 = 10;
pub(super) const DROP_READER: u64 = 11;
pub(super) const LENGTH: u64 = 12;

#[derive(Default)]
struct Ring {
    head: usize,
    len: usize,
}

type Words = [MaybeUninit<u64>];

impl Ring {
    fn push(&mut self, cells: &mut Words, slot: u64) {
        if self.len == cells.len() || slot == 0 || slot & 1 != 0 {
            trap();
        }
        cells[(self.head + self.len) % cells.len()].write(slot);
        self.len += 1;
    }

    fn pop(&mut self, cells: &Words) -> Option<u64> {
        if self.len == 0 {
            return None;
        }
        // SAFETY: only push grows the initialized ring. Its two spans
        // always belong to the same gate for the lifetime of the queue.
        let slot = unsafe { cells[self.head].assume_init() };
        self.head = (self.head + 1) % cells.len();
        self.len -= 1;
        Some(slot)
    }
}

pub(super) struct Slots {
    writers: usize,
    closed: bool,
    reader: bool,
    empty: Ring,
    ready: Ring,
}

pub(super) enum Action {
    Return(u64),
    Wake(u64),
    Watch,
    Retire,
}

impl Slots {
    pub(super) fn new() -> Self {
        Self {
            writers: 1,
            closed: false,
            reader: true,
            empty: Ring::default(),
            ready: Ring::default(),
        }
    }

    /// A take yields an even slot, zero for closed, or one for unavailable.
    /// A blocking caller gets an odd epoch in place of one.
    ///
    /// # Safety
    /// Each call must use the same two rings of cells, initially vacant,
    /// with their contents preserved between calls. Only act writes them.
    pub(super) unsafe fn act(&mut self, cells: &mut Words, op: u64, arg: u64) -> Action {
        use Action::*;
        let (empty, ready) = cells.split_at_mut(cells.len() / 2);
        match op {
            SEED | RELEASE => {
                if self.closed {
                    trap()
                }
                self.empty.push(empty, arg);
                if op == RELEASE { Wake(0) } else { Return(0) }
            }
            RESERVE if self.closed => Return(0),
            RESERVE => match self.empty.pop(empty) {
                Some(slot) => Return(slot),
                None if arg == 0 => Return(1),
                None => Watch,
            },
            PUBLISH if self.closed => Return(0),
            PUBLISH => {
                self.ready.push(ready, arg);
                Wake(1)
            }
            RECEIVE => match self.ready.pop(ready) {
                Some(slot) => Return(slot),
                None if self.writers == 0 => Return(0),
                None if arg == 0 => Return(1),
                None => Watch,
            },
            SHARE => {
                self.writers = self.writers.checked_add(1).unwrap_or_else(|| trap());
                Return(0)
            }
            CLOSE => {
                self.closed = true;
                Wake(0)
            }
            DRAIN if self.closed => Return(
                self.ready
                    .pop(ready)
                    .or_else(|| self.empty.pop(empty))
                    .unwrap_or(0),
            ),
            DROP_WRITER => {
                if self.writers == 0 {
                    trap()
                }
                self.writers -= 1;
                if self.writers != 0 {
                    Return(0)
                } else if self.reader {
                    Wake(0)
                } else {
                    Retire
                }
            }
            DROP_READER if self.closed && self.empty.len == 0 && self.ready.len == 0 => {
                self.reader = false;
                if self.writers == 0 { Retire } else { Return(0) }
            }
            LENGTH => Return(self.ready.len as u64),
            _ => trap(),
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    // Every head and occupancy of a short ring, including wrap-around.
    #[kani::proof]
    #[kani::unwind(6)]
    fn a_ring_round_trip_preserves_order() {
        let mut cells = [MaybeUninit::uninit(); 4];
        let size: usize = kani::any_where(|n| *n > 0 && *n <= 4);
        let head: usize = kani::any_where(|i| *i < size);
        let count: usize = kani::any_where(|n| *n <= size);
        let mut ring = Ring { head, len: 0 };
        let cells = &mut cells[..size];
        for i in 0..count {
            ring.push(cells, 2 * (i as u64 + 1));
        }
        kani::cover!(head + count > size);
        for i in 0..count {
            assert_eq!(ring.pop(cells), Some(2 * (i as u64 + 1)));
        }
        assert_eq!(ring.pop(cells), None);
        assert!(ring.head < size && ring.len == 0);
    }

    // Both writers hold a box. The receiver can close before either
    // publication, in between, or after both. Each address has one owner.
    #[kani::proof]
    #[kani::unwind(5)]
    fn a_closing_receiver_only_drains_published_boxes() {
        use Action::*;
        let mut slots = Slots::new();
        let mut cells = [MaybeUninit::uninit(); 4];
        let mut act = |op, arg| {
            // SAFETY: only this closure uses the two rings.
            match unsafe { slots.act(&mut cells, op, arg) } {
                Return(word) | Wake(word) => word,
                Watch | Retire => unreachable!(),
            }
        };
        act(SHARE, 0);
        act(SEED, 2);
        act(SEED, 4);
        let a = act(RESERVE, 1);
        let b = act(RESERVE, 1);
        assert!(a == 2 && b == 4 && act(RESERVE, 0) == 1);
        let close: usize = kani::any_where(|n| *n <= 2);
        let order = if kani::any() { [a, b] } else { [b, a] };
        for i in 0..2 {
            if i == close {
                act(CLOSE, 0);
            }
            let accepted = act(PUBLISH, order[i]);
            assert_eq!(accepted, (i < close) as u64);
        }
        if close == 2 {
            act(CLOSE, 0);
        }
        assert_eq!(act(RESERVE, 1), 0);
        for i in 0..close {
            assert_eq!(act(DRAIN, 0), order[i]);
        }
        assert_eq!(act(DRAIN, 0), 0);
    }
}
