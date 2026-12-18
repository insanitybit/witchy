use super::*;
use core::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

#[test]
fn tickets_and_storage_are_bounded_even_before_dispatch() {
    let mut r = Registry::EMPTY;
    r.next_team = 1;
    r.next_ticket = FIRST + 1;
    let one = r.reserve_team(1, SLOTS, BYTES).unwrap();
    let two = r.reserve_team(WIDTH - 1, 1, BYTES).unwrap();
    assert!(r.reserve_team(1, 1, 8).is_none());
    let full = r.reserve(one, BYTES, 0).unwrap();
    assert!(r.reserve(two, 1, 0).is_none());
    r.release(full);
    let tickets: Vec<_> = (0..SLOTS).map(|_| r.reserve(one, 8, 8).unwrap()).collect();
    assert!(r.reserve(two, 8, 8).is_none());
    assert_eq!(slot(full), slot(tickets[SLOTS - 1]));
    assert_ne!(full, tickets[SLOTS - 1]);
    for ticket in tickets {
        r.release(ticket);
    }
    assert_eq!((r.bytes, r.team(one).outstanding), (0, 0));
    r.next_ticket = END - 1;
    let last = r.reserve(two, 1, 0).unwrap();
    assert!(is_ticket(last));
    r.release(last);
    assert!(r.reserve(one, 1, 0).is_none());
}

// Exercise a single runtime instance. Rust's test harness may run the
// independent local-registry test in parallel with either of these tests.
static RUNTIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn threaded() -> impl Drop {
    let owner = RUNTIME.lock().unwrap();
    assert!(initialize());
    owner
}

static ENTERED: AtomicUsize = AtomicUsize::new(0);
static COMPLETED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn observe(input: *const u64, output: *mut u8) {
    let n = unsafe { *input };
    ENTERED.fetch_add(1, Ordering::Release);
    // The first job is running before cancellation. The second has
    // already been cancelled when this one-worker team dispatches it.
    if n == 11 {
        while witchy_worker_cancelled() == 0 {
            std::thread::yield_now();
        }
    }
    let stopped = witchy_worker_cancelled();
    enter_inline();
    let inherited = witchy_worker_cancelled();
    leave_inline();
    let resumed = witchy_worker_cancelled();
    let nested = witchy_worker_pool(2, 1, 1, 64);
    let result = n + 100 * stopped + 1000 * inherited + 10000 * resumed + nested;
    unsafe {
        output.cast::<u64>().write(result);
    }
    COMPLETED.fetch_add(1, Ordering::Release);
}

fn submit(id: u64, n: u64, charge: usize) -> u64 {
    // One lane in, one lane out. The registry copies the input before returning.
    unsafe { witchy_worker_submit(id, Some(observe), &n, 1, 8, charge) }
}

fn take(ticket: u64) -> u64 {
    let mut n: u64 = 0;
    unsafe { collect(ticket, (&raw mut n).cast(), 8) };
    n
}

fn empty() {
    let mut guard = Guard::acquire();
    let r = guard.registry();
    assert_eq!((r.threads, r.bytes), (0, 0));
    assert!(r.teams.iter().all(|t| t.id == 0));
    assert!(r.jobs.iter().all(|j| j.ticket == 0 && j.data.is_null()));
}

