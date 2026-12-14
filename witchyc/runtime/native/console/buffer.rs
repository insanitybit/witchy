//! Coalesce small writes from a single producer. Only the launching
//! thread appends. A worker can still call exit and flush stdio, so
//! publish complete prefixes and serialize drains against process exit.
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const CAPACITY: usize = 16 * 1024;
static mut DATA: [u8; CAPACITY] = [0; CAPACITY];
static LENGTH: AtomicUsize = AtomicUsize::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);

/// SAFETY: the launcher has installed stdout and the caller is its sole
/// producer. The source is a live guest loan or a private formatting buffer.
#[inline]
pub(super) unsafe fn append(bytes: &[u8]) -> bool {
    let start = LENGTH.load(Ordering::Relaxed);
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
        let dst = (&raw mut DATA).cast::<u8>().add(start);
        if bytes.len() == 1 {
            dst.write(bytes[0]);
        } else {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
    }
    LENGTH.store(start + bytes.len(), Ordering::Release);
}

pub(in super::super) fn finish() -> bool {
    LENGTH.load(Ordering::Acquire) == 0 || drain(true, &[])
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
        let n = LENGTH.load(Ordering::Acquire);
        // SAFETY: launch set the stream before entry. Publishing a length
        // happens after initialization of that prefix. Only the writer
        // may reset the length, under this same lock. A final drain leaves
        // the prefix occupied so the writer cannot overwrite it.
        let write = |ptr: *const u8, len| {
            len == 0 || unsafe { super::fwrite(ptr, 1, len, super::STREAM) } == len
        };
        ok = write((&raw const DATA).cast::<u8>(), n);
        if closing || !ok {
            CLOSED.store(true, Ordering::Relaxed);
            return;
        }
        if extra.len() >= CAPACITY {
            LENGTH.store(0, Ordering::Relaxed);
            ok = write(extra.as_ptr(), extra.len());
        } else {
            // SAFETY: only the producer can perform a non-final drain.
            // The old prefix is fully consumed under the output lock.
            unsafe { stage(0, extra) };
        }
    });
    ok
}
