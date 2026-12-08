//! Broker access to an operator-selected, connected Unix stream.
use super::super::{broker_transport, deadline, errno, global::Global, sys};
use core::ffi::{c_int, c_void};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, Ordering};

#[path = "../../src/compiler/local_service_protocol.rs"]
#[allow(dead_code)]
mod protocol;

pub(crate) const EXCHANGE: u8 = 34;
pub(crate) const GRANT: u64 = 1 << 20;

#[derive(Clone, Copy)]
struct Service {
    fd: c_int,
    reply_limit: usize,
    busy: NonNull<AtomicBool>,
}

static SERVICE: Global<Option<Service>> = Global::new(None);
static END: Global<u64> = Global::new(0);
static USED: Global<bool> = Global::new(false);
static REPLY_LIMIT: Global<usize> = Global::new(0);
static AVAILABLE: Global<bool> = Global::new(false);
static LISTENING: Global<bool> = Global::new(false);
static USED_AT: Global<u64> = Global::new(0);
static RETIRED: Global<bool> = Global::new(false);

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn getpeername(fd: c_int, address: *mut c_void, length: *mut u32) -> c_int;
    fn malloc(length: usize) -> *mut c_void;
    fn free(address: *mut c_void);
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
    let Some(busy) = sys::map_shared(size_of::<AtomicBool>()) else {
        close(fd);
        return false;
    };
    let busy = busy.cast::<AtomicBool>();
    unsafe { busy.write(AtomicBool::new(false)) };
    SERVICE.set(Some(Service {
        fd,
        reply_limit,
        busy,
    }));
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
    let closed = close(service.fd) == 0;
    let unmapped = unsafe { munmap(service.busy.as_ptr().cast(), size_of::<AtomicBool>()) } == 0;
    closed && unmapped
}

// Once started, a round trip is unsafe to resume after an I/O failure or if
// the supervisor had to kill its broker. The shared flag survives that fork.
pub(crate) fn retire_interrupted() -> bool {
    if SERVICE
        .get()
        .is_some_and(|service| unsafe { service.busy.as_ref() }.load(Ordering::Acquire))
    {
        close_service()
    } else {
        true
    }
}

/// How long a listening program's exchange for one accepted connection may take.
const ACCEPTED_EXCHANGE_MS: u64 = 20_000;

/// The broker of a program that accepts its own connections: one exchange for this one.
pub(crate) fn accepted_by_broker() {
    LISTENING.set(true);
    if SERVICE.get().is_some() && begin_connection(ACCEPTED_EXCHANGE_MS) {
        USED.set(false);
    }
}

pub(super) fn begin_connection(milliseconds: u64) -> bool {
    if SERVICE.get().is_none() {
        return true;
    }
    let Some(now) = deadline::monotonic_ms() else {
        return false;
    };
    END.set(now.saturating_add(milliseconds));
    true
}