#[test]
fn partial_launch_cancel_publish_collect_and_shutdown() {
    let _owner = RUNTIME.lock().unwrap();
    ENTERED.store(0, Ordering::Release);
    COMPLETED.store(0, Ordering::Release);
    assert!(initialize());
    // Inject failure at the pthread boundary, after allocating and
    // initializing the transfer. The owner can retry the untouched input.
    unsafe extern "C" fn echo(input: *const u64, output: *mut u8) {
        ENTERED.fetch_add(1, Ordering::Release);
        unsafe { output.cast::<u64>().write(*input) };
        COMPLETED.fetch_add(1, Ordering::Release);
    }
    let input = 29u64;
    let refused = unsafe {
        super::super::start_owned(2, Some(echo), &input, 1, 8, |_, _, _| false)
    };
    assert_eq!(refused, 0);
    assert_eq!(ENTERED.load(Ordering::Acquire), 0);
    assert_eq!(COMPLETED.load(Ordering::Acquire), 0);
    let handle = unsafe { super::super::witchy_thread_spawn(2, Some(echo), &input, 1, 8) };
    assert_ne!(handle, 0);
    let mut output = 0u64;
    unsafe { super::super::witchy_thread_join(handle, (&raw mut output).cast(), 8) };
    assert_eq!(output, input);
    assert_eq!(ENTERED.swap(0, Ordering::AcqRel), 1);
    assert_eq!(COMPLETED.swap(0, Ordering::AcqRel), 1);
    for fail_at in 0..4 {
        let mut started = 0;
        let id = start_team(4, 2, 32, |out, id| {
            if started == fail_at {
                return false;
            }
            started += 1;
            unsafe { launch(out, worker, id as *mut c_void) }
        });
        assert_eq!((id, started), (0, fail_at));
        empty();
    }
    let id = witchy_worker_pool(2, 1, 2, 32);
    assert_ne!(id, 0);
    assert_eq!(submit(id, 0, usize::MAX), 0);
    let running = submit(id, 11, 8);
    assert!(is_ticket(running));
    let end = Instant::now() + Duration::from_secs(5);
    while ENTERED.load(Ordering::Acquire) == 0 {
        assert!(Instant::now() < end);
        std::thread::yield_now();
    }
    assert_eq!(submit(id, 0, 9), 0);
    let queued = submit(id, 22, 8);
    assert!(is_ticket(queued));
    assert_eq!(submit(id, 0, 0), 0);
    assert_eq!(witchy_worker_stat(id, 2), 32);
    assert_eq!(flags(queued), 0);
    let key = witchy_worker_token(queued);
    // An external entry excludes this poll from stall detection. It
    // still needs a completion broadcast. A timeout can leave that
    // broadcast armed until the next publication.
    wait(&[key, 1], 0, false);
    assert!(Guard::acquire().registry().waiting_for_done);
    witchy_worker_cancel(queued);
    witchy_worker_cancel(running);
    while flags(queued) == 0 {
        assert!(Instant::now() < end);
        wait(&[key], 50, false);
    }
    assert_eq!(flags(queued), 4);
    assert!(!Guard::acquire().registry().waiting_for_done);
    assert_eq!(COMPLETED.load(Ordering::Acquire), 2);
    // Both results have been published but the consumer has taken neither.
    assert_eq!(submit(id, 0, 0), 0);
    assert_eq!(take(queued), 10122);
    assert_eq!(flags(queued), 16);
    assert_eq!(take(running), 10111);
    // Reuse every slot. An old wake is stale, and no stop request survives.
    for n in 100..100 + SLOTS as u64 {
        let fresh = submit(id, n, 0);
        assert_eq!(flags(queued), 16);
        assert_eq!(take(fresh), n);
    }
    assert_eq!(witchy_worker_stat(id, 1), 0);
    assert_eq!(witchy_worker_stat(id, 2), 0);
    assert_eq!(witchy_worker_stat(id, 3), 32);
    assert_eq!(witchy_worker_stat(id, 5), SLOTS as u64 + 2);
    assert_eq!(ENTERED.load(Ordering::Acquire), SLOTS + 2);
    assert_eq!(COMPLETED.load(Ordering::Acquire), SLOTS + 2);
    witchy_worker_close(id);
    empty();
}

#[test]
fn concurrent_owners_collect_only_their_own_results() {
    let _owner = RUNTIME.lock().unwrap();
    assert!(initialize());
    empty();
    // As at the first independent thread launch, initialize locks and
    // task TLS before any additional caller starts using the runtime.
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for owner in 1..=4 {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let id = witchy_worker_pool(2, 2, 4, 64);
                assert_ne!(id, 0);
                for round in 0..16 {
                    let base = owner * 1000 + round * 4;
                    let tickets = [0, 1, 2, 3].map(|i| submit(id, base + i, 8));
                    assert!(tickets.iter().all(|ticket| is_ticket(*ticket)));
                    assert_eq!(submit(id, 0, 0), 0);
                    let last = tickets[3];
                    let key = witchy_worker_token(last);
                    let end = Instant::now() + Duration::from_secs(5);
                    // Other teams can wake this waiter. Only publication
                    // for the requested ticket makes its result available.
                    while flags(last) == 0 {
                        assert!(Instant::now() < end);
                        wait(&[key], 50, false);
                    }
                    for (i, ticket) in tickets.into_iter().enumerate().rev() {
                        assert_eq!(take(ticket), base + i as u64);
                        assert_eq!(flags(ticket), 16);
                    }
                }
                assert_eq!(witchy_worker_stat(id, 1), 0);
                assert_eq!(witchy_worker_stat(id, 3), 64);
                assert_eq!(witchy_worker_stat(id, 5), 64);
                witchy_worker_close(id);
            });
        }
    });
    empty();
}

