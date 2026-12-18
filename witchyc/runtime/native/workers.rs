//! Bounded native teams. The registry mutex orders publication, completion,
//! collection and reuse. It is never held through user code, allocation,
//! thread creation or join. Workers need no heap or consumer to publish.
//!
//! A team has one owner. Only the checked library can submit or collect.
//! Poll entries are ordinary integers and are *never* used as pointers.

#[cfg(target_os = "linux")]
use super::super::sys;
use super::super::sys::Timespec;
use super::{
    Entry, Lock, Opaque, first_thread, free, launch, locked, malloc, pthread_join,
    pthread_mutex_destroy, pthread_mutex_init, pthread_mutex_lock, pthread_mutex_unlock, trap,
};
use core::{
    cell::UnsafeCell,
    ffi::{c_int, c_void},
    hint::spin_loop,
    mem::MaybeUninit,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

#[path = "run_queue.rs"]
mod run_queue;
use run_queue::{Item, Lane};

use core::sync::atomic;
#[path = "channel_epoch.rs"]
mod channel_epoch;
#[path = "channel_slots.rs"]
mod channel_slots;
#[path = "channel_gate.rs"]
mod channel_gate;

const WIDTH: usize = 32;
const TEAMS: usize = 32;
const SLOTS: usize = 1024;
// A worker can exchange two runnable steps without borrowing Registry.
// Lane storage is reused only after the last worker in its team is joined.
static LANES: [[Lane; WIDTH]; TEAMS] = [const { [const { Lane {
    head: atomic::AtomicUsize::new(0),
    tail: atomic::AtomicUsize::new(0),
    len: atomic::AtomicUsize::new(0),
} }; WIDTH] }; TEAMS];
static LINKS: [atomic::AtomicUsize; SLOTS] = [const { atomic::AtomicUsize::new(0) }; SLOTS];
const BYTES: usize = 64 << 20;
// After timers and below intrusive waiter addresses. All tickets are odd,
// so a join can distinguish them from a standalone thread's heap block.
const FIRST: u64 = 1 << 49;
const END: u64 = 1 << 50;

#[cfg(target_os = "macos")]
type Key = usize;
#[cfg(target_os = "linux")]
type Key = u32;

unsafe extern "C" {
    fn pthread_mutex_trylock(mutex: *mut c_void) -> c_int;
    fn pthread_cond_init(condition: *mut c_void, attributes: *const c_void) -> c_int;
    fn pthread_cond_wait(condition: *mut c_void, mutex: *mut c_void) -> c_int;
    fn pthread_cond_destroy(condition: *mut c_void) -> c_int;
    #[cfg(target_os = "macos")]
    fn pthread_cond_timedwait_relative_np(
        condition: *mut c_void,
        mutex: *mut c_void,
        duration: *const Timespec,
    ) -> c_int;
    #[cfg(target_os = "linux")]
    fn pthread_cond_timedwait(
        condition: *mut c_void,
        mutex: *mut c_void,
        until: *const Timespec,
    ) -> c_int;
    #[cfg(target_os = "linux")]
    fn pthread_condattr_init(attributes: *mut c_void) -> c_int;
    #[cfg(target_os = "linux")]
    fn pthread_condattr_setclock(attributes: *mut c_void, clock: c_int) -> c_int;
    #[cfg(target_os = "linux")]
    fn pthread_condattr_destroy(attributes: *mut c_void) -> c_int;
    fn pthread_cond_signal(condition: *mut c_void) -> c_int;
    fn pthread_cond_broadcast(condition: *mut c_void) -> c_int;
    fn pthread_key_create(
        key: *mut Key,
        destructor: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_int;
    fn pthread_getspecific(key: Key) -> *mut c_void;
    fn pthread_setspecific(key: Key, value: *const c_void) -> c_int;
}

// Every submission, completion and collection touches this mutex. Keep
// it on a separate cache line from the state read before taking the lock.
fn registry_mutex() -> *mut c_void {
    #[repr(align(128))]
    struct Aligned {
        lock: Lock,
    }
    static MUTEX: Aligned = Aligned {
        lock: Lock(UnsafeCell::new(Opaque([0; 8]))),
    };
    MUTEX.lock.0.get().cast()
}

// A worker may only take jobs from its own team. Give each registry slot
// a stable wait address. Slot reuse follows the last pthread_join.
static WORK: [Lock; TEAMS] = [const { Lock(UnsafeCell::new(Opaque([0; 8]))) }; TEAMS];
static DONE: Lock = Lock(UnsafeCell::new(Opaque([0; 8])));
static READY: AtomicBool = AtomicBool::new(false);
static mut KEY: Key = 0;
static mut FAILED: bool = false;

#[cfg(target_os = "linux")]
const MONOTONIC: c_int = 1;

// Scheduler poll timeouts measure an interval. A wall clock adjustment
// must not turn a short mixed socket/worker wait into a long stall.
unsafe fn init_completion() -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        pthread_cond_init(DONE.0.get().cast(), ptr::null()) == 0
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let mut attr = Opaque([0; 8]);
        let a = (&raw mut attr).cast::<c_void>();
        if pthread_condattr_init(a) != 0 {
            return false;
        }
        let ok = pthread_condattr_setclock(a, MONOTONIC) == 0
            && pthread_cond_init(DONE.0.get().cast(), a) == 0;
        pthread_condattr_destroy(a);
        ok
    }
}

