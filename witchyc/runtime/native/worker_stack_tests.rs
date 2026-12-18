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
const TIMER: u64 = (1 << 56) + 1;

fn ready(entry: u64) {
    let ticket = entry >> 8;
    assert!(is_ticket(ticket));
    let end = Instant::now() + Duration::from_secs(5);
    while flags(ticket) == 0 {
        assert!(Instant::now() < end);
        wait(&[entry], 50, false);
    }
}

unsafe extern "C" fn probe(input: *const u64) {
    let mut local = unsafe { *input } + unsafe { witchy_task_word() };
    let address = core::hint::black_box(&raw mut local);
    FIRST_THREAD.store(unsafe { pthread_self() }, Ordering::Release);
    while !START.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let token = unsafe { input.add(1).read() };
    let word = unsafe { witchy_task_pause(token) };
    let expected = if token == YIELD { YIELD + 4 } else { CANCELLED };
    LAST_THREAD.store(unsafe { pthread_self() }, Ordering::Release);
    // The address, the contents, the new pause word and task TLS must
    // all survive a switch to a different physical thread.
    if word == expected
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
    force_migration(TIMER);
}

#[test]
fn a_stolen_yield_resumes_on_the_same_ticket_with_the_new_threads_task_context() {
    force_migration(YIELD);
}

