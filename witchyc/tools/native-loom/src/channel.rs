//! The production queue, gate epoch and idle accounting. A Loom cell
//! stands in for a guest box. No access to its value holds the gate.
use super::*;
use atomic::AtomicBool;
use channel_epoch::{Epoch, Sleepers};
use channel_slots::*;
use core::mem::MaybeUninit;

struct Port {
    epoch: Epoch,
    inner: Mutex<Queue>,
    values: Vec<UnsafeCell<Option<u8>>>,
    publication: Mutex<()>,
    bell: Condvar,
}

struct Queue {
    slots: Slots,
    cells: Vec<MaybeUninit<u64>>,
}

impl Port {
    fn new() -> Self {
        Self::with_capacity(1)
    }

    fn with_capacity(n: usize) -> Self {
        let epoch = Epoch {
            value: AtomicU64::new(0),
            armed: AtomicBool::new(false),
        };
        epoch.open(9);
        let mut slots = Slots::new();
        let mut cells = vec![MaybeUninit::uninit(); 2 * n];
        for i in 1..=n {
            // SAFETY: the rings stay paired with these slots under inner.
            assert!(matches!(
                unsafe { slots.act(&mut cells, SEED, 2 * i as u64) },
                Action::Return(0)
            ));
        }
        Self {
            epoch,
            inner: Mutex::new(Queue { slots, cells }),
            values: (0..n).map(|_| UnsafeCell::new(None)).collect(),
            publication: Mutex::new(()),
            bell: Condvar::new(),
        }
    }

    fn act(&self, op: u64, arg: u64) -> u64 {
        loop {
            let mut gate = self.inner.lock().unwrap();
            let Queue { slots, cells } = &mut *gate;
            // SAFETY: only this call writes the same two rings under inner.
            match unsafe { slots.act(cells, op, arg) } {
                Action::Return(x) => return x,
                Action::Wake(x) => {
                    let wake = self.epoch.publish();
                    drop(gate);
                    if wake {
                        let _lock = self.publication.lock().unwrap();
                        self.bell.notify_all();
                    }
                    return x;
                }
                Action::Watch => {
                    let token = self.epoch.arm().unwrap();
                    drop(gate);
                    let mut lock = self.publication.lock().unwrap();
                    while !self.epoch.changed(token) {
                        lock = self.bell.wait(lock).unwrap();
                    }
                }
                Action::Retire => {
                    self.epoch.retire();
                    return 0;
                }
            }
        }
    }

    fn cell(&self, slot: u64) -> &UnsafeCell<Option<u8>> {
        assert!(slot > 0 && slot % 2 == 0);
        &self.values[slot as usize / 2 - 1]
    }

    fn send(&self, x: u8) -> Result<(), u8> {
        let slot = self.act(RESERVE, 1);
        if slot == 0 {
            return Err(x);
        }
        self.cell(slot)
            .with_mut(|p| assert!(unsafe { (*p).replace(x) }.is_none()));
        if self.act(PUBLISH, slot) == 0 {
            return Err(self
                .cell(slot)
                .with_mut(|p| unsafe { (*p).take().unwrap() }));
        }
        Ok(())
    }

    fn receive(&self) -> Option<u8> {
        let slot = self.act(RECEIVE, 1);
        if slot == 0 {
            return None;
        }
        let value = self
            .cell(slot)
            .with_mut(|p| unsafe { (*p).take().unwrap() });
        self.act(RELEASE, slot);
        Some(value)
    }

    fn close_reader(&self) -> Vec<u8> {
        self.act(CLOSE, 0);
        let mut detached = vec![];
        loop {
            let slot = self.act(DRAIN, 0);
            if slot == 0 {
                break;
            }
            detached.extend(self.cell(slot).with_mut(|p| unsafe { (*p).take() }));
        }
        self.act(DROP_READER, 0);
        detached
    }

    fn close_writer(&self) {
        self.act(DROP_WRITER, 0);
    }
}

