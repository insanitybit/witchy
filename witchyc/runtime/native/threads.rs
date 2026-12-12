//! OS threads (`Thread.spawn`, library/wasm-thread.wy), and the lock that keeps
//! the runtime's own state to one thread at a time.
//!
//! The program's code runs in parallel. A call into the runtime takes the
//! runtime lock (`witchy_runtime_enter` and `witchy_runtime_leave`, emitted
//! around each call) once a second thread has started; until then the lock is
//! not taken. Allocation, slice copies, the clock and thread start and join
//! take no lock: they touch no runtime state, or only atomics.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicBool, Ordering};

unsafe extern "C" {
    fn pthread_mutex_init(mutex: *mut c_void, attributes: *const c_void) -> c_int;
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

/// Run `f` holding the runtime lock, for runtime code reached by a call that
/// takes no lock of its own.
pub(super) fn locked<R>(f: impl FnOnce() -> R) -> R {
    witchy_runtime_enter();
    let result = f();
    witchy_runtime_leave();
    result
}

/// Run `f` without the runtime lock, inside a runtime call that holds it: for a wait on a
/// descriptor only the calling thread uses. `f` must not reach runtime state.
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
    core::ptr::null_mut()
}

fn first_thread() -> bool {
    if threaded() {
        return true;
    }
    // SAFETY: no other thread exists yet, so nothing else uses the lock.
    if unsafe { pthread_mutex_init(LOCK.0.get().cast(), core::ptr::null()) } != 0 {
        return false;
    }
    super::tasks::before_threads();
    THREADED.store(true, Ordering::Release);
    true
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
        block.write(Block { entry, thread: 0, result });
        core::ptr::copy_nonoverlapping(input, data(block).cast(), lanes);
    }
    let mut attributes = Opaque([0; 8]);
    let attributes = (&raw mut attributes).cast::<c_void>();
    let started = unsafe {
        pthread_attr_init(attributes) == 0 && {
            let ok = pthread_attr_setstacksize(attributes, STACK) == 0
                && pthread_create(&raw mut (*block).thread, attributes, start, block.cast()) == 0;
            pthread_attr_destroy(attributes);
            ok
        }
    };
    if !started {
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
    let block = handle as *mut Block;
    if block.is_null() || (result != 0 && out.is_null()) {
        trap();
    }
    // SAFETY: the handle is a live block, joined once.
    unsafe {
        if (*block).result != result || pthread_join((*block).thread, core::ptr::null_mut()) != 0 {
            trap();
        }
        core::ptr::copy_nonoverlapping(data(block), out, result);
        free(block.cast());
    }
}
