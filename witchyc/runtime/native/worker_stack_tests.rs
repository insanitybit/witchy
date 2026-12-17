//! Force migration across real guarded stacks and actual OS threads.
//! The first worker stays busy until the second has resumed the stack.
use super::*;

unsafe extern "C" {
    fn pthread_self() -> usize;
    fn witchy_task_spawn(
        grant: u64,
        bytes: usize,
        entry: Option<unsafe extern "C" fn(*const u64)>,
        input: *const u64,
        lanes: usize,
    ) -> u64;
    fn witchy_task_attach(handle: u64, team: u64);
    fn witchy_task_step(handle: u64, word: u64) -> u64;
    fn witchy_task_pause(word: u64) -> u64;
    fn witchy_task_status(handle: u64) -> u64;
    fn witchy_task_word() -> u64;
    fn witchy_task_active() -> u64;
    fn witchy_task_finish(handle: u64);
}

static FIRST_THREAD: AtomicUsize = AtomicUsize::new(0);
static LAST_THREAD: AtomicUsize = AtomicUsize::new(0);
static START: AtomicBool = AtomicBool::new(false);
static OCCUPIED: AtomicUsize = AtomicUsize::new(0);
static RELEASE: AtomicBool = AtomicBool::new(false);
static ANSWER: AtomicUsize = AtomicUsize::new(0);
const CANCELLED: u64 = 1 << 63;
const YIELD: u64 = (1 << 59) + 1;

unsafe extern "C" fn probe(input: *const u64) {
    let mut local = unsafe { *input } + unsafe { witchy_task_word() };
    let address = core::hint::black_box(&raw mut local);
    FIRST_THREAD.store(unsafe { pthread_self() }, Ordering::Release);
    while !START.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let word = unsafe { witchy_task_pause(YIELD) };
    LAST_THREAD.store(unsafe { pthread_self() }, Ordering::Release);
    // The address, the contents, the new pause word and task TLS must
    // all survive a switch to a different physical thread.
    if word == CANCELLED
        && unsafe { witchy_task_word() } == word
        && unsafe { witchy_task_active() } == 1
        && address == (&raw mut local)
    {
        ANSWER.store(
            unsafe { address.read_volatile() } as usize,
            Ordering::Release,
        );
    }
}

unsafe extern "C" fn occupy(_: *const u64, _: *mut u8) {
    OCCUPIED.fetch_add(1, Ordering::AcqRel);
    while OCCUPIED.load(Ordering::Acquire) < 2 && !RELEASE.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    if unsafe { pthread_self() } == FIRST_THREAD.load(Ordering::Acquire) {
        while !RELEASE.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    }
}

struct Release;
impl Drop for Release {
    fn drop(&mut self) {
        START.store(true, Ordering::Release);
        RELEASE.store(true, Ordering::Release);
    }
}

