//! Atomic ownership of a stack-table slot. Only the scheduler retains a
//! handle. Workers receive the task address under the job publication
//! lock, and return all access before the scheduler can retire a slot.
use super::atomic::{AtomicPtr, AtomicU64, Ordering};
use core::ptr;

pub(super) struct Slot<T> {
    pub(super) pointer: AtomicPtr<T>,
    pub(super) generation: AtomicU64,
}

pub(super) struct Claim<'a, T> {
    pub(super) handle: u64,
    slot: &'a Slot<T>,
}

impl<T> Slot<T> {
    // The sentinel is never dereferenced. The other representation of
    // an occupied slot is a live, aligned allocation for a complete T.
    const RESERVED: *mut T = ptr::dangling_mut();

    pub(super) fn claim(&self, index: usize, count: usize) -> Option<Claim<'_, T>> {
        if !self.pointer.load(Ordering::Relaxed).is_null()
            || self
                .pointer
                .compare_exchange(
                    ptr::null_mut(),
                    Self::RESERVED,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                )
                .is_err()
        {
            return None;
        }
        // Only the successful claimant advances this slot's incarnation.
        // Leave an exhausted slot reserved permanently. No generation
        // can be mistaken for an old one, including after a failed mmap.
        let generation = self.generation.load(Ordering::Relaxed).checked_add(1)?;
        let handle = generation
            .checked_mul(count as u64)?
            .checked_add(index as u64)?;
        self.generation.store(generation, Ordering::Relaxed);
        Some(Claim { slot: self, handle })
    }

    pub(super) fn get(&self) -> Option<*mut T> {
        let task = self.pointer.load(Ordering::Acquire);
        (!task.is_null() && task != Self::RESERVED).then_some(task)
    }

    pub(super) fn retire(&self) {
        self.pointer.store(ptr::null_mut(), Ordering::Release);
    }
}

impl<T> Claim<'_, T> {
    pub(super) fn publish(self, task: *mut T) {
        self.slot.pointer.store(task, Ordering::Release);
        core::mem::forget(self);
    }
}

// Any allocation or guard-page failure before publication gives back
// exactly this slot, without changing the state of other stacks.
impl<T> Drop for Claim<'_, T> {
    fn drop(&mut self) {
        self.slot.retire();
    }
}

#[cfg(kani)]
#[kani::proof]
fn a_task_handle_cannot_wrap_or_name_another_slot() {
    use super::SLOTS;
    let index: usize = kani::any_where(|i| *i < SLOTS);
    let previous: u64 = kani::any();
    let slot = Slot::<u64> {
        pointer: AtomicPtr::new(ptr::null_mut()),
        generation: AtomicU64::new(previous),
    };
    if let Some(claim) = slot.claim(index, SLOTS) {
        assert_eq!(claim.handle % SLOTS as u64, index as u64);
        assert!(claim.handle / SLOTS as u64 > previous);
    } else {
        assert!(previous >= u64::MAX / SLOTS as u64);
        assert!(slot.claim(index, SLOTS).is_none());
    }
}
