//! Linux level-triggered socket interests and a nonblocking eventfd.
use super::{Wake, close, errno, sys};
use core::ffi::c_int;

const CLOEXEC: c_int = 0x80000;
const NONBLOCK: c_int = 0x800;
const IN: u32 = 1;
const OUT: u32 = 4;
const ERR: u32 = 8;
const HUP: u32 = 16;
const RDHUP: u32 = 0x2000;

// Linux packs epoll_event on x86-64 only.
#[repr(C)]
#[cfg_attr(target_arch = "x86_64", repr(packed))]
#[derive(Clone, Copy, Default)]
pub(super) struct Event {
    flags: u32,
    token: u64,
}
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<Event>() == 12 && core::mem::offset_of!(Event, token) == 4);
#[cfg(target_arch = "aarch64")]
const _: () = assert!(size_of::<Event>() == 16 && core::mem::offset_of!(Event, token) == 8);

unsafe extern "C" {
    safe fn epoll_create1(flags: c_int) -> c_int;
    safe fn eventfd(init: u32, flags: c_int) -> c_int;
    fn epoll_ctl(queue: c_int, op: c_int, fd: c_int, event: *const Event) -> c_int;
    fn epoll_wait(queue: c_int, events: *mut Event, capacity: c_int, timeout: c_int) -> c_int;
}

fn signal(fd: c_int) {
    // EAGAIN means the counter is already readable.
    while sys::write(fd, &1u64.to_ne_bytes()) < 0 && errno::get() == 4 {}
}

pub(super) struct Kernel {
    queue: c_int,
    wake: c_int,
}

impl Kernel {
    pub(super) fn open() -> Option<Self> {
        let queue = epoll_create1(CLOEXEC);
        if queue < 0 {
            return None;
        }
        let wake = eventfd(0, NONBLOCK | CLOEXEC);
        let kernel = Self { queue, wake };
        // Token zero is reserved for the wake counter.
        (wake >= 0 && kernel.set(wake, 0, 0, 5)).then_some(kernel)
    }

    pub(super) fn wake(&self) -> Wake {
        Wake {
            fd: self.wake,
            signal,
        }
    }

    pub(super) fn set(&self, fd: c_int, token: u64, old: u8, new: u8) -> bool {
        let op = if new == 0 {
            2
        } else if old == 0 {
            1
        } else {
            3
        };
        let mut flags = if new & 1 != 0 { IN | RDHUP } else { 0 };
        if new & 2 != 0 {
            flags |= OUT;
        }
        if new == 4 {
            flags |= RDHUP;
        }
        let event = Event { flags, token };
        // SAFETY: epoll_ctl copies the input event during the call.
        unsafe { epoll_ctl(self.queue, op, fd, &event) == 0 }
    }

    pub(super) fn wait(
        &self,
        events: &mut [Event],
        ms: u32,
        mut notify: impl FnMut(u64, u8),
    ) -> bool {
        // SAFETY: the driver owns both descriptors and the writable event
        // storage. No change to its registration table runs during this call.
        let n = unsafe {
            epoll_wait(
                self.queue,
                events.as_mut_ptr(),
                events.len() as c_int,
                ms as c_int,
            )
        };
        if n < 0 {
            return errno::get() == 4;
        }
        for event in &events[..n as usize] {
            if event.token == 0 {
                while sys::read(self.wake, &mut [0; 8]) < 0 && errno::get() == 4 {}
                continue;
            }
            let mut flags = 0;
            if event.flags & IN != 0 {
                flags |= 4;
            }
            if event.flags & OUT != 0 {
                flags |= 8;
            }
            if event.flags & (ERR | HUP | RDHUP) != 0 {
                flags |= 16;
            }
            notify(event.token, flags);
        }
        true
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if self.wake >= 0 {
            close(self.wake);
        }
        close(self.queue);
    }
}
