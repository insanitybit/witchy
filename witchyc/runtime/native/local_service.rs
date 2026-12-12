//! Spawner access to an operator-selected, connected Unix stream.
use super::super::{io_calls, deadline, errno, global::Global, sys};
use core::ffi::{c_int, c_void};


#[path = "../../src/compiler/local_service_protocol.rs"]
#[allow(dead_code)]
mod protocol;

pub(crate) const GRANT: u64 = 1 << 20;

#[derive(Clone, Copy)]
struct Service {
    fd: c_int,
}

static SERVICE: Global<Option<Service>> = Global::new(None);
static END: Global<u64> = Global::new(0);
static USED: Global<bool> = Global::new(false);
/// The runtime's own record that this connection's exchange was served.
static EXCHANGE_SERVED: Global<bool> = Global::new(false);
static REPLY_LIMIT: Global<usize> = Global::new(0);
static AVAILABLE: Global<bool> = Global::new(false);
static USED_AT: Global<u64> = Global::new(0);
static RETIRED: Global<bool> = Global::new(false);

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
    fn getpeername(fd: c_int, address: *mut c_void, length: *mut u32) -> c_int;
    safe fn _exit(status: c_int) -> !;
}

fn is_unix_stream(fd: c_int) -> bool {
    #[cfg(target_os = "linux")]
    const SOCKET_TYPE: (c_int, c_int) = (1, 3);
    #[cfg(target_os = "macos")]
    const SOCKET_TYPE: (c_int, c_int) = (0xffff, 0x1008);
    let mut kind = 0;
    if sys::getsockopt_int(fd, SOCKET_TYPE.0, SOCKET_TYPE.1, &mut kind) != 0 || kind != 1 {
        return false;
    }
    let unix = |peer: bool| {
        let mut storage = [0u8; 128];
        let mut size = storage.len() as u32;
        let status = if peer {
            unsafe { getpeername(fd, storage.as_mut_ptr().cast(), &mut size) }
        } else {
            sys::getsockname(fd, &mut storage, &mut size)
        };
        if status != 0 || size < 2 {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            u16::from_ne_bytes([storage[0], storage[1]]) == 1
        }
        #[cfg(target_os = "macos")]
        {
            storage[1] == 1
        }
    };
    unix(false) && unix(true)
}

pub(crate) fn bind(fd: c_int, reply_limit: usize) -> bool {
    if fd < 0 {
        return false;
    }
    if SERVICE.get().is_some()
        || !(1..=protocol::MAX_REPLY_LIMIT).contains(&reply_limit)
        || !is_unix_stream(fd)
    {
        close(fd);
        return false;
    }
    SERVICE.set(Some(Service { fd }));
    REPLY_LIMIT.set(reply_limit);
    true
}

pub(crate) fn descriptor() -> c_int {
    SERVICE.get().map_or(-1, |service| service.fd)
}

fn close_service() -> bool {
    let Some(service) = SERVICE.get() else {
        return true;
    };
    SERVICE.set(None);
    close(service.fd) == 0
}

/// How long a listening program's exchange for one accepted connection may take.
const ACCEPTED_EXCHANGE_MS: u64 = 20_000;

/// The program accepted a connection: it has one exchange for it.
pub(crate) fn accepted_connection() {
    if SERVICE.get().is_some() && begin_connection(ACCEPTED_EXCHANGE_MS) {
        EXCHANGE_SERVED.set(false);
    }
}

fn begin_connection(milliseconds: u64) -> bool {
    if SERVICE.get().is_none() {
        return true;
    }
    let Some(now) = deadline::monotonic_ms() else {
        return false;
    };
    END.set(now.saturating_add(milliseconds));
    true
}