#[test]
fn one_sender_fifo_and_close_during_sleep() {
    // Repeated condition-variable waits explode the unbounded search.
    // The separate close and cancelled-writer models have no such bound.
    let mut model = loom::model::Builder::new();
    if std::env::var_os("WITCHY_LOOM_FULL").is_none() {
        model.preemption_bound = Some(2);
    }
    model.check(|| {
        let port = Arc::new(Port::new());
        let sender = port.clone();
        let post = thread::spawn(move || {
            sender.send(1).unwrap();
            sender.send(2).unwrap();
            sender.close_writer();
        });
        assert_eq!(port.receive(), Some(1));
        assert_eq!(port.receive(), Some(2));
        assert_eq!(port.receive(), None);
        post.join().unwrap();
    });
}

#[test]
fn closing_a_full_queue_returns_or_disposes_every_value_once() {
    loom::model(|| {
        let port = Arc::new(Port::new());
        let sender = port.clone();
        let post = thread::spawn(move || {
            let mut returned = Vec::new();
            for n in 1..=2 {
                if let Err(x) = sender.send(n) {
                    returned.push(x);
                }
            }
            sender.close_writer();
            returned
        });
        let pending = port.close_reader();
        let mut disposed = post.join().unwrap();
        disposed.extend(pending);
        disposed.sort();
        assert_eq!(disposed, vec![1, 2]);
    });
}

#[test]
fn cancelling_one_writer_never_consumes_another_writers_wake() {
    loom::model(|| {
        let port = Arc::new(Port::new());
        port.send(0).unwrap();
        // Two registered writers can hold the same epoch. The first is
        // cancelled while the receiver opens space. It takes no permit.
        let first = port.epoch.arm().unwrap();
        let writer = port.clone();
        let post = thread::spawn(move || writer.send(2).unwrap());
        assert_eq!(port.receive(), Some(0));
        assert!(port.epoch.changed(first));
        assert_eq!(port.receive(), Some(2));
        post.join().unwrap();
    });
}

#[test]
fn a_freed_gate_cannot_rearm_a_stale_token() {
    loom::model(|| {
        let port = Port::new();
        let first = port.epoch.arm().unwrap();
        port.epoch.retire();
        assert!(port.epoch.vacant());
        port.epoch.open(9);
        let next = port.epoch.arm().unwrap();
        assert_ne!(first, next);
        assert!(port.epoch.changed(first));
        assert!(!port.epoch.changed(next));
        // The last generation cannot roll into the waiter class.
        port.epoch.value.store(END - 2, atomic::Ordering::Relaxed);
        assert!(port.epoch.publish());
        assert!(port.epoch.arm().is_none());
        port.epoch.retire();
        assert!(!port.epoch.vacant());
    });
}

#[test]
fn a_publisher_cannot_be_mistaken_for_an_idle_system() {
    use atomic::{AtomicUsize, Ordering};
    // A job is counted under the registry lock. A dedicated thread
    // owns a separate count from before launch through final publish.
    for dedicated in [false, true] {
        loom::model(move || {
            let port = Arc::new(Port::new());
            let token = port.epoch.arm().unwrap();
            let external = Arc::new(AtomicUsize::new(usize::from(dedicated)));
            let jobs = Arc::new(Mutex::new(usize::from(!dedicated)));
            let publisher = {
                let port = port.clone();
                let external = external.clone();
                let jobs = jobs.clone();
                thread::spawn(move || {
                    port.send(23).unwrap();
                    if dedicated {
                        external.fetch_sub(1, Ordering::AcqRel);
                    } else {
                        *jobs.lock().unwrap() = 0;
                    }
                })
            };
            {
                let guard = jobs.lock().unwrap();
                assert!(
                    !Sleepers::EMPTY.alone(*guard, &external, false) || port.epoch.changed(token)
                );
            }
            publisher.join().unwrap();
            assert_eq!(port.receive(), Some(23));
            let fresh = port.epoch.arm().unwrap();
            assert!(Sleepers::EMPTY.alone(*jobs.lock().unwrap(), &external, false));
            assert!(!port.epoch.changed(fresh));
        });
    }
}

