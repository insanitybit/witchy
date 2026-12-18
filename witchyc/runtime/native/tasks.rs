//! Cooperative tasks on guarded stacks. A scheduler owns the handle,
//! and may lend a stack to a worker team until a completion ticket is
//! collected. No Rust reference or thread-local binding spans a switch.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use core::sync::atomic::{self, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
#[path = "task_slot.rs"]
mod task_slot;
use task_slot::Slot;
#[path = "task_handoff.rs"]
mod task_handoff;
use task_handoff::{Handoff, State};
#[path = "task_switch.rs"]
mod task_switch;
#[path = "task_stack_layout.rs"]
mod task_stack_layout;
use task_stack_layout::{GUARD, MAX_STACK, stack_layout};

use core::{
    ffi::{c_int, c_void},
    ptr,
};

pub(crate) const SLOTS: usize = 16384;
const LANES: usize = 256;

#[repr(C, align(16))]
struct Context([usize; 22]);

// task_switch.rs uses eight-byte slots and writes SP at byte offset 160.
const _: () = {
    assert!(size_of::<usize>() == 8);
    assert!(size_of::<Context>() == 176);
    assert!(align_of::<Context>() == 16);
    assert!(core::mem::offset_of!(Context, 0) == 0);
};

type Entry = unsafe extern "C" fn(*const u64);

#[derive(Clone, Copy)]
#[repr(u64)]
enum Status {
    New,
    Paused,
    Finished,
    Running,
}

#[repr(C)]
struct Task {
    parent: *mut Task,
    handle: u64,
    word: u64,
    status: Status,
    // A ticket gives the worker both contexts, word and status. Only
    // the scheduler assigns the team and updates the handoff.
    team: u64,
    // Only a root or pinned child inherits a team without dispatching
    // itself. The scheduler owns pin depth. A worker may request a pin
    // by writing request_pin before yielding its stack.
    inherited: u64,
    pins: usize,
    request_pin: bool,
    task: Context,
    caller: Context,
    handoff: Handoff,
    entry: Entry,
    mapping: *mut c_void,
    size: usize,
    input: [u64; LANES],
}

// Keep the pause word and status adjacent and the large input buffer last.
// Assembly receives each context by address and requires 16-byte alignment.
const _: () = {
    use core::mem::offset_of;
    assert!(align_of::<Task>() == 16);
    assert!(offset_of!(Task, task) % align_of::<Context>() == 0);
    assert!(offset_of!(Task, caller) % align_of::<Context>() == 0);
    assert!(size_of::<Option<Entry>>() == size_of::<*const ()>());
};

