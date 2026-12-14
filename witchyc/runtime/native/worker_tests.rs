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
    witchy_worker_cancel(queued);
    witchy_worker_cancel(running);
    let key = witchy_worker_token(queued);
    while flags(queued) == 0 {
        assert!(Instant::now() < end);
        wait(&[key], 50);
    }
    assert_eq!(flags(queued), 4);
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
                        wait(&[key], 50);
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
