//! Each queue is an intrusive FIFO over the registry's bounded job table.
//! Its caller holds the publication mutex. Zeroed queues are empty so the
//! whole registry can live in zero-filled storage.
use super::{Job, SLOTS};

#[derive(Clone, Copy)]
pub(super) struct Queue {
    head: usize,
    tail: usize,
    len: usize,
}

impl Queue {
    pub(super) const EMPTY: Self = Self {
        head: 0,
        tail: 0,
        len: 0,
    };

    pub(super) fn push(&mut self, jobs: &mut [Job], index: usize) {
        jobs[index].next = SLOTS;
        if self.len == 0 {
            self.head = index;
        } else {
            jobs[self.tail].next = index;
        }
        self.tail = index;
        self.len += 1;
    }
}

// Local work first. Steal the older half of a neighbour's backlog when
// idle. Each index belongs to exactly one list until a worker claims it.
pub(super) fn take(
    queues: &mut [Queue],
    jobs: &mut [Job],
    worker: usize,
    cursor: u64,
) -> Option<(usize, usize)> {
    let mut stolen = 0;
    if queues[worker].len == 0 {
        let width = queues.len();
        let start = (worker + 1 + cursor as usize % width) % width;
        let victim = (0..width)
            .map(|n| (start + n) % width)
            .find(|i| queues[*i].len != 0)?;
        let other = &mut queues[victim];
        stolen = other.len.div_ceil(2);
        let head = other.head;
        let mut tail = head;
        for _ in 1..stolen {
            tail = jobs[tail].next;
        }
        other.head = jobs[tail].next;
        other.len -= stolen;
        jobs[tail].next = SLOTS;
        queues[worker] = Queue {
            head,
            tail,
            len: stolen,
        };
    }
    let queue = &mut queues[worker];
    let index = queue.head;
    queue.len -= 1;
    queue.head = jobs[index].next;
    Some((index, stolen))
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(6)]
fn each_job_is_taken_once_after_stealing() {
    let mut lanes = [Queue::EMPTY; 2];
    let mut jobs = [Job::EMPTY; 4];
    for index in 0..4 {
        lanes[usize::from(kani::any::<bool>())].push(&mut jobs, index);
    }
    let mut done = [false; 4];
    let mut stolen = 0;
    for _ in 0..4 {
        let who = usize::from(kani::any::<bool>());
        let (index, count) = take(&mut lanes, &mut jobs, who, 0).unwrap();
        assert!(!done[index]);
        done[index] = true;
        stolen += count;
    }
    kani::cover!(stolen >= 2);
    assert!(done == [true; 4]);
    assert!(take(&mut lanes, &mut jobs, 0, 0).is_none());
}
