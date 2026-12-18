//! Even poll handles in [FIRST, END). A live gate serializes transitions,
//! using its lock once threads can share it. Any poller may call changed().
//! A stale generation never becomes current again, even on slot reuse.
use super::{
    END, FIRST,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

// A dedicated thread adds one possible producer. Joining it suspends
// another. Whichever happens first, guest return or join, removes the
// extra producer. On return from the join the caller takes its place.
pub(super) fn depart(removed: &AtomicBool, dedicated: &super::atomic::AtomicUsize) -> bool {
    if removed.swap(true, Ordering::AcqRel) {
        return false;
    }
    dedicated.fetch_sub(1, Ordering::AcqRel);
    true
}

// One team can make progress on at most width jobs. A queued job behind
// blocked workers cannot wake them. Count a replacement as soon as its
// predecessor returns so there is no false gap between the two jobs.
#[derive(Clone, Copy)]
pub(super) struct Unfinished(usize);

impl Unfinished {
    pub(super) const EMPTY: Self = Self(0);

    // Change to the number of workers that can produce a wake, under the
    // same registry lock as admission, completion and parking.
    pub(super) fn publish(&mut self, width: usize) -> usize {
        self.0 += 1;
        usize::from(self.0 <= width)
    }

    pub(super) fn finish(&mut self, width: usize) -> usize {
        self.0 -= 1;
        usize::from(self.0 < width)
    }
}

// All operations hold the publication mutex. Count only waits whose
// dependencies are inside the process. A real timer, descriptor or
// blocking call can still unblock a channel. A test clock can advance
// if everyone else is waiting, and takes priority over reporting a stall.
pub(super) struct Sleepers {
    count: usize,
    clocks: usize,
    round: u64,
}

impl Sleepers {
    pub(super) const EMPTY: Self = Self {
        count: 0,
        clocks: 0,
        round: 0,
    };

    pub(super) fn alone(
        &self,
        workers: usize,
        dedicated: &super::atomic::AtomicUsize,
        clock: bool,
    ) -> bool {
        // The process always has a caller in addition to these sources.
        (clock || self.clocks == 0) && self.count == workers + dedicated.load(Ordering::Acquire)
    }

    pub(super) fn park(&mut self, clock: bool) -> u64 {
        if self.round != u64::MAX {
            self.count += 1;
            self.clocks += clock as usize;
        }
        self.round
    }

    pub(super) fn resume(&mut self, round: u64, clock: bool) {
        if self.round == round && round != u64::MAX {
            self.count -= 1;
            self.clocks -= clock as usize;
        }
    }

    pub(super) fn notify(&mut self) {
        // Every awakened scheduler could now be a producer, including
        // one which has not yet reacquired the mutex to leave its wait.
        self.count = 0;
        self.clocks = 0;
        self.round = self.round.saturating_add(1);
    }
}

pub(super) const COUNT: usize = 4096;
const STRIDE: u64 = 2 * COUNT as u64;
const FREE: u64 = 1;

pub(super) struct Epoch {
    pub(super) value: AtomicU64,
    pub(super) armed: AtomicBool,
}

impl Epoch {
    pub(super) fn vacant(&self) -> bool {
        let old = self.value.load(Ordering::Relaxed);
        old == 0 || (old & FREE != 0 && old < END)
    }

    pub(super) fn open(&self, index: usize) {
        let old = self.value.load(Ordering::Relaxed);
        let value = if old == 0 {
            FIRST + 2 * index as u64
        } else {
            old - FREE
        };
        self.value.store(value, Ordering::Release);
    }

    pub(super) fn arm(&self) -> Option<u64> {
        let value = self.value.load(Ordering::Relaxed);
        if value >= END {
            return None;
        }
        self.armed.store(true, Ordering::Relaxed);
        Some(value)
    }

    pub(super) fn publish(&self) -> bool {
        if !self.armed.swap(false, Ordering::Relaxed) {
            return false;
        }
        let value = self.value.load(Ordering::Relaxed);
        self.value.store(value + STRIDE, Ordering::Release);
        true
    }

    pub(super) fn retire(&self) {
        let value = self.value.load(Ordering::Relaxed);
        self.value.store((value + STRIDE) | FREE, Ordering::Release);
        self.armed.store(false, Ordering::Relaxed);
    }

    pub(super) fn changed(&self, expected: u64) -> bool {
        self.value.load(Ordering::Acquire) != expected
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn only_jobs_that_fit_the_team_count_as_possible_producers() {
        let width: usize = kani::any_where(|w| *w > 0 && *w <= super::super::WIDTH);
        let before: usize = kani::any_where(|n| *n < super::super::SLOTS);
        let mut jobs = Unfinished(before);
        let mut active = before.min(width);
        active += jobs.publish(width);
        assert_eq!(active, (before + 1).min(width));
        active -= jobs.finish(width);
        assert_eq!(active, before.min(width));
        assert_eq!(jobs.0, before);
        kani::cover!(before == width);
    }

    #[kani::proof]
    fn no_poll_handle_revives_on_a_reused_gate() {
        let index: usize = kani::any_where(|i| *i < COUNT);
        let lap: u64 = kani::any_where(|n| *n < (END - FIRST) / STRIDE);
        let handle = FIRST + 2 * index as u64 + lap * STRIDE;
        let epoch = Epoch {
            value: AtomicU64::new(handle),
            armed: AtomicBool::new(false),
        };
        assert_eq!(epoch.arm(), Some(handle));
        if kani::any() {
            assert!(epoch.publish());
            assert!(epoch.changed(handle));
            assert!(!epoch.publish());
        }
        epoch.retire();
        assert!(epoch.changed(handle));
        if epoch.vacant() {
            epoch.open(index);
            assert!(epoch.changed(handle));
            let next = epoch.arm().unwrap();
            assert!(next > handle && next < END);
            assert_eq!((next - FIRST) % STRIDE, 2 * index as u64);
        } else {
            kani::cover!(lap + 1 == (END - FIRST) / STRIDE);
            assert!(epoch.arm().is_none());
        }
    }
}