#[test]
fn joining_and_finishing_remove_exactly_one_source() {
    use atomic::{AtomicUsize, Ordering};
    loom::model(|| {
        // We have a joiner and two extra threads. One of the latter
        // must still be counted, regardless of the order of departure.
        let external = Arc::new(AtomicUsize::new(2));
        let removed = Arc::new(AtomicBool::new(false));
        let finish = {
            let external = external.clone();
            let removed = removed.clone();
            thread::spawn(move || channel_epoch::depart(&removed, &external))
        };
        let join = channel_epoch::depart(&removed, &external);
        assert_ne!(finish.join().unwrap(), join);
        assert_eq!(external.load(Ordering::Acquire), 1);
        let mut sleepers = Sleepers::EMPTY;
        assert!(!sleepers.alone(0, &external, false));
        let parked = sleepers.park(false);
        assert!(sleepers.alone(0, &external, false));
        sleepers.resume(parked, false);
        assert!(!sleepers.alone(0, &external, false));
    });
}

#[test]
fn a_wake_in_flight_prevents_a_false_stall() {
    use atomic::{AtomicUsize, Ordering};
    loom::model(|| {
        let external = Arc::new(AtomicUsize::new(1));
        let mut sleepers = Sleepers::EMPTY;
        let round = sleepers.park(false);
        let registry = Arc::new(Mutex::new(sleepers));
        let publisher = {
            let external = external.clone();
            let registry = registry.clone();
            thread::spawn(move || {
                // A worker posts a wake to the sleeping runtime, then
                // exits. The scheduler might not have run again yet.
                let mut guard = registry.lock().unwrap();
                guard.notify();
                external.fetch_sub(1, Ordering::AcqRel);
            })
        };
        {
            let mut guard = registry.lock().unwrap();
            // The caller, one extra thread and the paused job. Before
            // publication one source is awake, afterwards the job is.
            assert!(!guard.alone(1, &external, false));
            guard.resume(round, false);
        }
        publisher.join().unwrap();
        let mut guard = registry.lock().unwrap();
        assert!(!guard.alone(1, &external, false));
        let clock = guard.park(true);
        assert!(!guard.alone(1, &external, false));
        assert!(guard.alone(1, &external, true));
        guard.resume(clock, true);
        assert!(!guard.alone(1, &external, true));
    });
}

#[test]
fn a_reserved_box_is_private_until_publish_even_during_close() {
    loom::model(|| {
        let port = Arc::new(Port::with_capacity(2));
        port.act(SHARE, 0);
        let first = port.act(RESERVE, 1);
        let writer = port.clone();
        let post = thread::spawn(move || {
            writer
                .cell(first)
                .with_mut(|p| assert!(unsafe { (*p).replace(1) }.is_none()));
            let back = if writer.act(PUBLISH, first) == 0 {
                writer.cell(first).with_mut(|p| unsafe { (*p).take() })
            } else {
                None
            };
            writer.close_writer();
            back
        });
        port.send(2).unwrap();
        port.close_writer();
        let mut discarded = port.close_reader();
        discarded.extend(post.join().unwrap());
        discarded.sort();
        assert_eq!(discarded, vec![1, 2]);
        assert!(port.epoch.vacant());
    });
}

#[test]
fn a_queue_cannot_wake_its_own_blocked_workers() {
    use atomic::AtomicUsize;
    use channel_epoch::Unfinished;

    for width in [1, 2] {
        loom::model(move || {
            let external = AtomicUsize::new(0);
            let mut jobs = Unfinished::EMPTY;
            let producers = jobs.publish(width);
            let shared = Arc::new(Mutex::new((jobs, producers)));
            // One worker is blocked. A second job is queued, then the
            // blocked job finishes before or after the check for a stall.
            let pool = shared.clone();
            let submit = thread::spawn(move || {
                let mut guard = pool.lock().unwrap();
                guard.1 += guard.0.publish(width);
                guard.1
            });
            let submitted = submit.join().unwrap();
            let mut sleepers = Sleepers::EMPTY;
            let parked = sleepers.park(false);
            assert_eq!(sleepers.alone(submitted, &external, false), width == 1);
            let pool = shared.clone();
            let done = thread::spawn(move || {
                let mut guard = pool.lock().unwrap();
                guard.1 -= guard.0.finish(width);
            });
            sleepers.resume(parked, false);
            assert!(!sleepers.alone(shared.lock().unwrap().1, &external, false));
            done.join().unwrap();
            let mut guard = shared.lock().unwrap();
            assert_eq!(guard.1, 1);
            guard.1 -= guard.0.finish(width);
            assert!(sleepers.alone(guard.1, &external, false));
        });
    }
}