unsafe fn init_registry() -> bool {
    // No participant can observe a partly initialized registry. Unwind
    // initialized resources in reverse order on a failed first launch.
    unsafe {
        if pthread_mutex_init(registry_mutex(), ptr::null()) != 0 {
            return false;
        }
        let mut count = 0;
        for event in &WORK {
            if pthread_cond_init(event.0.get().cast(), ptr::null()) != 0 {
                break;
            }
            count += 1;
        }
        if count == TEAMS && init_completion() {
            if pthread_key_create(&raw mut KEY, None) == 0 {
                return true;
            }
            pthread_cond_destroy(DONE.0.get().cast());
        }
        for event in WORK[..count].iter().rev() {
            pthread_cond_destroy(event.0.get().cast());
        }
        pthread_mutex_destroy(registry_mutex());
        false
    }
}

fn initialize() -> bool {
    first_thread() && ensure_registry()
}

// A channel may be created before any thread starts. The sole caller
// initializes the registry in that case. After the first launch the
// runtime mutex serializes initialization, as for a worker pool.
fn ensure_registry() -> bool {
    locked(|| unsafe {
        if READY.load(Ordering::Acquire) {
            return true;
        }
        if FAILED {
            return false;
        }
        if !init_registry() {
            FAILED = true;
            return false;
        }
        // Keep the registry in zero-filled storage in the executable.
        let registry = &mut *SHARED.0.get();
        registry.next_team = 1;
        registry.next_ticket = FIRST + 1;
        READY.store(true, Ordering::Release);
        true
    })
}

// The worker owns this stack cell. No other thread uses its address.
// Inline work never inherits the enclosing worker's cancellation request.
struct Local {
    slot: usize,
    nested: usize,
}

fn local() -> *mut Local {
    if READY.load(Ordering::Acquire) {
        unsafe { pthread_getspecific(KEY).cast() }
    } else {
        ptr::null_mut()
    }
}

pub(crate) fn enter_inline() {
    if let Some(state) = unsafe { local().as_mut() } {
        state.nested += 1;
    }
}

pub(crate) fn leave_inline() {
    if let Some(state) = unsafe { local().as_mut() } {
        state.nested -= 1;
    }
}

static STOP: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_cancelled() -> u64 {
    let Some(state) = (unsafe { local().as_ref() }) else {
        return 0;
    };
    u64::from(state.nested == 0 && STOP[state.slot].load(Ordering::Acquire))
}

#[derive(Clone, Copy)]
struct Team {
    id: u64,
    threads: [usize; WIDTH],
    width: usize,
    limit: usize,
    budget: usize,
    started: usize,
    active: u64,
    closing: bool,
    outstanding: usize,
    unfinished: channel_epoch::Unfinished,
    bytes: usize,
    queued: usize,
    peak_bytes: usize,
    peak_queued: usize,
    submitted: u64,
    steals: u64,
}

impl Team {
    const EMPTY: Self = Self {
        id: 0,
        threads: [0; WIDTH],
        width: 0,
        limit: 0,
        budget: 0,
        started: 0,
        active: 0,
        closing: false,
        outstanding: 0,
        unfinished: channel_epoch::Unfinished::EMPTY,
        bytes: 0,
        queued: 0,
        peak_bytes: 0,
        peak_queued: 0,
        submitted: 0,
        steals: 0,
    };
}

#[derive(Clone, Copy)]
enum Work {
    Call(Entry),
    Step,
}

