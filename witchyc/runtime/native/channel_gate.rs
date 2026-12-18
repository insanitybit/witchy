//! Native thread channels. Only the private library can operate on a
//! gate. Each operation holds one end alive, even while moving a value
//! outside the gate. Pollers have only a number and read the atomic epoch.
use super::super::super::heap::{witchy_allocate_bytes, witchy_release_bytes};
use super::channel_epoch::{COUNT, Epoch};
use super::channel_slots::{Action, Slots};
use super::*;
use core::sync::atomic::AtomicU64;

const CREATE: u64 = 0;
const IDLE: u64 = 6;

struct Channel {
    slots: Slots,
    cells: *mut MaybeUninit<u64>,
    bytes: usize,
}

impl Channel {
    fn new(grant: u64, capacity: usize) -> Option<Self> {
        let bytes = capacity.checked_mul(2 * size_of::<u64>())?;
        if bytes == 0 || bytes > isize::MAX as usize {
            return None;
        }
        let cells =
            witchy_allocate_bytes(grant, bytes, align_of::<u64>()).cast::<MaybeUninit<u64>>();
        if cells.is_null() {
            return None;
        }
        Some(Self {
            slots: Slots::new(),
            cells,
            bytes,
        })
    }

    fn act(&mut self, op: u64, arg: u64) -> Action {
        // SAFETY: the gate protects a single live allocation of exactly
        // this size. No slice or reference to its cells leaves act().
        let cells =
            unsafe { core::slice::from_raw_parts_mut(self.cells, self.bytes / size_of::<u64>()) };
        unsafe { self.slots.act(cells, op, arg) }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        // SAFETY: creation failed or the final owner has retired the
        // drained gate. All typed slots have been returned to the guest.
        unsafe { witchy_release_bytes(self.cells.cast(), self.bytes) };
    }
}

struct Gate {
    lock: Lock,
    epoch: Epoch,
    channel: UnsafeCell<MaybeUninit<Channel>>,
}

// SAFETY: the sole caller has exclusive access until the first thread
// launch. From then on, every operation on a live channel takes its lock.
// Creation and retirement hold the registry mutex with no other live end.
unsafe impl Sync for Gate {}

static GATES: [Gate; COUNT] = [const {
    Gate {
        lock: Lock(UnsafeCell::new(Opaque([0; 8]))),
        epoch: Epoch {
            value: AtomicU64::new(0),
            armed: AtomicBool::new(false),
        },
        channel: UnsafeCell::new(MaybeUninit::uninit()),
    }
}; COUNT];

fn new_gate(grant: u64, capacity: usize) -> u64 {
    if !ensure_registry() {
        return 0;
    }
    let Some(channel) = Channel::new(grant, capacity) else {
        return 0;
    };
    let mut guard = Guard::acquire();
    let cursor = &mut guard.registry().next_gate;
    for _ in 0..COUNT {
        let index = *cursor;
        *cursor = (index + 1) % COUNT;
        let gate = &GATES[index];
        if !gate.epoch.vacant() {
            continue;
        }
        if unsafe { pthread_mutex_init(gate.lock.0.get().cast(), ptr::null()) } != 0 {
            return 0;
        }
        // SAFETY: no end exists until the initial epoch is published.
        unsafe { (*gate.channel.get()).write(channel) };
        gate.epoch.open(index);
        return index as u64 + 1;
    }
    0
}

pub(super) fn changed(epoch: u64) -> bool {
    let index = (epoch / 2) as usize % COUNT;
    GATES[index].epoch.changed(epoch)
}

fn retire(gate: &Gate) {
    let mut guard = Guard::acquire();
    gate.epoch.retire();
    // SAFETY: only the last end can request retirement. Other operations
    // have already unlocked and no other end can begin an operation.
    let channel = unsafe { (*gate.channel.get()).assume_init_read() };
    if unsafe { pthread_mutex_destroy(gate.lock.0.get().cast()) } != 0 {
        trap()
    }
    notify(&mut guard);
    drop(guard);
    drop(channel);
}

// Slot ownership and the epoch change in one critical section. No
// allocation, guest callback, typed move or notification occurs there.
#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_channel_gate(id: u64, op: u64, arg: u64) -> u64 {
    if op == CREATE {
        return new_gate(id, arg as usize);
    }
    if op == IDLE {
        // Here id is an untrusted poll token, not a gate handle.
        if !is_event(id) || is_ticket(id) || !READY.load(Ordering::Acquire) {
            return 0;
        }
        let mut guard = Guard::acquire();
        return u64::from(alone(guard.registry(), false) && !changed(id));
    }
    let gate = GATES
        .get(id.wrapping_sub(1) as usize)
        .unwrap_or_else(|| trap());
    // A first launch can only happen between calls. It publishes all
    // existing channels, including the mutex initialized at creation.
    let shared = super::super::threaded();
    if shared && unsafe { pthread_mutex_lock(gate.lock.0.get().cast()) } != 0 {
        trap()
    }
    // SAFETY: this end keeps the channel live. Until the first launch
    // there is only one caller and no pause here. Afterwards the mutex
    // excludes concurrent access to the slot metadata.
    let action = unsafe { (*gate.channel.get()).assume_init_mut().act(op, arg) };
    let (word, wake) = match action {
        Action::Return(value) => (value, false),
        Action::Wake(value) => (value, gate.epoch.publish()),
        // An exhausted epoch yields a retry rather than a reused token.
        Action::Watch => (
            gate.epoch
                .arm()
                .map_or((1 << 59) | 1, |epoch| (epoch << 8) | 1),
            false,
        ),
        Action::Retire => (0, false),
    };
    if shared && unsafe { pthread_mutex_unlock(gate.lock.0.get().cast()) } != 0 {
        trap()
    }
    // A local scheduler observes the changed epoch on its next poll.
    if shared && wake {
        notify(&mut Guard::acquire());
    }
    if matches!(action, Action::Retire) {
        retire(gate);
    }
    word
}
