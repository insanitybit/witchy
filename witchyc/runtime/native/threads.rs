//! Dedicated OS threads, bounded teams and synchronization for runtime tables.
//!
//! Before the first launch the program has a single thread. Afterwards
//! the compiler brackets calls that use shared tables with
//! `witchy_runtime_enter` and `witchy_runtime_leave`. Each standard stream
//! has its own lock. Blocking stream operations run outside the table lock.
//! Allocation, slice copies, clock reads and thread joins need no table
//! lock. The worker registry synchronizes admission and publication separately.

#[path = "hardware_trap.rs"]
mod hardware_trap;

#[path = "workers.rs"]
pub(super) mod workers;

use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// A dedicated thread may own the only end able to unblock a channel.
// Joining removes one source of progress, as does an unjoined return.
static DEDICATED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" {
    fn pthread_mutex_init(mutex: *mut c_void, attributes: *const c_void) -> c_int;
    fn pthread_mutex_destroy(mutex: *mut c_void) -> c_int;
    fn pthread_mutex_lock(mutex: *mut c_void) -> c_int;
    fn pthread_mutex_unlock(mutex: *mut c_void) -> c_int;
    fn pthread_attr_init(attributes: *mut c_void) -> c_int;
    fn pthread_attr_setstacksize(attributes: *mut c_void, size: usize) -> c_int;
    fn pthread_attr_destroy(attributes: *mut c_void) -> c_int;
    fn pthread_create(
        thread: *mut usize,
        attributes: *const c_void,
        start: extern "C" fn(*mut c_void) -> *mut c_void,
        argument: *mut c_void,
    ) -> c_int;
    fn pthread_join(thread: usize, result: *mut *mut c_void) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn free(data: *mut c_void);
}

/// Room for a `pthread_mutex_t` or `pthread_attr_t` on the supported targets
/// (at most 64 bytes, 8-aligned).
#[repr(C, align(16))]
struct Opaque([u64; 8]);

struct Lock(core::cell::UnsafeCell<Opaque>);

// SAFETY: the mutex is initialized before a second thread exists and is only
// used through pthread calls, which synchronize.
unsafe impl Sync for Lock {}

static LOCK: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
static INPUT: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
static OUTPUT: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
// Only socket ownership, poll registrations and timers. No file, exec,
// stream or worker operation takes this lock while holding a table borrow.
static NETWORK: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
static PUBLICATION: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
static ERROR: Lock = Lock(core::cell::UnsafeCell::new(Opaque([0; 8])));
/// Set before the first thread starts; never cleared.
static THREADED: AtomicBool = AtomicBool::new(false);

/// A thread's stack: as large as the launching thread's usual one.
const STACK: usize = 8 << 20;

fn trap() -> ! {
    hardware_trap::trap()
}