#[derive(Clone, Copy)]
struct Job {
    runner: usize,
    ticket: u64,
    team: u64,
    entry: Option<Work>,
    data: *mut u8,
    charge: usize,
    result: usize,
    ready: bool,
}

impl Job {
    const EMPTY: Self = Self {
        runner: 0,
        ticket: 0,
        team: 0,
        entry: None,
        data: ptr::null_mut(),
        charge: 0,
        result: 0,
        ready: false,
    };
}

// Only mixed socket/worker waits need a kernel wake. The driver owns
// the descriptor until it removes the subscription under the registry mutex. A
// notification coalesces and never waits for the reader.
#[derive(Clone, Copy)]
pub(crate) struct Wake {
    pub(crate) fd: c_int,
    pub(crate) signal: fn(c_int),
}

struct Registry {
    wakes: [Option<Wake>; SLOTS],
    waiting: usize,
    waiting_for_done: bool,
    teams: [Team; TEAMS],
    jobs: [Job; SLOTS],
    threads: usize,
    bytes: usize,
    next_team: u64,
    next_ticket: u64,
    next_gate: usize,
    producers: usize,
    sleepers: channel_epoch::Sleepers,
}

fn slot(ticket: u64) -> usize {
    (ticket as usize / 2) % SLOTS
}

fn team_index(id: u64) -> usize {
    id as usize % TEAMS
}

impl Registry {
    const EMPTY: Self = Self {
        wakes: [None; SLOTS],
        waiting: 0,
        waiting_for_done: false,
        teams: [Team::EMPTY; TEAMS],
        jobs: [Job::EMPTY; SLOTS],
        threads: 0,
        bytes: 0,
        next_team: 0,
        next_ticket: 0,
        next_gate: 0,
        producers: 0,
        sleepers: channel_epoch::Sleepers::EMPTY,
    };

    fn team(&mut self, id: u64) -> &mut Team {
        let team = &mut self.teams[team_index(id)];
        if id == 0 || team.id != id {
            trap()
        }
        team
    }

    fn reserve_team(&mut self, width: usize, limit: usize, budget: usize) -> Option<u64> {
        if width > WIDTH - self.threads {
            return None;
        }
        for _ in 0..TEAMS {
            let id = self.next_team;
            self.next_team = id.checked_add(1)?;
            let team = &mut self.teams[team_index(id)];
            if team.id == 0 {
                *team = Team {
                    id,
                    width,
                    limit,
                    budget,
                    ..Team::EMPTY
                };
                self.threads += width;
                return Some(id);
            }
        }
        None
    }

    fn reserve(&mut self, id: u64, charge: usize, result: usize) -> Option<u64> {
        if charge > BYTES - self.bytes {
            return None;
        }
        let team = self.team(id);
        if team.closing || team.outstanding == team.limit || charge > team.budget - team.bytes {
            return None;
        }
        for _ in 0..SLOTS {
            let ticket = self.next_ticket;
            if ticket >= END {
                return None;
            }
            self.next_ticket += 2;
            let job = &mut self.jobs[slot(ticket)];
            if job.ticket != 0 {
                continue;
            }
            *job = Job {
                ticket,
                team: id,
                charge,
                result,
                ..Job::EMPTY
            };
            self.bytes += charge;
            let team = self.team(id);
            team.bytes += charge;
            team.outstanding += 1;
            return Some(ticket);
        }
        None
    }

    fn release(&mut self, ticket: u64) {
        let job = core::mem::replace(&mut self.jobs[slot(ticket)], Job::EMPTY);
        if job.ticket != ticket || ticket == 0 {
            trap()
        }
        self.bytes -= job.charge;
        let team = self.team(job.team);
        team.bytes -= job.charge;
        team.outstanding -= 1;
    }

    fn publish(&mut self, ticket: u64, entry: Work, data: *mut u8, home: usize) {
        let index = slot(ticket);
        let job = &mut self.jobs[index];
        if job.ticket != ticket || job.entry.is_some() {
            trap()
        }
        job.entry = Some(entry);
        job.data = data;
        STOP[index].store(false, Ordering::Release);
        let id = job.team;
        let team = self.team(id);
        let home = if home < team.width {
            home
        } else {
            let n = team.submitted as usize;
            // Change the first lane each round so tasks with the same
            // position in every batch do not all start on one worker.
            let offset = match entry {
                Work::Step => n / team.width,
                Work::Call(_) => 0,
            };
            n.wrapping_add(offset) % team.width
        };
        team.submitted += 1;
        team.peak_bytes = team.peak_bytes.max(team.bytes);
        self.producers += team.unfinished.publish(team.width);
        self.enqueue(id, Item::new(index), home);
        // Only an empty queue can leave the team asleep. Signal once
        // on transition to nonempty. The worker passes on the wake if
        // the queue still has work for another worker.
        if self.team(id).queued == 1 {
            signal_work(id);
        }
    }