unsafe extern "C" {
    #[cfg(target_os = "macos")]
    static vm_page_size: usize;
    #[cfg(target_os = "linux")]
    fn getauxval(kind: usize) -> usize;
    fn mmap(
        addr: *mut c_void,
        size: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn mprotect(addr: *mut c_void, size: usize, prot: c_int) -> c_int;
    fn munmap(addr: *mut c_void, size: usize) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn free(addr: *mut c_void);
    fn witchy_task_bootstrap();
    fn witchy_task_switch(from: *mut Context, to: *mut Context);
}

static TASKS: [Slot<Task>; SLOTS] = [const {
    Slot { pointer: AtomicPtr::new(ptr::null_mut()), generation: AtomicU64::new(0) }
}; SLOTS];
/// The running task until a second thread starts; after that, each thread's
/// own, under `KEY`.
static mut CURRENT: *mut Task = ptr::null_mut();
#[cfg(target_os = "macos")]
type Key = usize;
#[cfg(target_os = "linux")]
type Key = u32;
static mut KEY: Key = 0;

unsafe extern "C" {
    fn pthread_key_create(key: *mut Key, destructor: Option<unsafe extern "C" fn(*mut c_void)>) -> c_int;
    fn pthread_key_delete(key: Key) -> c_int;
    fn pthread_getspecific(key: Key) -> *mut c_void;
    fn pthread_setspecific(key: Key, value: *const c_void) -> c_int;
}

/// Called once, before the first thread starts: the launching thread's
/// running task moves to its own thread's place.
pub(super) fn before_threads() -> bool {
    unsafe {
        if pthread_key_create(&raw mut KEY, None) != 0 {
            return false;
        }
        if pthread_setspecific(KEY, CURRENT.cast()) != 0 {
            pthread_key_delete(KEY);
            return false;
        }
    }
    true
}

fn current() -> *mut Task {
    if super::threads::threaded() {
        unsafe { pthread_getspecific(KEY).cast() }
    } else {
        unsafe { CURRENT }
    }
}

fn set_current(task: *mut Task) {
    if super::threads::threaded() {
        if unsafe { pthread_setspecific(KEY, task.cast()) } != 0 {
            trap();
        }
    } else {
        unsafe { CURRENT = task };
    }
}

/// Switch logical context without changing stacks or their guard pages.
/// The generated caller keeps the old value in its own frame. Entry never
/// pauses. Nested launches can establish TLS while the worker runs.
#[unsafe(no_mangle)]
extern "C" fn witchy_worker_enter() -> u64 {
    let parent = current();
    super::threads::workers::enter_inline();
    set_current(ptr::null_mut());
    parent as u64
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_leave(parent: u64) {
    if !current().is_null() {
        trap();
    }
    super::threads::workers::leave_inline();
    set_current(parent as *mut Task);
}

// A hint only. Wrapping has no effect on handle generation.
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn trap() -> ! {
    hardware_trap::trap()
}

fn lookup(handle: u64) -> *mut Task {
    // A Task is affine. Its owner cannot call finish while another
    // owner is looking it up. Worker jobs never look up their own stack.
    let task = TASKS[handle as usize % SLOTS].get().unwrap_or_else(|| trap());
    if unsafe { (*task).handle } != handle {
        trap()
    }
    task
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_task_spawn(
    allocator: u64,
    bytes: usize,
    entry: Option<Entry>,
    input: *const u64,
    lanes: usize,
) -> u64 {
    let Some(entry) = entry else { trap() };
    if allocator != 2
        || !(512..=MAX_STACK).contains(&bytes)
        || bytes % 16 != 0
        || lanes > LANES
        || (lanes != 0 && input.is_null())
    {
        trap();
    }
    let start = NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS;
    let Some(claim) = (0..SLOTS).find_map(|offset| {
        let index = (start + offset) % SLOTS;
        TASKS[index].claim(index, SLOTS)
    }) else {
        return 0;
    };
    let handle = claim.handle;
    #[cfg(target_os = "macos")]
    let (page, flags) = (unsafe { vm_page_size }, 0x1002); // MAP_PRIVATE | MAP_ANON
    #[cfg(target_os = "linux")]
    let (page, flags) = (unsafe { getauxval(6) }, 0x22); // AT_PAGESZ, MAP_PRIVATE | MAP_ANONYMOUS
    let Some((stack, size)) = stack_layout(bytes, page) else {
        return 0;
    };
    // Linux's sandbox permits removing access with mprotect, so start from
    // non-executable writable memory there and protect both ends.
    const NONE: c_int = 0;
    const READ_WRITE: c_int = 3;
    #[cfg(target_os = "macos")]
    let protection = NONE;
    #[cfg(target_os = "linux")]
    let protection = READ_WRITE;
    let mapping = unsafe { mmap(ptr::null_mut(), size, protection, flags, -1, 0) };
    if mapping.addr() == usize::MAX {
        return 0;
    }
    // SAFETY: mmap returned a live mapping of size bytes. The checked stack
    // layout places both GUARD and GUARD + stack strictly inside it.
    let start = unsafe { mapping.cast::<u8>().add(GUARD) };
    #[cfg(target_os = "macos")]
    let guarded = unsafe { mprotect(start.cast(), stack, READ_WRITE) == 0 };
    #[cfg(target_os = "linux")]
    let guarded = unsafe {
        mprotect(mapping, GUARD, NONE) == 0
            && mprotect(start.add(stack).cast(), GUARD, NONE) == 0
    };
    if !guarded {
        unsafe { munmap(mapping, size) };
        return 0;
    }
    let task = unsafe { malloc(size_of::<Task>()).cast::<Task>() };
    if task.is_null() {
        unsafe { munmap(mapping, size) };
        return 0;
    }
    let context = unsafe { task_switch::initial(task, start.add(stack)) };
    unsafe {
        task.write(Task {
            parent: ptr::null_mut(),
            handle,
            word: 0,
            status: Status::New,
            team: 0,
            inherited: 0,
            pins: 0,
            request_pin: false,
            task: context,
            caller: Context([0; 22]),
            handoff: Handoff::NEW,
            entry,
            mapping,
            size,
            input: [0; LANES],
        });
        if lanes != 0 {
            ptr::copy_nonoverlapping(
                input.cast::<u8>(),
                (&raw mut (*task).input).cast::<u8>(),
                lanes * size_of::<u64>(),
            );
        }
    }
    claim.publish(task);
    handle
}

unsafe fn yield_task(task: *mut Task, status: Status) {
    unsafe {
        (*task).status = status;
        set_current((*task).parent);
        witchy_task_switch(&raw mut (*task).task, &raw mut (*task).caller);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_task_enter(task: *mut Task) -> ! {
    unsafe {
        ((*task).entry)((&raw const (*task).input).cast());
        yield_task(task, Status::Finished);
    }
    trap()
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_pause(token: u64) -> u64 {
    let task = current();
    if task.is_null() {
        trap();
    }
    unsafe {
        (*task).word = token;
        yield_task(task, Status::Paused);
        (*task).word
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_step(handle: u64, word: u64) -> u64 {
    let task = lookup(handle);
    unsafe {
        if (*task).team == 0 {
            return resume(task, word);
        }
        team_step(task, word)
    }
}

// Keep the local resume path small when worker support is linked in.
#[inline(never)]
unsafe fn team_step(task: *mut Task, word: u64) -> u64 {
    unsafe {
        // A worker may set request_pin. Read it only after collection.
        let mut token = if (*task).pins != 0 {
            resume(task, word)
        } else {
            dispatch(task, word)
        };
        while !(*task).handoff.pending() && (*task).request_pin {
            (*task).request_pin = false;
            token = resume(task, 0);
        }
        token
    }
}

// A nested child group is local to its scheduler. Switch to that thread
// before constructing any of its state and stay there through its drain.
// Pinning has no user-visible wake token and cannot be skipped by cancel.
#[unsafe(no_mangle)]
extern "C" fn witchy_task_pin() {
    let task = current();
    if task.is_null() { trap() }
    unsafe {
        if (*task).team == 0 { return; }
        if (*task).pins == 0 {
            (*task).request_pin = true;
            witchy_task_pause(0);
        }
        (*task).pins = (*task).pins.checked_add(1).unwrap_or_else(|| trap());
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_unpin() {
    let task = current();
    if task.is_null() { trap() }
    unsafe {
        if (*task).team != 0 {
            (*task).pins = (*task).pins.checked_sub(1).unwrap_or_else(|| trap());
        }
    }
}

// Only the private structured entry points bind a nonzero team. Never
// copy a team into an arbitrary detached Task, which could outlive it.
#[unsafe(no_mangle)]
extern "C" fn witchy_task_team(bind: u64) -> u64 {
    let task = current();
    if task.is_null() { trap() }
    unsafe {
        if bind != 0 {
            if (*task).team == 0 && (*task).inherited == 0 {
                (*task).inherited = bind;
            } else if bind != (*task).team && bind != (*task).inherited {
                trap()
            }
        }
        if (*task).team == 0 { (*task).inherited } else { (*task).team }
    }
}

// Requires exclusive ownership of this stack, either on the scheduler
// thread or under a single published worker ticket.
unsafe fn resume(task: *mut Task, word: u64) -> u64 {
    unsafe {
        if !matches!((*task).status, Status::New | Status::Paused) {
            trap();
        }
        (*task).parent = current();
        (*task).word = word;
        (*task).status = Status::Running;
        set_current(task);
        witchy_task_switch(&raw mut (*task).caller, &raw mut (*task).task);
        (*task).word
    }
}

// The checked library attaches only a fresh, unaliased stack. Its group
// retains the unique handle and outlives every ticket it can issue.
#[unsafe(no_mangle)]
extern "C" fn witchy_task_attach(handle: u64, team: u64) {
    let task = lookup(handle);
    unsafe {
        if (*task).team != 0 || !matches!((*task).status, Status::New) {
            trap()
        }
        (*task).team = team;
    }
}

const CANCELLED: u64 = 1 << 63;
const PASS: u64 = (1 << 59) | 1;

// The worker still owns the stack and the two-word packet. Only a plain
// pass or an already changed channel epoch needs no scheduler decision.
// Leave the paused word intact until the next worker actually resumes it.
pub(super) unsafe fn step_job(input: *mut u64) -> bool {
    use super::threads::workers;
    unsafe {
        let task = input.read() as *mut Task;
        let word = input.add(1).read();
        let token = resume(task, word);
        if word == CANCELLED || !matches!((*task).status, Status::Paused)
            || !(token == PASS || workers::channel_ready(token))
        {
            return false;
        }
        input.add(1).write(token + 4);
        true
    }
}

unsafe fn dispatch(task: *mut Task, word: u64) -> u64 {
    use super::threads::workers;
    const ALSO: u64 = 1 << 61;
    unsafe {
        match (*task).handoff.poll(|ticket| workers::take_step(ticket, word == CANCELLED)) {
            State::Running(ticket) => return (ticket << 8) | 1,
            State::Returned { sent_cancel } => {
                if (*task).request_pin || word != CANCELLED || sent_cancel || matches!((*task).status, Status::Finished)
                    || (*task).word >= ALSO
                {
                    return (*task).word;
                }
                // Cancelled during a running step: deliver it at the
                // pause just reached, before registering a new host wait.
            }
            State::Local => {
                if word == CANCELLED && matches!((*task).status, Status::New) {
                    // Discard an unstarted closure on its admitting thread.
                    return resume(task, word);
                }
                if matches!((*task).status, Status::Paused) && (*task).word >= ALSO {
                    // A multi-entry registration is one protocol exchange.
                    // Do not interleave a job ticket with its entries.
                    return resume(task, word);
                }
            }
        }
        let team = (*task).team;
        let input = [task as u64, word];
        let ticket = (*task).handoff.lend(word == CANCELLED, |home| {
            workers::publish_step(team, input, home)
        });
        if ticket == 0 {
            // Resource pressure cannot strand or duplicate an admitted task.
            return resume(task, word);
        }
        (ticket << 8) | 1
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_status(handle: u64) -> u64 {
    let task = lookup(handle);
    unsafe {
        if (*task).handoff.pending() {
            Status::Paused as u64
        } else {
            (*task).status as u64
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_word() -> u64 {
    let task = current();
    if task.is_null() {
        0
    } else {
        unsafe { (*task).word }
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_active() -> u64 {
    u64::from(!current().is_null())
}

#[unsafe(no_mangle)]
extern "C" fn witchy_task_finish(handle: u64) {
    let task = lookup(handle);
    unsafe {
        if (*task).handoff.pending() || (*task).pins != 0 || !matches!((*task).status, Status::Finished) {
            trap();
        }
        if munmap((*task).mapping, (*task).size) != 0 {
            trap();
        }
        free(task.cast());
        TASKS[handle as usize % SLOTS].retire();
    }
}