fn transfer(
    mut bytes: &mut [u8],
    mut io: impl FnMut(&mut [u8]) -> isize,
    fd: c_int,
    events: i16,
) -> bool {
    while !bytes.is_empty() {
        let Some(now) = deadline::monotonic_ms() else {
            return false;
        };
        let left = END.get().saturating_sub(now);
        if left == 0 {
            return false;
        }
        let got = io(bytes);
        if got > 0 && got as usize <= bytes.len() {
            bytes = &mut bytes[got as usize..];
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

fn send(fd: c_int, bytes: &mut [u8]) -> bool {
    #[cfg(target_os = "linux")]
    const FLAGS: c_int = 0x4000 | 0x40; // MSG_NOSIGNAL | MSG_DONTWAIT
    #[cfg(target_os = "macos")]
    const FLAGS: c_int = 0x80; // MSG_DONTWAIT, broker ignores SIGPIPE
    transfer(bytes, |part| sys::send(fd, part, FLAGS), fd, 4)
}

fn receive(fd: c_int, bytes: &mut [u8]) -> bool {
    #[cfg(target_os = "linux")]
    const DONTWAIT: c_int = 0x40;
    #[cfg(target_os = "macos")]
    const DONTWAIT: c_int = 0x80;
    transfer(bytes, |part| sys::recv(fd, part, DONTWAIT), fd, 1)
}

struct Buffer(NonNull<u8>, usize);

impl Buffer {
    fn new(length: usize) -> Option<Self> {
        Some(Self(
            NonNull::new(unsafe { malloc(length) })?.cast(),
            length,
        ))
    }

    fn bytes(&mut self) -> &mut [u8] {
        // malloc gives this buffer exclusive storage. Initialize it before
        // representing it as bytes.
        unsafe {
            self.0.as_ptr().write_bytes(0, self.1);
            core::slice::from_raw_parts_mut(self.0.as_ptr(), self.1)
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { free(self.0.as_ptr().cast()) };
    }
}

/// A listening program's broker after a round trip failed: the stream is closed, and each
/// later exchange is read and answered with nothing.
fn refuse_retired(channel: c_int, slot: u32, count: usize) -> bool {
    let mut header = [0u8; 8];
    if slot != 0 || count != header.len() || !broker_transport::witchy_broker_receive(channel, &mut header) {
        return false;
    }
    let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    let capacity = u32::from_be_bytes(header[4..].try_into().unwrap()) as usize;
    if protocol::exchange_cost(length, capacity, REPLY_LIMIT.get()).is_none() {
        return false;
    }
    let Some(mut request) = Buffer::new(length) else {
        return false;
    };
    broker_transport::witchy_broker_receive(channel, request.bytes())
        && broker_transport::witchy_broker_send(channel, &[0; 4])
}

pub(crate) fn relay(channel: c_int, slot: u32, count: usize) -> bool {
    let Some(service) = SERVICE.get() else {
        return RETIRED.get() && refuse_retired(channel, slot, count);
    };
    let mut header = [0u8; 8];
    if slot != 0
        || count != header.len()
        || USED.get()
        || !broker_transport::witchy_broker_receive(channel, &mut header)
    {
        return false;
    }
    USED.set(true);
    let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    let capacity = u32::from_be_bytes(header[4..].try_into().unwrap()) as usize;
    if protocol::exchange_cost(length, capacity, service.reply_limit).is_none() {
        return false;
    }
    let Some(mut request) = Buffer::new(length) else {
        return false;
    };
    let request = request.bytes();
    if !broker_transport::witchy_broker_receive(channel, request) {
        return false;
    }
    let busy = unsafe { service.busy.as_ref() };
    // A broker that serves one connection leaves the flag for its supervisor to see. The
    // broker of a listening program is the stream's only holder, and closes it itself.
    let answer = || {
        if LISTENING.get() && busy.load(Ordering::Acquire) {
            RETIRED.set(true);
            close_service();
        }
        broker_transport::witchy_broker_send(channel, &[0; 4])
    };
    if busy.swap(true, Ordering::AcqRel) {
        return answer();
    }
    let mut prefix = (length as u32).to_be_bytes();
    if !send(service.fd, &mut prefix)
        || !send(service.fd, request)
        || !receive(service.fd, &mut prefix)
    {
        return answer();
    }
    let Some(length) = protocol::reply_length(prefix, capacity) else {
        return answer();
    };
    let Some(mut reply) = Buffer::new(length) else {
        return answer();
    };
    let reply = reply.bytes();
    if !receive(service.fd, reply) {
        return answer();
    }
    busy.store(false, Ordering::Release);
    broker_transport::witchy_broker_send(channel, &prefix)
        && broker_transport::witchy_broker_send(channel, reply)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_local_service_exchange(
    handle: u64,
    request: *const u8,
    length: usize,
    reply: *mut u8,
    capacity: usize,
) -> u64 {
    // One exchange for the connection `main` was given, or for each one it has accepted.
    let accepted = broker_transport::accepted();
    if accepted != USED_AT.get() {
        USED_AT.set(accepted);
        USED.set(false);
    }
    if handle != GRANT || USED.get() {
        _exit(2);
    }
    USED.set(true);
    let Some(cost) = protocol::exchange_cost(length, capacity, REPLY_LIMIT.get()) else {
        return 0;
    };
    if !super::super::io_budget::try_charge_network(cost) || !AVAILABLE.get() {
        return 0;
    }
    let channel = super::super::file_reader::channel();
    let mut packet = [EXCHANGE, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    packet[4..8].copy_from_slice(&(length as u32).to_be_bytes());
    packet[8..].copy_from_slice(&(capacity as u32).to_be_bytes());
    let mut header = [0; 4];
    // The emitter supplies the admitted readable request and writable reply.
    // The request borrow ends before the reply is written.
    let request = unsafe { core::slice::from_raw_parts(request, length) };
    if !broker_transport::witchy_broker_send(channel, &packet)
        || !broker_transport::witchy_broker_send(channel, request)
        || !broker_transport::witchy_broker_receive(channel, &mut header)
    {
        _exit(2);
    }
    if header == [0; 4] {
        return 0;
    }
    let Some(length) = protocol::reply_length(header, capacity) else {
        _exit(2)
    };
    if !broker_transport::witchy_broker_receive(channel, unsafe {
        core::slice::from_raw_parts_mut(reply, length)
    }) {
        _exit(2);
    }
    length as u64
}

pub(crate) fn start_worker() -> bool {
    AVAILABLE.set(SERVICE.get().is_some());
    close_service()
}