/// Whether the program has started a thread.
pub(super) fn threaded() -> bool {
    THREADED.load(Ordering::Acquire)
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_runtime_enter() {
    if threaded() && unsafe { pthread_mutex_lock(LOCK.0.get().cast()) } != 0 {
        trap();
    }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_runtime_leave() {
    if threaded() && unsafe { pthread_mutex_unlock(LOCK.0.get().cast()) } != 0 {
        trap();
    }
}

/// The stream's lock protects the complete read or print call and its
/// buffering state. The closure never runs guest code, launches a thread,
/// or enters another runtime operation.
fn stream<R>(lock: &Lock, f: impl FnOnce() -> R) -> R {
    if !threaded() { return f(); }
    if unsafe { pthread_mutex_lock(lock.0.get().cast()) } != 0 { trap() }
    let result = f();
    if unsafe { pthread_mutex_unlock(lock.0.get().cast()) } != 0 { trap() }
    result
}

/// The socket, registration and timer tables have their own lock. No
/// guest transfer, wait, dial or accept holds it across a system call.
pub(super) fn network<R>(f: impl FnOnce() -> R) -> R {
    stream(&NETWORK, f)
}

/// Inside `network`, after ending every shared table borrow. The caller
/// owns each descriptor and buffer it uses until this function returns.
pub(super) fn outside_network<R>(f: impl FnOnce() -> R) -> R {
    if !threaded() { return f(); }
    if unsafe { pthread_mutex_unlock(NETWORK.0.get().cast()) } != 0 { trap() }
    let result = f();
    if unsafe { pthread_mutex_lock(NETWORK.0.get().cast()) } != 0 { trap() }
    result
}

/// Namespace changes and complete appends are serialized independently of guest tasks.
/// The caller has released the runtime lock and owns its paths and descriptors.
pub(super) fn publication<R>(f: impl FnOnce() -> R) -> R {
    stream(&PUBLICATION, f)
}

pub(super) fn input<R>(f: impl FnOnce() -> R) -> R {
    stream(&INPUT, f)
}

pub(super) fn output(stderr: bool, f: impl FnOnce()) {
    stream(if stderr { &ERROR } else { &OUTPUT }, f);
}

/// Run `f` holding the runtime lock, for runtime code reached by a call that
/// takes no lock of its own.
pub(super) fn locked<R>(f: impl FnOnce() -> R) -> R {
    witchy_runtime_enter();
    let result = f();
    witchy_runtime_leave();
    result
}

/// Run `f` without the runtime lock, inside a runtime call that holds it: for a wait on a
/// descriptor only the calling thread uses. `f` may read frozen launch facts and must not borrow shared mutable runtime state.
pub(super) fn unlocked<R>(f: impl FnOnce() -> R) -> R {
    witchy_runtime_leave();
    let result = f();
    witchy_runtime_enter();
    result
}

/// What the compiler emits for a thread: it reads the input lanes at `input`,
/// runs the work, and writes its result at `output`. Both name one buffer, so
/// it reads every lane before it writes.
type Entry = unsafe extern "C" fn(input: *const u64, output: *mut u8);

#[repr(C)]
struct Block {
    entry: Entry,
    thread: usize,
    /// The bytes of the result.
    result: usize,
    removed: AtomicBool,
}

fn data(block: *mut Block) -> *mut u8 {
    // SAFETY: a block is allocated with its data right after the header.
    unsafe { block.add(1).cast() }
}

extern "C" fn start(argument: *mut c_void) -> *mut c_void {
    let block = argument.cast::<Block>();
    // SAFETY: the spawning thread wrote the block and its input before
    // pthread_create, which orders those writes before this thread runs.
    unsafe { ((*block).entry)(data(block).cast(), data(block)) };
    // The joiner keeps the block live through pthread_join.
    workers::depart(unsafe { &(*block).removed });
    core::ptr::null_mut()
}

fn first_thread() -> bool {
    if threaded() {
        return true;
    }
    // SAFETY: no other thread exists yet. Publish only after every
    // mutex and the task key are usable, unwinding a partial setup.
    let locks = [&LOCK, &INPUT, &OUTPUT, &ERROR, &NETWORK, &PUBLICATION];
    let mut count = 0;
    for lock in locks {
        if unsafe { pthread_mutex_init(lock.0.get().cast(), core::ptr::null()) } != 0 { break; }
        count += 1;
    }
    if count != locks.len() || !super::tasks::before_threads() {
        for lock in locks[..count].iter().rev() {
            unsafe { pthread_mutex_destroy(lock.0.get().cast()); }
        }
        return false;
    }
    THREADED.store(true, Ordering::Release);
    true
}

/// The caller provides a fresh output for the thread id and keeps the
/// entry argument live until this thread has been joined.
unsafe fn launch(
    id: *mut usize,
    run: extern "C" fn(*mut c_void) -> *mut c_void,
    argument: *mut c_void,
) -> bool {
    let mut attributes = Opaque([0; 8]);
    let attributes = (&raw mut attributes).cast::<c_void>();
    unsafe {
        if pthread_attr_init(attributes) != 0 {
            return false;
        }
        let ok = pthread_attr_setstacksize(attributes, STACK) == 0
            && pthread_create(id, attributes, run, argument) == 0;
        pthread_attr_destroy(attributes);
        ok
    }
}

/// Start a thread that runs `entry` on a copy of `lanes` input words. Its
/// handle, or 0 when no thread could start (the caller keeps its input).
///
/// # Safety
/// `input` holds `lanes` words, and `entry` reads at most that many and writes
/// `result` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_thread_spawn(
    allocator: u64,
    entry: Option<Entry>,
    input: *const u64,
    lanes: usize,
    result: usize,
) -> u64 {
    // SAFETY: this is the OS launcher for the transfer described above.
    unsafe { start_owned(allocator, entry, input, lanes, result, launch) }
}

/// Same buffer contract as `witchy_thread_spawn`. A refused launch must
/// leave the entry uncalled and retain no reference to its argument.
unsafe fn start_owned(
    allocator: u64,
    entry: Option<Entry>,
    input: *const u64,
    lanes: usize,
    result: usize,
    start_thread: unsafe fn(*mut usize, extern "C" fn(*mut c_void) -> *mut c_void, *mut c_void) -> bool,
) -> u64 {
    let Some(entry) = entry else { trap() };
    if allocator != 2 || (lanes != 0 && input.is_null()) {
        trap();
    }
    let Some(bytes) = lanes.checked_mul(8).map(|input| input.max(result)) else { trap() };
    let Some(size) = size_of::<Block>().checked_add(bytes) else { trap() };
    if !first_thread() {
        return 0;
    }
    let block = unsafe { malloc(size) }.cast::<Block>();
    if block.is_null() {
        return 0;
    }
    // SAFETY: the block has room for its header and `bytes` after it, and the
    // caller supplies `lanes` input words.
    unsafe {
        block.write(Block { entry, thread: 0, result, removed: AtomicBool::new(false) });
        if lanes != 0 {
            core::ptr::copy_nonoverlapping(input, data(block).cast(), lanes);
        }
    }
    DEDICATED.fetch_add(1, Ordering::AcqRel);
    let started = unsafe { start_thread(&raw mut (*block).thread, start, block.cast()) };
    if !started {
        workers::depart(unsafe { &(*block).removed });
        unsafe { free(block.cast()) };
        return 0;
    }
    block as u64
}

/// Wait for the thread `handle` names and copy its `result` bytes to `out`.
///
/// # Safety
/// `handle` came from `witchy_thread_spawn` and is joined once; `out` has room
/// for `result` bytes, the size the thread was started with.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_thread_join(handle: u64, out: *mut u8, result: usize) {
    // A pooled handle has its low bit set. Pthread handles are aligned
    // block addresses. Both carry exactly one result to the joiner.
    if handle & 1 != 0 {
        return unsafe { workers::collect(handle, out, result) };
    }
    let block = handle as *mut Block;
    if block.is_null() || (result != 0 && out.is_null()) {
        trap();
    }
    // SAFETY: the handle is a live block, joined once.
    unsafe {
        workers::depart(&(*block).removed);
        if (*block).result != result || pthread_join((*block).thread, core::ptr::null_mut()) != 0 {
            trap();
        }
        if result != 0 {
            core::ptr::copy_nonoverlapping(data(block), out, result);
        }
        free(block.cast());
    }
}
