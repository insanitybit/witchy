//! Process state of the runtime. The program may run several threads; the
//! shared tables are accessed under the runtime lock (threads.rs). Each
//! standard stream has a separate lock. A socket queue is reserved under
//! the runtime lock for the duration of one transfer, including its wait.

use core::cell::{Cell, UnsafeCell};

// A runtime instance has one launch configuration. Grant tests run in the
// same process, including directory checks that read the executable table.
#[cfg(test)]
pub(crate) fn test_grants() -> impl Drop {
    extern crate std;
    static GRANTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GRANTS.lock().unwrap()
}

/// A value held for the life of the process. It is copied in and out, so no
/// reference to it exists to outlive a write.
pub struct Global<T>(Cell<T>);

// SAFETY: this holds for the whole runtime, not for this type alone. Runtime
// code runs under the runtime lock once the program has a second thread
// (threads.rs), a forked child has its own copy, and no signal handler it
// installs reaches a `Global`. Launch facts (aliases, executable and secret
// identities, publication policy) are frozen before the first thread starts.
// Those values may be copied concurrently with other reads during unlocked I/O.
unsafe impl<T> Sync for Global<T> {}

impl<T: Copy> Global<T> {
    pub const fn new(value: T) -> Self {
        Self(Cell::new(value))
    }

    pub fn get(&self) -> T {
        self.0.get()
    }

    pub fn set(&self, value: T) {
        self.0.set(value)
    }
}

/// A value changed in place by one user at a time. `with` lends it to a
/// closure, and a second `with` on the same value before the first returns
/// stops the process: that is how two references to it are kept from existing.
///
/// A use must not fork, switch task or leave by a signal handler's jump: the
/// value would stay marked in use, and the next use would stop the process.
pub struct State<T> {
    value: UnsafeCell<T>,
    used: Cell<bool>,
}

// SAFETY: as for `Global`, a single lock protects all uses of each
// value after workers start. The input buffer uses the stdin lock
// unless the compiler proves it stays on the launching thread. A
// socket queue's single user sets and clears its busy flag under the
// runtime lock. No other user can enter `with` during a reservation.
unsafe impl<T> Sync for State<T> {}

impl<T> State<T> {
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
            used: Cell::new(false),
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        if self.used.replace(true) {
            panic!("process state used while already in use");
        }
        // SAFETY: `used` was clear and is now set, so no other reference made
        // here is live, and none is made until it is cleared below.
        let result = f(unsafe { &mut *self.value.get() });
        self.used.set(false);
        result
    }
}

/// A fixed number of places filled from the first, with a count of those in use.
pub struct Table<T, const N: usize> {
    items: Global<[T; N]>,
    count: Global<usize>,
}

impl<T: Copy, const N: usize> Table<T, N> {
    /// `empty` fills the places not yet in use; no reader sees it.
    pub const fn new(empty: T) -> Self {
        Self {
            items: Global::new([empty; N]),
            count: Global::new(0),
        }
    }

    fn cells(&self) -> &[Cell<T>] {
        let cells: &Cell<[T]> = &self.items.0;
        cells.as_slice_of_cells()
    }

    pub fn len(&self) -> usize {
        self.count.get()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.count.set(0)
    }

    /// False, and nothing is added, when every place is in use.
    pub fn push(&self, item: T) -> bool {
        let count = self.len();
        let Some(cell) = self.cells().get(count) else {
            return false;
        };
        cell.set(item);
        self.count.set(count + 1);
        true
    }

    #[cfg(kani)]
    pub fn get(&self, index: usize) -> Option<T> {
        self.cells()[..self.len()].get(index).map(Cell::get)
    }

    /// The items in use, each copied out as it is reached.
    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        self.cells()[..self.len()].iter().map(Cell::get)
    }

    /// The first place, for C code that takes the table with `len()`.
    pub fn as_ptr(&self) -> *const T {
        self.cells().as_ptr().cast()
    }
}
