//! Coalesce small writes from a single producer. Only the launching
//! thread appends. A worker can still call exit and flush stdio, so
//! publish complete prefixes and serialize drains against process exit.
use super::window::{CAPACITY, Window};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[unsafe(export_name = "witchy_output_window")]
static mut WINDOW: Window = Window {
    length: AtomicUsize::new(0),
    limit: 0,
    data: [0; CAPACITY],
};
static CLOSED: AtomicBool = AtomicBool::new(false);

/// SAFETY: only during launch, before guest entry or worker creation.
pub(super) unsafe fn enable() {
    unsafe { WINDOW.limit = CAPACITY };
}

fn length() -> &'static AtomicUsize {
    // SAFETY: the field has static storage. All accesses in a program
    // with workers or foreign code are atomic. The other fields are
    // accessed separately via raw pointers.
    unsafe { &*(&raw const WINDOW.length) }
}

/// SAFETY: the launcher has installed stdout and the caller is its sole
/// producer. The source is a live guest loan or a private formatting buffer.
#[inline]
pub(super) unsafe fn append(bytes: &[u8]) -> bool {
    let start = length().load(Ordering::Relaxed);
    if bytes.len() <= CAPACITY - start {
        // SAFETY: the length can only change on this thread.
        unsafe { stage(start, bytes) };
        return true;
    }
    drain(false, bytes)
}

/// SAFETY: only the producer may write the unpublished suffix. `start`
/// must be the current length and the suffix must have room for `bytes`.
#[inline]
unsafe fn stage(start: usize, bytes: &[u8]) {
    unsafe {
        let dst = (&raw mut WINDOW.data).cast::<u8>().add(start);
        if bytes.len() == 1 {
            dst.write(bytes[0]);
        } else {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
    }
    length().store(start + bytes.len(), Ordering::Release);
}

pub(in super::super) fn finish() -> bool {
    length().load(Ordering::Acquire) == 0 || drain(true, &[])
}

pub(in super::super) fn flush() -> bool {
    length().load(Ordering::Acquire) == 0 || drain(false, &[])
}

pub(super) extern "C" fn on_exit() {
    finish();
}

fn drain(closing: bool, extra: &[u8]) -> bool {
    let mut ok = true;
    super::super::threads::output(false, || {
        if CLOSED.load(Ordering::Relaxed) {
            return;
        }
        let n = length().load(Ordering::Acquire);
        // SAFETY: launch set the stream before entry. Publishing a length
        // happens after initialization of that prefix. Only the writer
        // may reset the length, under this same lock. A final drain leaves
        // the prefix occupied so the writer cannot overwrite it.
        let write = |ptr: *const u8, len| {
            len == 0 || unsafe { super::fwrite(ptr, 1, len, super::STREAM) } == len
        };
        ok = write(unsafe { (&raw const WINDOW.data).cast::<u8>() }, n);
        if closing || !ok {
            CLOSED.store(true, Ordering::Relaxed);
            return;
        }
        if extra.len() >= CAPACITY {
            length().store(0, Ordering::Relaxed);
            ok = write(extra.as_ptr(), extra.len());
        } else {
            // SAFETY: only the producer can perform a non-final drain.
            // The old prefix is fully consumed under the output lock.
            unsafe { stage(0, extra) };
        }
    });
    ok
}

/// SAFETY: the same single producer and live loan as append(). Return
/// false without writing anything if the calls require separate drains.
#[inline]
pub(super) unsafe fn try_pair(bytes: &[u8], byte: u8) -> bool {
    let start = length().load(Ordering::Relaxed);
    if bytes.len() >= CAPACITY - start {
        return false;
    }
    // Keep the two release stores. An exit drain can still see the
    // complete slice before the byte. Only this thread changes length.
    unsafe {
        stage(start, bytes);
        stage(start + bytes.len(), &[byte]);
    }
    true
}
