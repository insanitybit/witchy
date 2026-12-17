//! Persistent level-triggered registrations. The public ABI is an array
//! of requests. Merge duplicate interests before updating the kernel and
//! fan out each result to the original entries in guest order.
use super::super::{
    errno,
    global::{Global, State},
    sys,
    threads::{
        self,
        workers::{self, Wake},
    },
};
use super::{GROUPS, LISTENER, LISTENER_SLOT, descriptor, group_mut, slot, storage::List};
use core::ffi::c_int;

#[cfg(target_os = "macos")]
#[path = "net_kqueue.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "net_epoll.rs"]
mod platform;
use platform::{Event, Kernel};

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

// A connect can advance to another address without changing the guest
// handle, even if the OS assigns the replacement socket the same fd.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Source {
    pub token: u64,
    pub fd: c_int,
    pub attempt: u8,
}

impl Source {
    fn index(self) -> usize {
        if self.token == LISTENER {
            0
        } else {
            1 + slot(self.token)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Interest {
    source: Source,
    installed: u8,
    wanted: u8,
    flags: u8,
    position: u16,
    seen: u32,
}

pub(super) struct Driver {
    kernel: Option<Kernel>,
    events: List<Event>,
    interests: List<Interest>,
    tracked: List<usize>,
    cached_group: Option<u64>,
    version: u64,
    sequence: u32,
}

// The common case reuses one driver. Overlapping waits (a scheduler
// inside a worker, for example) always own independent kernel queues.
// At most one idle driver and its scratch space survive between calls.
// A cached wait may span an unlocked sleep. A close, dial replacement or
// membership change invalidates the snapshot even if the OS recycles a descriptor.
static VERSION: Global<u64> = Global::new(0);
static IDLE: State<Option<Driver>> = State::new(None);
static SLEEPING: State<List<Wake>> = State::new(List::new());

/// Closing the last descriptor removes it from kernel queues, which need
/// not wake. A raw wait entry lends no ownership. Wake concurrent waiters
/// to recheck their tokens, including on group membership changes.
pub(super) fn changed() {
    if !threads::threaded() {
        // Raw waits can name stale handles. Group waits re-read each
        // member's generation from the live group on every invocation.
        IDLE.with(|idle| {
            if let Some(driver) = idle
                && driver.cached_group == Some(0)
            {
                driver.cached_group = None;
            }
        });
    } else {
        VERSION.set(VERSION.get().saturating_add(1));
        SLEEPING.with(|list| {
            for wake in list.iter() {
                (wake.signal)(wake.fd);
            }
        });
    }
}

pub(super) fn shutdown() {
    IDLE.with(|idle| *idle = None);
    SLEEPING.with(|list| *list = List::new());
}

// Register under the network lock, sleep with only this driver's
// scratch space, and remove the subscription before recycling it.
fn sleeping(kernel: &Kernel, timeout: u32, wait: impl FnOnce(u32) -> bool) -> bool {
    if timeout == 0 || !threads::threaded() {
        return wait(timeout);
    }
    let wake = kernel.wake();
    if !SLEEPING.with(|list| list.push(wake)) {
        return wait(0);
    }
    let result = threads::outside_network(|| wait(timeout));
    SLEEPING.with(|list| {
        let index = list.iter().position(|w| w.fd == wake.fd).unwrap();
        let end = list.len() - 1;
        list.swap(index, end);
        list.truncate(end);
    });
    result
}

impl Driver {
    pub(super) fn idle() -> Option<Self> {
        IDLE.with(Option::take)
    }

    pub(super) fn take() -> Self {
        Self::idle().unwrap_or_else(|| Self {
            kernel: Kernel::open(),
            events: List::new(),
            interests: List::new(),
            tracked: List::new(),
            cached_group: None,
            version: 0,
            sequence: 0,
        })
    }

    pub(super) fn recycle(self) {
        if self.kernel.is_some() {
            IDLE.with(|idle| {
                if idle.is_none() {
                    *idle = Some(self);
                }
            });
        }
    }

    // With an unchanged set of established
    // sockets, a single pass can validate the wait and remember where
    // to write each event. Never keep a pointer into the guest across
    // calls. Changing masks, duplicates, timers, dials and mixed waits
    // all go through the full path.
    pub(super) fn reuse(&mut self, entries: &mut [u64], group: u64, timeout: u32) -> Option<u64> {
        if self.cached_group != Some(group) || self.version != VERSION.get() || self.version == u64::MAX {
            return None;
        }
        let skip = usize::from(group == 0 && entries.first() == Some(&0));
        if entries.len() - skip != self.tracked.len() {
            return None;
        }
        let sequence = self.sequence.checked_add(1)?;
        self.sequence = sequence;
        let mut check = |members: Option<&super::NetworkGroup>| {
            for (position, entry) in entries.iter_mut().enumerate().skip(skip) {
                let key = *entry >> 8;
                let token = match members {
                    None => key,
                    Some(g) if key == LISTENER_SLOT && g.listener => LISTENER,
                    Some(g) => *g.members.get(key as usize)?,
                };
                let index = if token == LISTENER {
                    0
                } else {
                    1 + slot(token)
                };
                let interest = self.interests.get_mut(index)?;
                if interest.source.token != token
                    || interest.installed != ((*entry as u8 & 3) | 4)
                    || interest.seen == sequence
                {
                    return None;
                }
                interest.seen = sequence;
                interest.position = position as u16;
                *entry &= !28;
            }
            Some(())
        };
        if group == 0 {
            check(None)?;
        } else {
            GROUPS.with(|groups| check(Some(group_mut(groups, group))))?;
        }
        let mut count = 0;
        let events = &mut self.events[..2 * self.tracked.len() + 1];
        let kernel = self.kernel.as_ref()?;
        let ok = sleeping(kernel, timeout, |ms| kernel.wait(events, ms, |token, flags| {
            let index = if token == LISTENER {
                0
            } else {
                1 + slot(token)
            };
            if let Some(interest) = self.interests.get(index)
                && interest.source.token == token
                && interest.seen == sequence
            {
                let entry = &mut entries[interest.position as usize];
                let bits = u64::from(flags) & (16 | ((*entry & 3) << 2));
                count += u64::from(*entry & 28 == 0 && bits != 0);
                *entry |= bits;
            }
        }));
        if self.version != VERSION.get() {
            // Return to the poll loop, which revalidates generations
            // against the original deadline. A timeout can return these
            // entries directly, so erase readiness from the old snapshot.
            for entry in entries { *entry &= !28; }
            self.cached_group = None;
            return Some(0);
        }
        ok.then_some(count)
    }

    pub(super) fn request(&mut self, source: Source, mask: u8) -> bool {
        let index = source.index();
        if !self.interests.grow(index + 1, Interest::default()) {
            return false;
        }
        let interest = &mut self.interests[index];
        if interest.installed == 0 && interest.wanted == 0 && !self.tracked.push(index) {
            return false;
        }
        if interest.source != source {
            // The previous generation was closed. Its filter disappeared
            // on close. Never delete a filter by a recycled descriptor.
            *interest = Interest {
                source,
                ..Interest::default()
            };
        }
        interest.wanted |= (mask & 3) | 4;
        true
    }

    fn update(&mut self) -> bool {
        let mut kept = 0;
        for i in 0..self.tracked.len() {
            let index = self.tracked[i];
            let interest = &mut self.interests[index];
            let source = interest.source;
            let old = interest.installed;
            let new = core::mem::take(&mut interest.wanted);
            if new != old
                && (new != 0 || descriptor(source.token) == Some(source))
                && let Some(kernel) = &self.kernel
                && !kernel.set(source.fd, source.token, old, new)
            {
                // Drop the entire partial registration set. The fallback
                // below still services this request under descriptor pressure.
                self.kernel = None;
            }
            interest.flags = 0;
            interest.seen = 0;
            interest.installed = new;
            if new != 0 {
                self.tracked[kept] = index;
                kept += 1;
            }
        }
        self.tracked.truncate(kept);
        // kqueue can report both filters, plus the user wake.
        self.events.grow(2 * kept + 1, Event::default())
    }

    fn fallback(&mut self, timeout: u32) -> bool {
        let mut fds = List::new();
        for &i in self.tracked.iter() {
            let interest = self.interests[i];
            let mask = interest.installed;
            if !fds.push(sys::PollFd {
                fd: interest.source.fd,
                events: i16::from(mask & 1) | (i16::from(mask & 2) << 1),
                returned: 0,
            }) {
                return false;
            }
        }
        // With no queue descriptor, bound the delay before rechecking
        // any concurrent close or worker completion. The caller checks
        // the generation of every descriptor again after relocking.
        let ms = if threads::threaded() {
            timeout.min(10)
        } else {
            timeout
        };
        if threads::outside_network(|| sys::poll(&mut fds, ms as c_int)) < 0 {
            return errno::get() == 4;
        }
        for (&i, fd) in self.tracked.iter().zip(fds.iter()) {
            let result = fd.returned;
            self.interests[i].flags = (if result & 1 != 0 { 4 } else { 0 })
                | (if result & 4 != 0 { 8 } else { 0 })
                | (if result & (8 | 16 | 32) != 0 { 16 } else { 0 });
        }
        true
    }

    pub(super) fn wait(
        &mut self,
        entries: &[u64],
        workers: bool,
        timeout: u32,
        cache: Option<u64>,
    ) -> bool {
        self.cached_group = cache;
        self.version = VERSION.get();
        self.sequence = 0;
        if !self.update() {
            return false;
        }
        let Some(kernel) = &self.kernel else {
            return self.fallback(timeout);
        };
        let wake = kernel.wake();
        let mut collect = |ms| {
            let events = &mut self.events[..2 * self.tracked.len() + 1];
            kernel.wait(events, ms, |token, flags| {
                let index = if token == LISTENER {
                    0
                } else {
                    1 + slot(token)
                };
                if let Some(interest) = self.interests.get_mut(index)
                    && interest.source.token == token
                {
                    interest.flags |= flags;
                }
            })
        };
        sleeping(kernel, timeout, |ms| {
            if ms != 0 && workers && threads::threaded() {
                workers::with_wake(entries, wake, |armed| collect(if armed { ms } else { 0 }))
            } else {
                collect(ms)
            }
        })
    }

    pub(super) fn flags(&self, source: Source) -> u8 {
        match self.interests.get(source.index()) {
            Some(interest) if interest.source == source => interest.flags,
            _ => 16,
        }
    }
}

#[cfg(all(test, not(miri)))]
mod tests {
    extern crate std;
    use super::*;
    use std::{
        io::{Read, Write},
        os::{fd::AsRawFd, unix::net::UnixStream},
    };

    #[test]
    fn level_readiness_interest_changes_and_user_wakes() {
        let (mut local, mut peer) = UnixStream::pair().unwrap();
        let fd = local.as_raw_fd();
        let token = super::super::FIRST_SOCKET + (1 << 40);
        let queue = Kernel::open().expect("kernel event queue");
        let mut buffer = [Event::default(); 4];
        let mut wait = |ms| {
            let mut result = 0;
            assert!(queue.wait(&mut buffer, ms, |id, flags| {
                assert_eq!(id, token);
                result |= flags;
            }));
            result
        };
        assert!(queue.set(fd, token, 0, 5));
        assert_eq!(wait(0), 0);
        peer.write_all(b"x").unwrap();
        assert_eq!(wait(1000), 4);
        assert_eq!(wait(1000), 4);
        assert!(queue.set(fd, token, 5, 7));
        assert_eq!(wait(1000), 12);
        local.read_exact(&mut [0]).unwrap();
        assert_eq!(wait(1000), 8);
        assert!(queue.set(fd, token, 7, 5));
        let wake = queue.wake();
        (wake.signal)(wake.fd);
        assert_eq!(wait(1000), 0);
        drop(peer);
        assert_ne!(wait(1000) & 16, 0);
        assert!(queue.set(fd, token, 5, 0));
        assert_eq!(wait(0), 0);
    }

    #[test]
    fn cached_permutation_reports_each_live_registration_once() {
        let _guard = super::super::super::global::test_grants();
        let _owner = workers::tests::threaded();
        threads::network(cached_permutation);
    }

    fn cached_permutation() {
        let mut driver = Driver::take();
        let base = super::super::FIRST_SOCKET;
        let sockets: std::vec::Vec<_> = (0..40).map(|_| UnixStream::pair().unwrap()).collect();
        let mut entries = [0; 41];
        for (i, (socket, _)) in sockets.iter().enumerate() {
            let token = base + i as u64;
            assert!(driver.request(
                Source {
                    token,
                    fd: socket.as_raw_fd(),
                    attempt: 0
                },
                1
            ));
            entries[i + 1] = token << 8 | 1;
        }
        assert!(driver.wait(&entries, false, 0, Some(0)));
        assert!(driver.kernel.is_some());
        // The other thread can acquire the lock only after the poller
        // publishes its sleep. A membership change must wake the kernel,
        // invalidate the snapshot and remove the subscription exactly once.
        let mut peer = sockets[0].1.try_clone().unwrap();
        let other = std::thread::spawn(move || threads::network(|| {
            assert!(SLEEPING.with(|list| !list.is_empty()));
            peer.write_all(b"x").unwrap();
            changed();
        }));
        assert_eq!(driver.reuse(&mut entries, 0, 2000), Some(0));
        other.join().unwrap();
        assert!(entries.iter().all(|entry| *entry & 28 == 0));
        (&sockets[0].0).read_exact(&mut [0]).unwrap();
        assert!(SLEEPING.with(|list| list.is_empty()));
        assert_eq!(driver.reuse(&mut entries, 0, 0), None);
        for (i, (socket, _)) in sockets.iter().enumerate() {
            let source = Source { token: base + i as u64, fd: socket.as_raw_fd(), attempt: 0 };
            assert!(driver.request(source, 1));
        }
        assert!(driver.wait(&entries, false, 0, Some(0)));
        (&sockets[6].1).write_all(b"!").unwrap();
        entries.swap(7, 32);
        assert_eq!(driver.reuse(&mut entries, 0, 1000), Some(1));
        assert_eq!(entries[32] & 28, 4);
        entries.swap(1, 32);
        assert_eq!(driver.reuse(&mut entries, 0, 1000), Some(1));
        assert_eq!(entries[1] & 28, 4);
        assert_eq!(entries[32] & 28, 0);
        entries[30] |= 2;
        assert_eq!(driver.reuse(&mut entries, 0, 1000), None);
        entries[30] = entries[3];
        assert_eq!(driver.reuse(&mut entries, 0, 1000), None);
        entries[30] = ((base + (1 << 20) + 29) << 8) | 1;
        assert_eq!(driver.reuse(&mut entries, 0, 1000), None);
    }
}