/// Move `length` bytes: `io(done)` transfers what follows the first `done`.
fn transfer(
    length: usize,
    mut io: impl FnMut(usize) -> isize,
    fd: c_int,
    events: i16,
) -> bool {
    let mut done = 0;
    while done < length {
        let Some(now) = deadline::monotonic_ms() else {
            return false;
        };
        let left = END.get().saturating_sub(now);
        if left == 0 {
            return false;
        }
        let got = io(done);
        if got > 0 && got as usize <= length - done {
            done += got as usize;
            continue;
        }
        if got >= 0 {
            return false;
        }
        const EINTR: c_int = 4;
        #[cfg(target_os = "linux")]
        const WOULD_BLOCK: c_int = 11;
        #[cfg(target_os = "macos")]
        const WOULD_BLOCK: c_int = 35;
        match errno::get() {
            EINTR => continue,
            WOULD_BLOCK => {
                let mut wait = [sys::PollFd {
                    fd,
                    events,
                    returned: 0,
                }];
                let ready = sys::poll(&mut wait, left.min(c_int::MAX as u64) as c_int);
                if ready > 0 || (ready < 0 && errno::get() == EINTR) {
                    continue;
                }
                return false;
            }
            _ => return false,
        }
    }
    true
}

fn send(fd: c_int, bytes: &[u8]) -> bool {
    #[cfg(target_os = "linux")]
    const FLAGS: c_int = 0x4000 | 0x40; // MSG_NOSIGNAL | MSG_DONTWAIT
    #[cfg(target_os = "macos")]
    const FLAGS: c_int = 0x80; // MSG_DONTWAIT; the runtime ignores SIGPIPE
    transfer(bytes.len(), |done| sys::send(fd, &bytes[done..], FLAGS), fd, 4)
}

fn receive(fd: c_int, bytes: &mut [u8]) -> bool {
    #[cfg(target_os = "linux")]
    const DONTWAIT: c_int = 0x40;
    #[cfg(target_os = "macos")]
    const DONTWAIT: c_int = 0x80;
    let length = bytes.len();
    transfer(length, |done| sys::recv(fd, &mut bytes[done..], DONTWAIT), fd, 1)
}

/// One round trip with the service: `request` out, the reply into `reply`.
/// The reply's length, or `None` when the round trip failed. A failed round
/// trip leaves the stream at an unknown place in the protocol, so the
/// service is closed and every later exchange answers with nothing.
fn round_trip(request: &[u8], reply: &mut [u8]) -> Option<usize> {
    let service = SERVICE.get()?;
    let failed = || {
        RETIRED.set(true);
        close_service();
        None
    };
    let mut prefix = (request.len() as u32).to_be_bytes();
    if !send(service.fd, &prefix) || !send(service.fd, request) || !receive(service.fd, &mut prefix) {
        return failed();
    }
    let Some(length) = protocol::reply_length(prefix, reply.len()) else {
        return failed();
    };
    if !receive(service.fd, &mut reply[..length]) {
        return failed();
    }
    Some(length)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_local_service_exchange(
    handle: u64,
    request: *const u8,
    length: usize,
    reply: *mut u8,
    capacity: usize,
) -> u64 {
    // One exchange for each connection the program has accepted.
    let accepted = io_calls::accepted();
    if accepted != USED_AT.get() {
        USED_AT.set(accepted);
        USED.set(false);
    }
    if handle != GRANT || USED.get() {
        _exit(2);
    }
    USED.set(true);
    let Some(_) = protocol::exchange_cost(length, capacity, REPLY_LIMIT.get()) else {
        return 0;
    };
    if !AVAILABLE.get() {
        return 0;
    }
    // SAFETY: the emitter supplies the admitted readable request and writable
    // reply, which do not overlap.
    let (request, reply) = unsafe {
        (core::slice::from_raw_parts(request, length), core::slice::from_raw_parts_mut(reply, capacity))
    };
    round_trip(request, reply).map_or(0, |length| length as u64)
}

/// The program holds the service in this process.
pub(crate) fn start_worker() -> bool {
    AVAILABLE.set(SERVICE.get().is_some());
    true
}