#[test]
fn a_stolen_stack_resumes_once_with_its_locals_and_the_new_threads_task_context() {
    let _owner = RUNTIME.lock().unwrap();
    let _release = Release;
    let end = Instant::now() + Duration::from_secs(5);
    let team = witchy_worker_pool(2, 2, 8, 4096);
    assert_ne!(team, 0);
    unsafe {
        let handle = witchy_task_spawn(2, 65536, Some(probe), &33, 1);
        assert_ne!(handle, 0);
        witchy_task_attach(handle, team);
        let first = witchy_task_step(handle, 9);
        assert!(is_ticket(first >> 8));
        while FIRST_THREAD.load(Ordering::Acquire) == 0 {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        // Wakes before completion only return the outstanding ticket.
        for _ in 0..32 {
            assert_eq!(witchy_task_step(handle, 0), first);
            assert_eq!(witchy_task_status(handle), 1);
        }
        START.store(true, Ordering::Release);
        while flags(first >> 8) == 0 {
            assert!(Instant::now() < end);
            wait(&[first], 50, false);
        }
        assert_eq!(witchy_task_step(handle, first + 4), YIELD);
        assert_eq!(flags(first >> 8), 16);
        let hold = || witchy_worker_submit(team, Some(occupy), ptr::null(), 0, 0, 0);
        let blockers = [hold(), hold()];
        while OCCUPIED.load(Ordering::Acquire) < 2 {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        let before = witchy_worker_stat(team, 6);
        let second = witchy_task_step(handle, CANCELLED);
        assert_ne!(second, first);
        while flags(second >> 8) == 0 {
            assert!(Instant::now() < end);
            wait(&[second], 50, false);
        }
        assert_eq!(witchy_task_status(handle), 1);
        witchy_task_step(handle, second + 4);
        assert_eq!(witchy_task_status(handle), 2);
        assert!(witchy_worker_stat(team, 6) > before);
        assert_ne!(
            FIRST_THREAD.load(Ordering::Acquire),
            LAST_THREAD.load(Ordering::Acquire)
        );
        assert_eq!(ANSWER.load(Ordering::Acquire), 42);
        assert_eq!(witchy_task_active(), 0);
        witchy_task_finish(handle);
        RELEASE.store(true, Ordering::Release);
        for ticket in blockers {
            collect(ticket, ptr::null_mut(), 0);
        }
    }
    witchy_worker_close(team);
    empty();
}

unsafe extern "C" {
    fn witchy_task_pin();
    fn witchy_task_unpin();
    fn witchy_task_team(bind: u64) -> u64;
}

// Record each observation without panicking on the guarded task stack.
static PIN_STEPS: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

unsafe extern "C" fn nested_group(input: *const u64) {
    unsafe {
        PIN_STEPS[0].store(pthread_self(), Ordering::Release);
        witchy_task_pin();
        witchy_task_pin();
        PIN_STEPS[1].store(pthread_self(), Ordering::Release);
        witchy_task_pause(YIELD);
        witchy_task_unpin();
        PIN_STEPS[2].store(pthread_self(), Ordering::Release);
        let word = witchy_task_pause(YIELD);
        if word == CANCELLED && witchy_task_team(0) == input.read() {
            PIN_STEPS[3].store(pthread_self(), Ordering::Release);
        }
        witchy_task_unpin();
        PIN_STEPS[4].store(pthread_self(), Ordering::Release);
        if witchy_task_pause(YIELD) == CANCELLED {
            PIN_STEPS[5].store(pthread_self(), Ordering::Release);
        }
    }
}

#[test]
fn cancellation_during_a_pin_waits_for_the_owner_and_the_final_unpin_restores_dispatch() {
    let _owner = threaded();
    let team = witchy_worker_pool(2, 2, 8, 4096);
    assert_ne!(team, 0);
    let end = Instant::now() + Duration::from_secs(5);
    let ready = |entry| {
        let ticket = entry >> 8;
        assert!(is_ticket(ticket));
        while flags(ticket) == 0 {
            assert!(Instant::now() < end);
            wait(&[entry], 50, false);
        }
    };
    unsafe {
        let here = pthread_self();
        let handle = witchy_task_spawn(2, 65536, Some(nested_group), &team, 1);
        assert_ne!(handle, 0);
        witchy_task_attach(handle, team);
        ready(witchy_task_step(handle, 0));
        assert_eq!(witchy_task_step(handle, CANCELLED), YIELD);
        assert_eq!(witchy_task_step(handle, CANCELLED), YIELD);
        assert_eq!(witchy_task_step(handle, CANCELLED), YIELD);
        ready(witchy_task_step(handle, CANCELLED));
        witchy_task_step(handle, CANCELLED);
        assert_eq!(witchy_task_status(handle), 2);
        for (i, step) in PIN_STEPS.iter().enumerate() {
            let thread = step.load(Ordering::Acquire);
            assert_ne!(thread, 0, "missing step {i}");
            assert_eq!(thread == here, (1..5).contains(&i), "step {i}");
        }
        witchy_task_finish(handle);
    }
    witchy_worker_close(team);
    empty();
}
