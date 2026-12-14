//! Darwin level-triggered socket interests and a coalescing user event.
use super::{Wake, close, errno, sys};
use core::{ffi::c_int, ptr};

const READ: i16 = -1;
const WRITE: i16 = -2;
const USER: i16 = -10;
const ADD: u16 = 1;
const DELETE: u16 = 2;
const CLEAR: u16 = 0x20;
const ERROR: u16 = 0x4000;
const EOF: u16 = 0x8000;
const TRIGGER: u32 = 0x0100_0000;

// sys/event.h kevent64_s. udata is a generation token, never a pointer.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Event {
    ident: u64,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: i64,
    token: u64,
    ext: [u64; 2],
}
const _: () = assert!(size_of::<Event>() == 48 && core::mem::offset_of!(Event, token) == 24);

unsafe extern "C" {
    safe fn kqueue() -> c_int;
    fn kevent64(
        queue: c_int,
        changes: *const Event,
        count: c_int,
        events: *mut Event,
        capacity: c_int,
        flags: u32,
        timeout: *const sys::Timespec,
    ) -> c_int;
}

fn change(queue: c_int, event: Event) -> bool {
    loop {
        // SAFETY: one initialized change and no output. With zero capacity
        // this call applies changes without waiting for a ready event.
        if unsafe { kevent64(queue, &event, 1, ptr::null_mut(), 0, 0, ptr::null()) } == 0 {
            return true;
        }
        match errno::get() {
            4 => continue, // EINTR
            2 if event.flags == DELETE => return true,
            _ => return false,
        }
    }
}

fn signal(fd: c_int) {
    change(
        fd,
        Event {
            filter: USER,
            fflags: TRIGGER,
            ..Event::default()
        },
    );
}

pub(super) struct Kernel(c_int);
impl Kernel {
    pub(super) fn open() -> Option<Self> {
        let queue = kqueue();
        if queue < 0 {
            return None;
        }
        let kernel = Self(queue);
        (sys::set_descriptor_flags(queue, 1) == 0
            && change(
                queue,
                Event {
                    filter: USER,
                    flags: ADD | CLEAR,
                    ..Event::default()
                },
            ))
        .then_some(kernel)
    }

    pub(super) fn wake(&self) -> Wake {
        Wake { fd: self.0, signal }
    }

    pub(super) fn set(&self, fd: c_int, token: u64, old: u8, new: u8) -> bool {
        // A request with neither direction set wants only a hangup. Clear
        // ordinary data notifications in that case to avoid a hot loop.
        let read = |mask| match mask {
            4 => ADD | CLEAR,
            bits if bits & 1 != 0 => ADD,
            _ => 0,
        };
        let write = |mask: u8| if mask & 2 != 0 { ADD } else { 0 };
        for (filter, before, after) in [
            (READ, read(old), read(new)),
            (WRITE, write(old), write(new)),
        ] {
            if before == after {
                continue;
            }
            let mut event = Event {
                ident: fd as u64,
                filter,
                flags: DELETE,
                token,
                ..Event::default()
            };
            if before != 0 && !change(self.0, event) {
                return false;
            }
            if after != 0 {
                event.flags = after;
                if !change(self.0, event) {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn wait(
        &self,
        events: &mut [Event],
        ms: u32,
        mut notify: impl FnMut(u64, u8),
    ) -> bool {
        let time = sys::Timespec {
            seconds: (ms / 1000).into(),
            nanos: i64::from(ms % 1000) * 1_000_000,
        };
        // SAFETY: the output covers exactly the supplied count. The owning
        // driver holds the queue and its event buffer through the wait.
        let n = unsafe {
            kevent64(
                self.0,
                ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as c_int,
                0,
                &time,
            )
        };
        if n < 0 {
            return errno::get() == 4;
        }
        for event in &events[..n as usize] {
            if event.filter == USER {
                continue;
            }
            let mut flags = if event.filter == READ { 4 } else { 8 };
            if event.flags & (EOF | ERROR) != 0 {
                flags |= 16;
            }
            notify(event.token, flags);
        }
        true
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        close(self.0);
    }
}
