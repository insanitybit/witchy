//! Fallible storage for native network bookkeeping. The runtime is freestanding.
//! Only the initialized prefix is ever exposed, including after a failed grow.
use core::{
    ffi::c_void,
    ops::{Deref, DerefMut},
    ptr::{self, NonNull},
};

unsafe extern "C" {
    fn realloc(block: *mut c_void, bytes: usize) -> *mut c_void;
    fn free(block: *mut c_void);
}

pub(super) struct List<T> {
    data: NonNull<T>,
    len: usize,
    capacity: usize,
}

impl<T> List<T> {
    pub(super) const fn new() -> Self {
        const { assert!(size_of::<T>() > 0 && align_of::<T>() <= 16) };
        Self {
            data: NonNull::dangling(),
            len: 0,
            capacity: 0,
        }
    }

    pub(super) fn reserve(&mut self, len: usize) -> bool {
        if len <= self.capacity {
            return true;
        }
        let capacity = len.max(self.capacity.saturating_mul(2)).max(8);
        let Ok(layout) = core::alloc::Layout::array::<T>(capacity) else {
            return false;
        };
        let old = if self.capacity == 0 {
            ptr::null_mut()
        } else {
            self.data.as_ptr().cast()
        };
        // SAFETY: old is null or our unique libc allocation, with no outstanding
        // loans. Both supported ABIs align malloc storage to at least 16 bytes.
        let Some(data) = NonNull::new(unsafe { realloc(old, layout.size()) }.cast()) else {
            return false;
        };
        self.data = data;
        self.capacity = capacity;
        true
    }

    pub(super) fn push(&mut self, value: T) -> bool {
        if !self.reserve(self.len + 1) {
            return false;
        }
        // SAFETY: this slot is allocated and lies outside the live prefix.
        unsafe { self.data.as_ptr().add(self.len).write(value) };
        self.len += 1;
        true
    }

    pub(super) fn grow(&mut self, len: usize, value: T) -> bool
    where
        T: Copy,
    {
        if !self.reserve(len) {
            return false;
        }
        while self.len < len {
            // SAFETY: as in push. Reserve above covers the whole range.
            unsafe { self.data.as_ptr().add(self.len).write(value) };
            self.len += 1;
        }
        true
    }

    pub(super) fn truncate(&mut self, len: usize)
    where
        T: Copy,
    {
        self.len = self.len.min(len);
    }
}

impl<T> Deref for List<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: data is aligned even when empty. The first len places
        // contain live T values, and their layout fits isize.
        unsafe { core::slice::from_raw_parts(self.data.as_ptr(), self.len) }
    }
}

impl<T> DerefMut for List<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: as above, with exclusive access to the allocation.
        unsafe { core::slice::from_raw_parts_mut(self.data.as_ptr(), self.len) }
    }
}

impl<T> Drop for List<T> {
    fn drop(&mut self) {
        if self.capacity != 0 {
            // SAFETY: drop the initialized prefix exactly once before
            // returning the unique backing allocation to libc.
            unsafe {
                ptr::drop_in_place(&mut **self);
                free(self.data.as_ptr().cast());
            }
        }
    }
}

struct Slot<T> {
    value: Option<T>,
    next: usize,
    generation: u64,
}

/// A free list keeps accept and group take/add constant time. Socket
/// generations belong to a slot and survive every removal.
pub(super) struct Slab<T> {
    slots: List<Slot<T>>,
    free: usize,
}

impl<T> Slab<T> {
    pub(super) const fn new() -> Self {
        Self {
            slots: List::new(),
            free: usize::MAX,
        }
    }

    pub(super) fn get(&self, index: usize) -> Option<&T> {
        self.slots.get(index)?.value.as_ref()
    }

    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.slots.get_mut(index)?.value.as_mut()
    }

    pub(super) fn insert(
        &mut self,
        limit: usize,
        generations: u64,
        make: impl FnOnce(usize, u64) -> T,
    ) -> Option<usize> {
        let mut index = self.free;
        if index == usize::MAX {
            index = self.slots.len();
            if index >= limit
                || !self.slots.push(Slot {
                    value: None,
                    next: usize::MAX,
                    generation: 0,
                })
            {
                return None;
            }
        }
        let slot = &mut self.slots[index];
        self.free = slot.next;
        slot.value = Some(make(index, slot.generation));
        slot.generation += 1;
        // Permanently retire the slot on removal rather than wrap a token.
        if slot.generation == generations {
            slot.next = index;
        }
        Some(index)
    }

    pub(super) fn remove(&mut self, index: usize) -> Option<T> {
        let slot = self.slots.get_mut(index)?;
        let value = slot.value.take()?;
        if slot.next != index {
            slot.next = self.free;
            self.free = index;
        }
        Some(value)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &T> {
        self.slots.iter().filter_map(|slot| slot.value.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grow_reuse_and_retire() {
        let mut table = Slab::new();
        for index in 0..4096 {
            assert_eq!(table.insert(4096, 2, |i, n| (i, n)), Some(index));
        }
        assert_eq!(table.remove(5), Some((5, 0)));
        assert_eq!(table.remove(5), None);
        assert_eq!(table.insert(4096, 2, |i, n| (i, n)), Some(5));
        assert_eq!(table.remove(5), Some((5, 1)));
        assert_eq!(table.insert(4096, 2, |i, n| (i, n)), None);
        assert_eq!(table.values().count(), 4095);
        assert_eq!(table.get(2048), Some(&(2048, 0)));
        assert!(!table.slots.reserve(usize::MAX));
        assert_eq!(table.get(4095), Some(&(4095, 0)));
    }
}