fn force_migration(token: u64) {
    let _owner = RUNTIME.lock().unwrap();
    FIRST_THREAD.store(0, Ordering::Release);
    LAST_THREAD.store(0, Ordering::Release);
    START.store(false, Ordering::Release);
    OCCUPIED.store(0, Ordering::Release);
    RELEASE.store(false, Ordering::Release);
    ANSWER.store(0, Ordering::Release);
    let _release = Release;
    let end = Instant::now() + Duration::from_secs(5);
    let team = witchy_worker_pool(2, 2, 8, 4096);
    assert_ne!(team, 0);
    unsafe {
        let handle = witchy_task_spawn(2, 65536, Some(probe), [33, token].as_ptr(), 2);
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
        let hold = || witchy_worker_submit(team, Some(occupy), ptr::null(), 0, 0, 0);
        let mut blockers = Vec::new();
        let occupied = |count| {
            while OCCUPIED.load(Ordering::Acquire) < count {
                assert!(Instant::now() < end);
                std::thread::yield_now();
            }
        };
        if token == YIELD {
            // Hold the other worker until the original worker has taken
            // a blocker from its FIFO ahead of the yielded stack.
            blockers.push(hold());
            occupied(1);
        } else {
            START.store(true, Ordering::Release);
            ready(first);
            assert_eq!(witchy_task_step(handle, first + 4), TIMER);
            assert_eq!(flags(first >> 8), 16);
        }
        blockers.extend([hold(), hold()]);
        if token == TIMER {
            occupied(2);
        }
        let before = witchy_worker_stat(team, 6);
        let ticket = if token == YIELD {
            START.store(true, Ordering::Release);
            first
        } else {
            let second = witchy_task_step(handle, CANCELLED);
            assert_ne!(second, first);
            second
        };
        ready(ticket);
        assert_eq!(witchy_task_status(handle), 1);
        witchy_task_step(handle, ticket + 4);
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

#[test]
fn a_yielding_worker_services_work_queued_behind_a_blocked_peer() {
    check_blocked_peer(true);
}

#[test]
fn a_lone_task_gives_queued_work_a_turn_before_it_repeats() {
    check_blocked_peer(false);
}

fn check_blocked_peer(keep_busy: bool) {
    let _owner = threaded();
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    static SUBMITTED: AtomicBool = AtomicBool::new(false);
    static RELEASE_PEER: AtomicBool = AtomicBool::new(false);
    static RAN: AtomicUsize = AtomicUsize::new(0);
    static OBSERVED: AtomicUsize = AtomicUsize::new(0);
    ENTERED.store(0, Ordering::Release);
    SUBMITTED.store(false, Ordering::Release);
    RELEASE_PEER.store(false, Ordering::Release);
    RAN.store(0, Ordering::Release);
    OBSERVED.store(0, Ordering::Release);
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            SUBMITTED.store(true, Ordering::Release);
            RELEASE_PEER.store(true, Ordering::Release);
        }
    }
    let cleanup = Cleanup;
    unsafe extern "C" fn blocked(_: *const u64, _: *mut u8) {
        ENTERED.fetch_add(1, Ordering::Release);
        while !RELEASE_PEER.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    }
    unsafe extern "C" fn mark(_: *const u64, _: *mut u8) {
        RAN.fetch_add(1, Ordering::Release);
    }
    unsafe extern "C" fn companion(_: *const u64) {
        for _ in 0..1024 {
            if RAN.load(Ordering::Acquire) == 2 {
                return;
            }
            if unsafe { witchy_task_pause(YIELD) } != YIELD + 4 {
                return;
            }
        }
    }
    unsafe extern "C" fn hot(input: *const u64) {
        ENTERED.fetch_add(1, Ordering::Release);
        while !SUBMITTED.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let turns = unsafe { input.read() };
        for _ in 0..turns {
            if unsafe { witchy_task_pause(YIELD) } != YIELD + 4 {
                return;
            }
            if RAN.load(Ordering::Acquire) == 2 {
                break;
            }
        }
        OBSERVED.store(RAN.load(Ordering::Acquire), Ordering::Release);
    }

    let team = witchy_worker_pool(2, 2, 6, 64);
    assert_ne!(team, 0);
    unsafe {
        let submit = |entry| witchy_worker_submit(team, Some(entry), ptr::null(), 0, 0, 0);
        let spawn = |entry: unsafe extern "C" fn(*const u64), turns| {
            let handle = witchy_task_spawn(2, 65536, Some(entry), [turns].as_ptr(), 1);
            assert_ne!(handle, 0);
            witchy_task_attach(handle, team);
            (handle, witchy_task_step(handle, 0))
        };
        let finish = |(handle, ticket)| {
            ready(ticket);
            witchy_task_step(handle, ticket + 4);
            assert_eq!(witchy_task_status(handle), 2);
            witchy_task_finish(handle);
        };
        let blocker = submit(blocked as Entry);
        let first = spawn(hot, if keep_busy { 512 } else { 2 });
        // One admission on each lane. The blocked worker cannot help.
        let end = Instant::now() + Duration::from_secs(5);
        while ENTERED.load(Ordering::Acquire) != 2 {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        let jobs = [submit(mark), submit(mark)];
        assert!(jobs.iter().all(|ticket| *ticket != 0));
        // The first yield lets the local marker run. With no other local
        // work, the second yield should let the remote marker run. With
        // a companion on each lane the local FIFO never empties, so only
        // the periodic peer check can reach the remote marker in time.
        let companions = keep_busy.then(|| [spawn(companion, 0), spawn(companion, 0)]);
        SUBMITTED.store(true, Ordering::Release);
        finish(first);
        drop(cleanup);
        for ticket in [blocker, jobs[0], jobs[1]] {
            collect(ticket, ptr::null_mut(), 0);
        }
        if let Some(tasks) = companions {
            for task in tasks {
                finish(task);
            }
        }
    }
    witchy_worker_close(team);
    empty();
    assert_eq!(OBSERVED.load(Ordering::Acquire), 2);
}

#[test]
fn a_queued_yield_keeps_its_turn_and_observes_cancel_before_resuming() {
    let _owner = threaded();
    // Both stacks run on one actual worker. The second holds that worker
    // after 128 turns each, so the first is queued when cancellation lands.
    static START: AtomicBool = AtomicBool::new(false);
    static TURN: AtomicUsize = AtomicUsize::new(0);
    static CORRECT: AtomicBool = AtomicBool::new(true);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static CANCELS: AtomicUsize = AtomicUsize::new(0);
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            START.store(true, Ordering::Release);
            RELEASE.store(true, Ordering::Release);
        }
    }
    let cleanup = Cleanup;
    unsafe extern "C" fn alternate(input: *const u64) {
        let who = unsafe { input.read() } as usize;
        while !START.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        for turn in 0..128 {
            if TURN.fetch_add(1, Ordering::AcqRel) != turn * 2 + who {
                CORRECT.store(false, Ordering::Release);
            }
            if turn == 127 && who == 1 {
                while !RELEASE.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
            }
            let word = unsafe { witchy_task_pause(YIELD) };
            if turn == 127 && who == 0 {
                if word == CANCELLED && unsafe { witchy_task_pause(YIELD) } == CANCELLED {
                    CANCELS.store(2, Ordering::Release);
                }
            } else if word != YIELD + 4 {
                CORRECT.store(false, Ordering::Release);
            }
        }
    }

    let team = witchy_worker_pool(2, 1, 2, 32);
    assert_ne!(team, 0);
    unsafe {
        let start = |who| {
            let handle = witchy_task_spawn(2, 65536, Some(alternate), &who, 1);
            assert_ne!(handle, 0);
            witchy_task_attach(handle, team);
            (handle, witchy_task_step(handle, 0))
        };
        let (one, first) = start(0);
        let (two, second) = start(1);
        START.store(true, Ordering::Release);
        let end = Instant::now() + Duration::from_secs(5);
        while TURN.load(Ordering::Acquire) < 256 {
            assert!(Instant::now() < end);
            assert_eq!(flags(first >> 8), 0);
            assert_eq!(flags(second >> 8), 0);
            std::thread::yield_now();
        }
        assert_eq!(witchy_worker_stat(team, 1), 2);
        assert_eq!(witchy_worker_stat(team, 2), 32);
        assert_eq!(witchy_task_step(one, CANCELLED), first);
        assert_eq!(witchy_task_status(one), 1);
        drop(cleanup);
        ready(second);
        witchy_task_step(two, second + 4);
        assert_eq!(witchy_task_status(two), 2);
        witchy_task_finish(two);
        ready(first);
        let cancel = witchy_task_step(one, CANCELLED);
        ready(cancel);
        assert_eq!(witchy_task_step(one, CANCELLED), YIELD);
        let repeat = witchy_task_step(one, CANCELLED);
        ready(repeat);
        witchy_task_step(one, CANCELLED);
        assert_eq!(witchy_task_status(one), 2);
        witchy_task_finish(one);
    }
    witchy_worker_close(team);
    empty();
    assert!(CORRECT.load(Ordering::Acquire));
    assert_eq!(CANCELS.load(Ordering::Acquire), 2);
}