#[test]
fn one_burst_starts_every_sleeping_worker_before_any_job_returns() {
    let _owner = threaded();
    const COUNT: usize = 8;
    static ARRIVED: AtomicUsize = AtomicUsize::new(0);
    static RELEASE: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn hold(_: *const u64, _: *mut u8) {
        ARRIVED.fetch_add(1, Ordering::Release);
        while !RELEASE.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
    }

    let id = witchy_worker_pool(2, COUNT, COUNT, COUNT);
    assert_ne!(id, 0);
    let end = Instant::now() + Duration::from_secs(5);
    // Each worker increments started and enters its first wait under
    // one lock. Keep that lock through publication of the entire burst.
    let mut guard = loop {
        let mut guard = Guard::acquire();
        if guard.registry().team(id).started == COUNT {
            break guard;
        }
        drop(guard);
        assert!(Instant::now() < end);
        std::thread::yield_now();
    };
    let tickets = [(); COUNT].map(|_| {
        let registry = guard.registry();
        let ticket = registry.reserve(id, 1, 0).unwrap();
        registry.publish(ticket, Work::Call(hold), packet(ticket), 0);
        ticket
    });
    drop(guard);

    while ARRIVED.load(Ordering::Acquire) < COUNT && Instant::now() < end {
        std::thread::yield_now();
    }
    let started = ARRIVED.load(Ordering::Acquire);
    RELEASE.store(true, Ordering::Release);
    for ticket in tickets {
        unsafe { collect(ticket, ptr::null_mut(), 0) };
    }
    witchy_worker_close(id);
    empty();
    assert_eq!(started, COUNT);
}

#[test]
fn a_single_submission_wakes_a_worker_of_its_own_team() {
    let _owner = RUNTIME.lock().unwrap();
    assert!(initialize());
    let left = witchy_worker_pool(2, 2, 1, 16);
    let right = witchy_worker_pool(2, 2, 1, 16);
    assert_ne!(left, 0);
    assert_ne!(right, 0);
    // A shared condition with one signal could wake an unrelated team.
    // Keep exactly one job outstanding, with no other work to wake it.
    let end = Instant::now() + Duration::from_secs(5);
    for round in 0..32 {
        for id in [left, right] {
            let n = 500 + round;
            let ticket = submit(id, n, 8);
            assert!(is_ticket(ticket));
            while flags(ticket) == 0 {
                assert!(Instant::now() < end);
                wait(&[witchy_worker_token(ticket)], 50, false);
            }
            assert_eq!(take(ticket), n);
        }
    }
    witchy_worker_close(left);
    witchy_worker_close(right);
    empty();
}

#[test]
fn small_transfers_and_heap_transfers_use_the_same_admission_rules() {
    let _owner = RUNTIME.lock().unwrap();
    let id = witchy_worker_pool(2, 2, 4, 144);
    assert_ne!(id, 0);
    unsafe extern "C" fn fill(input: *const u64, out: *mut u8) {
        let length = unsafe { *input } as usize;
        unsafe { out.write_bytes(19, length) };
    }
    let send = |lanes, result: usize, retained| {
        let args = [result as u64; 9];
        unsafe { witchy_worker_submit(id, Some(fill), args.as_ptr(), lanes, result, retained) }
    };
    for (lanes, result) in [(8, 64), (9, 8), (8, 65), (1, 0)] {
        let live = send(lanes, result, 7);
        assert!(is_ticket(live));
        let cost = (lanes * 8).max(result) + 7;
        assert_eq!(witchy_worker_stat(id, 2), cost as u64);
        assert_eq!(send(1, 8, 144 - cost - 7), 0);
        let other = send(1, 8, 144 - cost - 8);
        assert!(is_ticket(other));
        assert_eq!(witchy_worker_stat(id, 2), 144);
        let mut received = [0; 66];
        unsafe { collect(live, received.as_mut_ptr(), result) };
        assert!(received[..result].iter().all(|b| *b == 19));
        assert_eq!(received[result], 0);
        assert_eq!(take(other), u64::from_ne_bytes([19; 8]));
        assert_eq!(witchy_worker_stat(id, 2), 0);
    }
    witchy_worker_close(id);
    empty();
}

#[path = "worker_stack_tests.rs"]
mod stack;
