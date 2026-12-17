//! Bounded interleavings for native task and channel handoffs.
//! The production modules below use Loom atomics in this crate. A
//! mutex and condition variable stand in for their pthread equivalents.
//! These tests do not execute platform assembly or the Witchy compiler.
#![cfg(test)]

use atomic::{AtomicPtr, AtomicU64};
use core::ptr;
use loom::{
    cell::UnsafeCell,
    sync::{Arc, Condvar, Mutex, atomic},
    thread,
};

#[path = "../../../runtime/native/task_handoff.rs"]
mod task_handoff;
#[path = "../../../runtime/native/task_slot.rs"]
mod task_slot;

// A small job registry. Queues only inspect the intrusive link.
const SLOTS: usize = 4;
#[derive(Clone, Copy)]
struct Job {
    next: usize,
}
#[path = "../../../runtime/native/run_queue.rs"]
mod run_queue;

#[test]
fn two_claimants_release_and_recycle_the_same_slot() {
    loom::model(|| {
        let slot = Arc::new(task_slot::Slot {
            pointer: AtomicPtr::<u64>::new(ptr::null_mut()),
            generation: AtomicU64::new(0),
        });
        let enter = |slot: Arc<task_slot::Slot<u64>>, n: u64| {
            thread::spawn(move || {
                let claim = slot.claim(0, 1)?;
                let handle = claim.handle;
                let mut storage = n;
                let address = &mut storage as *mut u64;
                if n == 1 {
                    claim.publish(address);
                    thread::yield_now();
                    assert_eq!(slot.get(), Some(address));
                    slot.retire();
                } else {
                    // Failure to create a guarded stack before publication.
                    assert!(slot.get().is_none());
                    drop(claim);
                }
                Some(handle)
            })
        };
        let a = enter(slot.clone(), 1);
        let b = enter(slot.clone(), 2);
        let first = a.join().unwrap();
        let second = b.join().unwrap();
        assert!(first.is_some() || second.is_some());
        assert_ne!(first, second);
        let claim = slot.claim(0, 1).unwrap();
        assert!(claim.handle > first.unwrap_or(0).max(second.unwrap_or(0)));
    });
}

struct Registry {
    queues: [run_queue::Queue; 2],
    jobs: [Job; SLOTS],
    steals: u64,
}

#[test]
fn a_queued_job_belongs_to_exactly_one_worker() {
    loom::model(|| {
        let mut initial = Registry {
            queues: [run_queue::Queue::EMPTY; 2],
            jobs: [Job { next: SLOTS }; SLOTS],
            steals: 0,
        };
        for i in 0..SLOTS {
            initial.queues[0].push(&mut initial.jobs, i);
        }
        let r = Arc::new(Mutex::new(initial));
        let pop = |worker| {
            let r = r.clone();
            thread::spawn(move || {
                let mut mask = 0;
                loop {
                    let mut guard = r.lock().unwrap();
                    let Registry {
                        queues,
                        jobs,
                        steals,
                    } = &mut *guard;
                    let Some((index, taken)) = run_queue::take(queues, jobs, worker, *steals)
                    else {
                        return mask;
                    };
                    *steals += taken as u64;
                    assert_eq!(mask & (1 << index), 0);
                    mask |= 1 << index;
                }
            })
        };
        let a = pop(0);
        let b = pop(1);
        let (left, right) = (a.join().unwrap(), b.join().unwrap());
        assert_eq!(left & right, 0);
        assert_eq!(left | right, (1 << SLOTS) - 1);
    });
}

// Completion is published only once the stack is at rest. A racing
// wake, including cancellation, may observe either side of publication.
#[test]
fn waking_during_a_switch_cannot_enter_or_retire_the_busy_stack() {
    use task_handoff::{Handoff, State};
    loom::model(|| {
        let stack = Arc::new(UnsafeCell::new(0));
        let registry = Arc::new((Mutex::new(false), Condvar::new()));
        let mut handoff = Handoff::NEW;
        assert_eq!(handoff.lend(false, |_| 7), 7);
        let work = {
            let stack = stack.clone();
            let registry = registry.clone();
            thread::spawn(move || {
                stack.with_mut(|p| {
                    unsafe { *p = 1 };
                    thread::yield_now();
                    unsafe { *p = 2 };
                });
                *registry.0.lock().unwrap() = true;
                registry.1.notify_one();
            })
        };
        assert_eq!(handoff.lend(true, |_| panic!("double publication")), 7);
        let take = |id| {
            assert_eq!(id, 7);
            (*registry.0.lock().unwrap()).then_some(1)
        };
        let mut state = handoff.poll(take);
        if let State::Running(id) = state {
            assert_eq!(id, 7);
            assert!(handoff.pending());
            let mut ready = registry.0.lock().unwrap();
            while !*ready {
                ready = registry.1.wait(ready).unwrap();
            }
            drop(ready);
            state = handoff.poll(take);
        }
        assert!(matches!(state, State::Returned { sent_cancel: false }));
        assert_eq!(
            handoff.lend(true, |home| {
                assert_eq!(home, 1);
                9
            }),
            9
        );
        stack.with_mut(|p| {
            assert_eq!(unsafe { *p }, 2);
            unsafe { *p = 3 };
        });
        assert!(matches!(
            handoff.poll(|id| (id == 9).then_some(0)),
            State::Returned { sent_cancel: true }
        ));
        assert!(matches!(handoff.poll(|_| unreachable!()), State::Local));
        work.join().unwrap();
    });
}

const FIRST: u64 = 1 << 49;
const END: u64 = 1 << 50;
#[path = "../../../runtime/native/channel_epoch.rs"]
mod channel_epoch;

#[path = "../../../runtime/native/channel_slots.rs"]
mod channel_slots;

fn trap() -> ! {
    panic!("channel slot invariant");
}

mod channel;
