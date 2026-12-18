//! One intrusive FIFO per worker. Only the registry can change a queue's
//! length or transfer a prefix to another queue. A worker may exchange a
//! running step for the oldest yielded step without changing either count.
//! No reference into the registry is needed for that exchange.
use super::{
    SLOTS,
    atomic::{AtomicUsize, Ordering},
};

// An entry is a slot in the bounded job table. Only a worker returning
// from a stack switch can put a continuation on a queue.
#[derive(Clone, Copy)]
pub(super) struct Item(usize);

impl Item {
    pub(super) fn new(index: usize) -> Self {
        Self(index)
    }

    pub(super) fn yielded(index: usize) -> Self {
        Self(index + SLOTS)
    }

    pub(super) fn index(self) -> usize {
        self.0 % SLOTS
    }

    pub(super) fn again(self) -> bool {
        self.0 >= SLOTS
    }
}

// Zero-filled storage starts empty. Taking the head also acquires the
// tail, length, links and packets. Outside a claim, the length is a
// hint only. Every operation on a job still has to claim its queue.
// The registry can wait for a rotation, but a worker never waits for the
// registry while holding a queue. No guest code runs with a queue held.
#[derive(Default)]
#[repr(align(128))]
pub(super) struct Lane {
    pub(super) head: AtomicUsize,
    pub(super) tail: AtomicUsize,
    pub(super) len: AtomicUsize,
}

const HELD: usize = usize::MAX;

struct Queue<'a> {
    lane: &'a Lane,
    head: Item,
    tail: usize,
    len: usize,
}

impl Drop for Queue<'_> {
    fn drop(&mut self) {
        self.lane.tail.store(self.tail, Ordering::Relaxed);
        self.lane.len.store(self.len, Ordering::Relaxed);
        self.lane.head.store(self.head.0, Ordering::Release);
    }
}

impl Lane {
    pub(super) fn has_work(&self) -> bool {
        self.len.load(Ordering::Relaxed) != 0
    }

    fn claim(&self) -> Option<Queue<'_>> {
        let head = self.head.load(Ordering::Relaxed);
        if head == HELD {
            return None;
        }
        self.head
            .compare_exchange(head, HELD, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        Some(Queue {
            lane: self,
            head: Item(head),
            tail: self.tail.load(Ordering::Relaxed),
            len: self.len.load(Ordering::Relaxed),
        })
    }

    fn acquire(&self) -> Queue<'_> {
        loop {
            if let Some(queue) = self.claim() {
                return queue;
            }
            super::spin_loop();
        }
    }

    pub(super) fn push(&self, links: &[AtomicUsize], item: Item) {
        self.acquire().push(links, item);
    }

    // A busy worker occasionally makes room for the oldest job on a
    // different lane. Only the registry can remove a job this way.
    pub(super) fn take_one(&self, links: &[AtomicUsize]) -> Option<Item> {
        let mut queue = self.acquire();
        (queue.len != 0).then(|| queue.pop(links))
    }

    // If a submission, steal or a fresh job needs the registry, defer to
    // it. Otherwise keep the same number of queued and executing jobs.
    pub(super) fn rotate(&self, links: &[AtomicUsize], index: usize) -> Option<usize> {
        let mut queue = self.claim()?;
        if queue.len == 0 {
            return Some(index);
        }
        if !queue.head.again() {
            return None;
        }
        let next = queue.pop(links);
        queue.push(links, Item::yielded(index));
        Some(next.index())
    }
}

impl Queue<'_> {
    fn push(&mut self, links: &[AtomicUsize], item: Item) {
        if self.len == 0 {
            self.head = item;
        } else {
            links[self.tail].store(item.0, Ordering::Relaxed);
        }
        self.tail = item.index();
        self.len += 1;
    }

    fn pop(&mut self, links: &[AtomicUsize]) -> Item {
        let item = self.head;
        self.len -= 1;
        if self.len != 0 {
            self.head = Item(links[item.index()].load(Ordering::Relaxed));
        }
        item
    }

    fn steal(&mut self, other: &mut Queue<'_>, links: &[AtomicUsize]) {
        self.len = other.len.div_ceil(2);
        self.head = other.head;
        self.tail = self.head.index();
        for _ in 1..self.len {
            self.tail = Item(links[self.tail].load(Ordering::Relaxed)).index();
        }
        other.len -= self.len;
        if other.len != 0 {
            other.head = Item(links[self.tail].load(Ordering::Relaxed));
        }
    }
}

// The registry serializes all calls to take. A concurrent rotation
// holds just one lane and either finishes or falls back to the registry.
pub(super) fn take(
    lanes: &[Lane],
    links: &[AtomicUsize],
    worker: usize,
    cursor: u64,
) -> Option<(Item, usize)> {
    let mut queue = lanes[worker].acquire();
    let mut stolen = 0;
    if queue.len == 0 {
        let width = lanes.len();
        let start = (worker + 1 + cursor as usize % width) % width;
        for n in 0..width {
            let victim = (start + n) % width;
            if victim == worker {
                continue;
            }
            let mut other = lanes[victim].acquire();
            if other.len != 0 {
                queue.steal(&mut other, links);
                stolen = queue.len;
                break;
            }
        }
    }
    (queue.len != 0).then(|| (queue.pop(links), stolen))
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(6)]
fn each_job_is_taken_once_after_stealing() {
    let lanes = [Lane::default(), Lane::default()];
    let links = [const { AtomicUsize::new(0) }; 4];
    for index in 0..4 {
        lanes[usize::from(kani::any::<bool>())].push(&links, Item::new(index));
    }
    let mut done = [false; 4];
    let mut stolen = 0;
    for _ in 0..4 {
        let who = usize::from(kani::any::<bool>());
        let (item, count) = take(&lanes, &links, who, 0).unwrap();
        let index = item.index();
        assert!(!item.again() && !done[index]);
        done[index] = true;
        stolen += count;
    }
    kani::cover!(stolen >= 2);
    assert!(done == [true; 4]);
    assert!(take(&lanes, &links, 0, 0).is_none());
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(5)]
fn a_turn_preserves_the_fifo_and_never_runs_a_fresh_job_as_a_continuation() {
    let lane = Lane::default();
    let links = [const { AtomicUsize::new(0) }; 4];
    let count = kani::any_where(|n: &usize| *n <= 3);
    let fresh: bool = kani::any();
    for index in 0..count {
        let item = if index == 0 && fresh {
            Item::new(index)
        } else {
            Item::yielded(index)
        };
        lane.push(&links, item);
    }
    let next = lane.rotate(&links, count);
    if count == 0 {
        assert_eq!(next, Some(count));
    } else if fresh {
        assert_eq!(next, None);
    } else {
        assert_eq!(next, Some(0));
    }
    for index in 0..count {
        let item = lane.take_one(&links).unwrap();
        assert_eq!(item.index(), index + usize::from(!fresh));
        assert_eq!(item.again(), !fresh || index != 0);
    }
    assert!(lane.take_one(&links).is_none());
    kani::cover!(count == 3 && next == Some(0));
}