    fn enqueue(&mut self, id: u64, item: Item, home: usize) {
        let team = self.team(id);
        team.queued += 1;
        team.peak_queued = team.peak_queued.max(team.queued);
        LANES[team_index(id)][home].push(&LINKS, item);
    }

    fn pop(&mut self, id: u64, worker: usize, peer: Option<usize>) -> Option<Item> {
        let team = &mut self.teams[team_index(id)];
        if team.id != id || worker >= team.width {
            trap()
        }
        if team.queued == 0 {
            return None;
        }
        let lanes = &LANES[team_index(id)][..team.width];
        let (item, stolen) = peer
            .and_then(|index| lanes[index].take_one(&LINKS))
            .map(|item| (item, 1))
            .or_else(|| run_queue::take(lanes, &LINKS, worker, team.steals))
            .unwrap_or_else(|| trap());
        team.active |= 1 << worker;
        team.steals += stolen as u64;
        team.queued -= 1;
        Some(item)
    }

    fn job(&self, ticket: u64) -> &Job {
        let job = &self.jobs[slot(ticket)];
        if job.ticket != ticket || ticket == 0 {
            trap()
        }
        job
    }
}

// Short transfers can use their ticket slot without allocating. Keep
// these bytes outside the registry so a worker can own the contents
// while other threads have exclusive access to the queue metadata.
const INLINE_BYTES: usize = 64;
#[repr(align(16))]
struct Packet(UnsafeCell<MaybeUninit<[u8; INLINE_BYTES]>>);
// SAFETY: reservation gives a single submitter the slot, publication
// transfers it to one worker, and completion passes it to one collector.
// The registry mutex orders publication, completion and reuse. A lane's
// release and acquire order any intervening transfers between workers.
unsafe impl Sync for Packet {}
static PACKETS: [Packet; SLOTS] = [const { Packet(UnsafeCell::new(MaybeUninit::uninit())) }; SLOTS];

fn packet(ticket: u64) -> *mut u8 {
    PACKETS[slot(ticket)].0.get().cast()
}

struct Shared(UnsafeCell<Registry>);
// SAFETY: Guard owns the registry mutex. No reference into the registry
// survives a wait. Only the current job accesses its data until publication
// of completion, and only the unique joiner touches it afterwards.
unsafe impl Sync for Shared {}
static SHARED: Shared = Shared(UnsafeCell::new(Registry::EMPTY));

struct Guard;
impl Guard {
    fn acquire() -> Self {
        if !READY.load(Ordering::Acquire) {
            trap();
        }
        // A short job often ends while the submitter is still publishing
        // the next one. Limit retries before joining the blocking wait.
        const EBUSY: c_int = 16;
        let mutex = registry_mutex();
        for _ in 0..6 {
            match unsafe { pthread_mutex_trylock(mutex) } {
                0 => return Self,
                EBUSY => spin_loop(),
                _ => trap(),
            }
        }
        if unsafe { pthread_mutex_lock(mutex) } != 0 {
            trap();
        }
        Self
    }

    fn registry(&mut self) -> &mut Registry {
        unsafe { &mut *SHARED.0.get() }
    }

    fn wait(&mut self, event: &Lock) {
        if unsafe { pthread_cond_wait(event.0.get().cast(), registry_mutex()) } != 0 {
            trap();
        }
    }

    // Register immediately before the atomic unlock-and-wait. If the
    // last caller must wait for a job, let a channel waiter (possibly
    // that job itself) detect the stall. No event has been published.
    fn park(&mut self, clock: bool) -> u64 {
        if alone(self.registry(), true) {
            self.wake(&DONE);
        }
        self.registry().sleepers.park(clock)
    }