#[test]
fn only_an_already_changed_plain_channel_wait_bypasses_the_scheduler() {
    use super::super::super::super::heap::witchy_allow_allocator;
    use super::super::super::threaded as has_threads;
    use channel_gate::witchy_channel_gate as gate;
    use channel_slots::*;
    let _owner = RUNTIME.lock().unwrap();
    let was_threaded = has_threads();
    witchy_allow_allocator();
    static OBSERVED: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn watch(input: *const u64) {
        unsafe {
            let changed = input.read();
            let pending = input.add(1).read();
            let id = input.add(2).read();
            if witchy_task_pause(changed) == changed + 4 && witchy_task_pause(pending) == CANCELLED
            {
                let slot = gate(id, RECEIVE, 0);
                if slot == 42 {
                    gate(id, RELEASE, slot);
                    OBSERVED.store(true, Ordering::Release);
                }
            }
        }
    }
    // In a fresh process the channel starts local. The first worker
    // launch must preserve both the published slot and the armed epoch.
    let id = gate(2, 0, 1);
    assert_ne!(id, 0);
    gate(id, SEED, 42);
    let changed = gate(id, RECEIVE, 1);
    assert!(!channel_ready(changed));
    let slot = gate(id, RESERVE, 0);
    assert_eq!(slot, 42);
    assert_eq!(gate(id, PUBLISH, slot), 1);
    assert!(channel_ready(changed));
    let pending = gate(id, RESERVE, 1);
    assert!(!channel_ready(pending));
    assert_eq!(has_threads(), was_threaded);
    let team = witchy_worker_pool(2, 2, 2, 32);
    assert_ne!(team, 0);
    assert!(has_threads());
    // A second registration, a readiness flag or a worker ticket cannot
    // be mistaken for a plain channel request.
    for other in [
        changed | (1 << 61),
        changed | 4,
        changed | 256,
        TIMER,
        YIELD,
    ] {
        assert!(!channel_ready(other));
    }
    unsafe {
        let input = [changed, pending, id];
        let handle = witchy_task_spawn(2, 65536, Some(watch), input.as_ptr(), input.len());
        assert_ne!(handle, 0);
        witchy_task_attach(handle, team);
        let ticket = witchy_task_step(handle, 0);
        ready(ticket);
        assert_eq!(witchy_task_step(handle, ticket + 4), pending);
        assert_eq!(witchy_worker_stat(team, 5), 2);
        let cancel = witchy_task_step(handle, CANCELLED);
        ready(cancel);
        witchy_task_step(handle, CANCELLED);
        assert_eq!(witchy_task_status(handle), 2);
        witchy_task_finish(handle);
    }
    assert!(channel_ready(pending));
    gate(id, CLOSE, 0);
    assert_eq!(gate(id, DRAIN, 0), slot);
    gate(id, DROP_READER, 0);
    gate(id, DROP_WRITER, 0);
    witchy_worker_close(team);
    empty();
    assert!(OBSERVED.load(Ordering::Acquire));
}