    fn wake(&self, event: &Lock) {
        if unsafe { pthread_cond_broadcast(event.0.get().cast()) } != 0 {
            trap();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if unsafe { pthread_mutex_unlock(registry_mutex()) } != 0 {
            trap();
        }
    }
}

// One cooperative task may take several turns on a ticket. A rotation
// trades its packet for another paused task's packet, so the final slot
// can differ from the one the registry gave us.
enum Outcome {
    Complete(usize),
    Requeue(usize),
    CheckPeers(usize),
}

// SAFETY: the caller has just removed this job from the queue. No other
// worker may use its packet until rotation or publication of completion.
unsafe fn run(
    job: Job,
    mut item: Item,
    queue: &Lane,
    peers: &[Lane],
    budget: &mut u64,
) -> Outcome {
    let work = job.entry.unwrap_or_else(|| trap());
    loop {
        let index = item.index();
        // The scheduler will deliver cancellation at the saved pause.
        // A first step still has to run to a pause or completion.
        if item.again() && STOP[index].load(Ordering::Acquire) {
            return Outcome::Complete(index);
        }
        let mut context = Local { slot: index, nested: 0 };
        let yielded = unsafe {
            if pthread_setspecific(KEY, (&raw mut context).cast()) != 0 {
                trap()
            }
            let yielded = match work {
                Work::Call(entry) => {
                    entry(job.data.cast(), job.data);
                    false
                }
                Work::Step => super::super::tasks::step_job(PACKETS[index].0.get().cast()),
            };
            if pthread_setspecific(KEY, ptr::null()) != 0 {
                trap()
            }
            yielded
        };
        if !yielded || STOP[index].load(Ordering::Acquire) {
            return Outcome::Complete(index);
        }
        *budget -= 1;
        if *budget == 0 {
            return Outcome::Requeue(index);
        }
        let Some(next) = queue.rotate(&LINKS, index) else {
            return Outcome::Requeue(index);
        };
        // An empty FIFO would resume the same task immediately. Give
        // a queued job on another lane a chance to run first.
        if next == index && peers.iter().any(Lane::has_work) {
            return Outcome::CheckPeers(index);
        }
        item = Item::yielded(next);
    }
}

fn signal_work(id: u64) {
    if unsafe { pthread_cond_signal(WORK[team_index(id)].0.get().cast()) } != 0 {
        trap()
    }
}

extern "C" fn worker(argument: *mut c_void) -> *mut c_void {
    let id = argument as u64;
    let event = &WORK[team_index(id)];
    let mut guard = Guard::acquire();
    let team = guard.registry().team(id);
    let lane = team.started;
    let width = team.width;
    team.started += 1;
    let lanes = &LANES[team_index(id)][..width];
    let queue = &lanes[lane];
    // Continuous yields must not hide work behind a blocked peer. Visit
    // the lanes in turn even if this worker's own FIFO never empties.
    const BATCH: u64 = 64;
    // Allow a few earlier checks when a FIFO empties. Bound these so
    // workers cannot keep passing a single spare job back and forth.
    const EARLY_CHECKS: usize = 4;
    let mut checks = EARLY_CHECKS;
    let mut budget = BATCH;
    let mut distance = 0;
    let mut prepared = None;
    loop {
        let mut peer = None;
        if budget == 0 {
            budget = BATCH;
            checks = EARLY_CHECKS;
            if width > 1 {
                distance = distance % (width - 1) + 1;
                peer = Some((lane + distance) % width);
            }
        }
        let item = loop {
            if let Some(item) = prepared.take() {
                break item;
            }
            if let Some(item) = guard.registry().pop(id, lane, peer.take()) {
                break item;
            }
            if guard.registry().team(id).closing {
                return ptr::null_mut();
            }
            guard.wait(event);
            // We are about to take one job under the same lock. Wake
            // another worker before running any possibly blocking call.
            if guard.registry().team(id).queued > 1 {
                signal_work(id);
            }
        };
        let job = guard.registry().jobs[item.index()];
        let peers: &[Lane] = if checks == 0 { &[] } else { lanes };
        drop(guard);
        let before = budget;
        // SAFETY: pop transferred exclusive ownership from this team's FIFO.
        let outcome = unsafe { run(job, item, queue, peers, &mut budget) };
        guard = Guard::acquire();
        let registry = guard.registry();
        if budget != before {
            registry.team(id).submitted += before - budget;
        }
        match outcome {
            Outcome::Requeue(index) | Outcome::CheckPeers(index) => {
                if matches!(outcome, Outcome::CheckPeers(_)) && !queue.has_work() {
                    checks -= 1;
                    // Take other work first. The next iteration starts
                    // under this same guard, with the chosen job in hand.
                    prepared = registry.pop(id, lane, None);
                }
                // Retain the ticket, charge, cancellation bit and producer.
                registry.enqueue(id, Item::yielded(index), lane);
            }
            Outcome::Complete(index) => {
                registry.jobs[index].runner = lane;
                registry.jobs[index].ready = true;
                let team = registry.team(id);
                registry.producers -= team.unfinished.finish(team.width);
                notify(&mut guard);
            }
        }
    }
}

fn notify(guard: &mut Guard) {
    let registry = guard.registry();
    if !registry.waiting_for_done && registry.waiting == 0 {
        return;
    }
    registry.sleepers.notify();
    for wake in registry.wakes[..registry.waiting].iter().flatten() {
        (wake.signal)(wake.fd);
    }
    // The registry mutex orders each wait with this broadcast. Timeouts
    // can leave the flag set for one unnecessary broadcast.
    if core::mem::take(&mut registry.waiting_for_done) {
        guard.wake(&DONE);
    }
}

pub(super) fn depart(removed: &AtomicBool) {
    if channel_epoch::depart(removed, &super::DEDICATED) && READY.load(Ordering::Acquire) {
        notify(&mut Guard::acquire());
    }
}

fn alone(registry: &Registry, clock: bool) -> bool {
    registry.sleepers.alone(registry.producers, &super::DEDICATED, clock)
}

// Only the owner can close a team. Partial creation rolls back precisely
// the threads already running. Normal closure follows the last collection.
fn close(id: u64, threads: &[usize]) {
    {
        let mut guard = Guard::acquire();
        let team = guard.registry().team(id);
        if team.outstanding != 0 || team.closing {
            trap()
        }
        team.closing = true;
        guard.wake(&WORK[team_index(id)]);
    }
    for thread in threads {
        if unsafe { pthread_join(*thread, ptr::null_mut()) } != 0 {
            trap()
        }
    }
    let mut guard = Guard::acquire();
    let registry = guard.registry();
    let team = core::mem::replace(registry.team(id), Team::EMPTY);
    registry.threads -= team.width;
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_pool(allocator: u64, width: usize, limit: usize, budget: usize) -> u64 {
    if allocator != 2 {
        trap()
    }
    if !(1..=WIDTH).contains(&width)
        || !(1..=SLOTS).contains(&limit)
        || !(1..=BYTES).contains(&budget)
        || !local().is_null()
        || !initialize()
    {
        return 0;
    }
    start_team(width, limit, budget, |slot, id| unsafe {
        launch(slot, worker, id as *mut c_void)
    })
}

fn start_team(
    width: usize,
    limit: usize,
    budget: usize,
    mut start: impl FnMut(&mut usize, u64) -> bool,
) -> u64 {
    let Some(id) = Guard::acquire()
        .registry()
        .reserve_team(width, limit, budget)
    else {
        return 0;
    };
    let mut threads = [0; WIDTH];
    for i in 0..width {
        if !start(&mut threads[i], id) {
            close(id, &threads[..i]);
            return 0;
        }
    }
    Guard::acquire().registry().team(id).threads = threads;
    id
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_close(id: u64) {
    if id == 0 {
        return;
    }
    let team = *Guard::acquire().registry().team(id);
    close(id, &team.threads[..team.width]);
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_stat(id: u64, field: u64) -> u64 {
    if id == 0 {
        return 0;
    }
    let mut guard = Guard::acquire();
    let team = guard.registry().team(id);
    match field {
        0 => team.width as u64,
        1 => team.outstanding as u64,
        2 => team.bytes as u64,
        3 => team.peak_bytes as u64,
        4 => team.peak_queued as u64,
        5 => team.submitted,
        6 => team.steals,
        7 => team.active.count_ones() as u64,
        _ => trap(),
    }
}

/// # Safety
/// The checked library owns the team. The entry reads the supplied lanes
/// before writing at most result bytes. Its result type follows the handle.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_worker_submit(
    id: u64,
    entry: Option<Entry>,
    input: *const u64,
    lanes: usize,
    result: usize,
    retained: usize,
) -> u64 {
    if id == 0 || !local().is_null() {
        return 0;
    }
    let Some(entry) = entry else { trap() };
    if lanes != 0 && input.is_null() {
        trap()
    }
    let Some(bytes) = lanes.checked_mul(8).map(|n| n.max(result).max(1)) else {
        trap()
    };
    let Some(charge) = bytes.checked_add(retained) else {
        return 0;
    };
    let mut guard = Guard::acquire();
    let Some(ticket) = guard.registry().reserve(id, charge, result) else {
        return 0;
    };
    let copy = |data: *mut u8| {
        if lanes != 0 {
            unsafe { ptr::copy_nonoverlapping(input, data.cast(), lanes) };
        }
    };
    let data = if bytes <= INLINE_BYTES {
        let data = packet(ticket);
        copy(data);
        data
    } else {
        drop(guard);
        let data = unsafe { malloc(bytes) }.cast::<u8>();
        if data.is_null() {
            Guard::acquire().registry().release(ticket);
            return 0;
        }
        copy(data);
        guard = Guard::acquire();
        data
    };
    guard.registry().publish(ticket, Work::Call(entry), data, WIDTH);
    ticket
}

// Stack steps have a two-word input and publish no output bytes. Their
// result stays on the original task, protected by the same mutex handoff.
pub(crate) unsafe fn publish_step(team: u64, input: [u64; 2], home: usize) -> u64 {
    let mut guard = Guard::acquire();
    let Some(ticket) = guard.registry().reserve(team, 16, 0) else {
        return 0;
    };
    let data = packet(ticket);
    unsafe { ptr::copy_nonoverlapping(input.as_ptr(), data.cast(), 2) };
    guard.registry().publish(ticket, Work::Step, data, home);
    ticket
}

pub(crate) fn take_step(ticket: u64, cancel: bool) -> Option<usize> {
    let mut guard = Guard::acquire();
    let registry = guard.registry();
    let job = registry.job(ticket);
    if !job.ready {
        if cancel {
            STOP[slot(ticket)].store(true, Ordering::Release);
        }
        return None;
    }
    let home = job.runner;
    registry.release(ticket);
    Some(home)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_cancel(ticket: u64) {
    let mut guard = Guard::acquire();
    if !guard.registry().job(ticket).ready {
        STOP[slot(ticket)].store(true, Ordering::Release);
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_ready(ticket: u64) -> u64 {
    u64::from(Guard::acquire().registry().job(ticket).ready)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_worker_token(ticket: u64) -> u64 {
    Guard::acquire().registry().job(ticket);
    (ticket << 8) | 1
}

/// # Safety
/// The library owns this unique ticket. Output storage is sized for
/// the original result type. Waiting never prevents a worker publishing.
pub(super) unsafe fn collect(ticket: u64, out: *mut u8, result: usize) {
    let mut guard = Guard::acquire();
    while !guard.registry().job(ticket).ready {
        let round = guard.park(false);
        guard.registry().waiting_for_done = true;
        guard.wait(&DONE);
        guard.registry().sleepers.resume(round, false);
    }
    let job = guard.registry().job(ticket);
    if job.result != result || (result != 0 && out.is_null()) {
        trap()
    }
    let data = job.data;
    let copy = || {
        if result != 0 {
            unsafe { ptr::copy_nonoverlapping(data, out, result) };
        }
    };
    if data == packet(ticket) {
        copy();
        guard.registry().release(ticket);
    } else {
        drop(guard);
        copy();
        unsafe { free(data.cast()) };
        Guard::acquire().registry().release(ticket);
    }
}

pub(crate) fn is_event(handle: u64) -> bool {
    (FIRST..END).contains(&handle)
}

pub(crate) fn is_ticket(handle: u64) -> bool {
    is_event(handle) && handle & 1 != 0
}

pub(crate) fn channel_ready(token: u64) -> bool {
    let epoch = token >> 8;
    token & 255 == 1 && is_event(epoch) && epoch & 1 == 0 && channel_gate::changed(epoch)
}

/// Polling an unknown or collected generation reports closed. A matching
/// token reveals only readiness and carries no right to collect a result.
pub(crate) fn flags(ticket: u64) -> u64 {
    if !READY.load(Ordering::Acquire) {
        return 16;
    }
    if ticket & 1 == 0 {
        return if channel_gate::changed(ticket) { 4 } else { 0 };
    }
    let mut guard = Guard::acquire();
    let job = &guard.registry().jobs[slot(ticket)];
    if job.ticket != ticket {
        16
    } else if job.ready {
        4
    } else {
        0
    }
}

fn completed(registry: &Registry, entries: &[u64]) -> bool {
    entries.iter().map(|entry| entry >> 8).filter(|id| is_event(*id)).any(|ticket| {
        if ticket & 1 == 0 { return channel_gate::changed(ticket); }
        let job = &registry.jobs[slot(ticket)];
        job.ticket != ticket || job.ready
    })
}

// A poll containing only channel epochs has no external source of
// progress when every other caller is waiting for a job or channel.
// For a pinned test clock, timers may also be present. Never advance
// that clock past a real completion, including one not yet collected.
pub(crate) fn channels_idle(entries: &[u64], allow_timers: bool) -> bool {
    if !READY.load(Ordering::Acquire) {
        return false;
    }
    let mut guard = Guard::acquire();
    alone(guard.registry(), allow_timers) && entries.iter().all(|e| {
        let token = e >> 8;
        *e == 0 || (allow_timers && (1 << 48..FIRST).contains(&token))
            || (is_event(token) && !is_ticket(token) && !channel_gate::changed(token))
    })
}

/// Register and recheck under the publication mutex. A completion before
/// registration skips the sleep, one after it posts to this exact queue.
/// The sleeping thread holds neither the runtime nor the publication lock.
pub(crate) fn with_wake<R>(entries: &[u64], wake: Wake, sleep: impl FnOnce(bool) -> R) -> R {
    let subscribed = READY.load(Ordering::Acquire) && {
        let mut guard = Guard::acquire();
        let registry = guard.registry();
        if registry.waiting == SLOTS || completed(registry, entries) {
            false
        } else {
            registry.wakes[registry.waiting] = Some(wake);
            registry.waiting += 1;
            true
        }
    };
    let result = sleep(subscribed);
    if subscribed {
        let mut guard = Guard::acquire();
        let registry = guard.registry();
        let index = registry.wakes[..registry.waiting].iter()
            .position(|w| w.is_some_and(|w| w.fd == wake.fd)).unwrap_or_else(|| trap());
        registry.waiting -= 1;
        registry.wakes[index] = registry.wakes[registry.waiting].take();
        registry.wakes[registry.waiting] = None;
    }
    result
}

/// Check again under the publication mutex before sleeping. A worker
/// finishing between the poll's first scan and this wait cannot be lost.
pub(crate) fn wait(entries: &[u64], timeout: u32, clock: bool) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let mut guard = Guard::acquire();
    if completed(guard.registry(), entries) {
        return;
    }
    let internal = entries.iter().all(|e| {
        let token = e >> 8;
        *e == 0 || is_event(token) || (clock && (1 << 48..FIRST).contains(&token))
    });
    let ticket = entries.iter().any(|e| is_ticket(e >> 8));
    // A pending worker ticket takes precedence even over a pinned clock.
    let clock = clock && !ticket;
    let parked = if internal {
        if !ticket && alone(guard.registry(), clock) {
            // Return to the scheduler to report a stall or move its test clock.
            return;
        }
        Some(guard.park(clock))
    } else {
        None
    };
    guard.registry().waiting_for_done = true;
    // The scheduler inspects readiness after every wake, including a
    // timeout or a completion for a different team.
    #[cfg(target_os = "macos")]
    let result = {
        let duration = Timespec {
            seconds: i64::from(timeout / 1000),
            nanos: i64::from(timeout % 1000) * 1_000_000,
        };
        unsafe {
            pthread_cond_timedwait_relative_np(DONE.0.get().cast(), registry_mutex(), &duration)
        }
    };
    #[cfg(target_os = "linux")]
    let result = {
        let mut until = Timespec {
            seconds: 0,
            nanos: 0,
        };
        if sys::clock_gettime(MONOTONIC, &mut until) != 0 {
            trap()
        }
        until.nanos += i64::from(timeout) * 1_000_000;
        until.seconds += until.nanos / 1_000_000_000;
        until.nanos %= 1_000_000_000;
        unsafe { pthread_cond_timedwait(DONE.0.get().cast(), registry_mutex(), &until) }
    };
    #[cfg(target_os = "macos")]
    const TIMED_OUT: c_int = 60;
    #[cfg(target_os = "linux")]
    const TIMED_OUT: c_int = 110;
    if let Some(round) = parked {
        guard.registry().sleepers.resume(round, clock);
    }
    if result != 0 && result != TIMED_OUT {
        trap()
    }
}

#[cfg(test)]
#[path = "worker_tests.rs"]
pub(crate) mod tests;
