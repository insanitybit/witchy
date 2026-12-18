//! Native socket owners, group slots and scheduler waits. The launch
//! grants and numeric addresses are frozen before any thread starts. The
//! network lock protects the mutable tables, never a guest data transfer.
#[path = "hardware_trap.rs"]
mod hardware_trap;
#[path = "net_storage.rs"]
mod storage;
#[path = "net_reactor.rs"]
mod reactor;
#[path = "test_stream.rs"]
mod scripted;

use super::{
    global::{Global, State, Table}, io_state, net_access::{Endpoint, Stream, stream_operation},
    socket_primitives::{dial_succeeded, monotonic_ms, ready, start_dial}, threads,
};
use core::ffi::{CStr, c_int};
use reactor::{Driver, Source};
use storage::{List, Slab};

const SOCKET_CHUNK: usize = 16384;
const FIRST_SOCKET: u64 = 131072;
const SOCKET_INDICES: usize = 1 << 20;
const GENERATIONS: u64 = (GROUP_BASE - FIRST_SOCKET) / SOCKET_INDICES as u64;
const GROUP_BASE: u64 = 1 << 47;
const TIMER_BIT: u64 = 1 << 48;
const LISTENER: u64 = 512;
const LISTENER_SLOT: u64 = 16_777_215;
const IO: u64 = 5;
const WOULD_BLOCK: u64 = 7;
const REFUSED: u64 = 4;
const TIMED_OUT: u64 = 6;
const TOO_LARGE: u64 = 3;

fn socket_trap() -> ! { hardware_trap::trap() }

fn slot(handle: u64) -> usize {
    handle.wrapping_sub(FIRST_SOCKET) as usize % SOCKET_INDICES
}

#[derive(Clone, Copy)]
struct Connecting {
    endpoint: u32,
    deadline: u64,
}

struct Socket {
    source: Source,
    accepted: bool,
    /// A datagram socket: it takes the datagram operations and no other transfer.
    datagram: bool,
    grouped: bool,
    busy: bool,
    connecting: Option<Connecting>,
    failure: u64,
    queued: List<u8>,
}

static SOCKETS: State<Slab<Socket>> = State::new(Slab::new());

static REMOTES: Table<Endpoint, ENDPOINT_LIMIT> = Table::new(Endpoint::EMPTY);
static LISTENING: Global<c_int> = Global::new(-1);

fn listener_fd() -> c_int {
    LISTENING.get()
}

fn descriptor(token: u64) -> Option<Source> {
    if token == LISTENER {
        let fd = listener_fd();
        return (fd >= 0).then_some(Source { token, fd, attempt: 0 });
    }
    SOCKETS.with(|table| {
        let source = table.get(slot(token))?.source;
        (source.token == token && source.fd >= 0).then_some(source)
    })
}

fn operate(fd: c_int, op: Stream<'_>) -> c_int {
    let mut fd = fd;
    stream_operation(&[], -1, &mut fd, op)
}

fn flush(fd: c_int, queue: &mut List<u8>) -> bool {
    let mut offset = 0;
    while offset < queue.len() {
        let sent = operate(fd, Stream::Send { bytes: &queue[offset..], wait: true });
        if sent <= 0 {
            queue.truncate(0);
            return false;
        }
        offset += sent as usize;
    }
    queue.truncate(0);
    true
}

// Move the queue out before dropping the network lock. A table grow on
// another thread can then move every slot, including this reservation.
fn with_socket<R>(index: usize, f: impl FnOnce(c_int, &mut List<u8>) -> R) -> R {
    let (fd, mut queue) = SOCKETS.with(|table| {
        let socket = table.get_mut(index).unwrap();
        if socket.busy { socket_trap() }
        socket.busy = true;
        (socket.source.fd, core::mem::replace(&mut socket.queued, List::new()))
    });
    let result = threads::outside_network(|| f(fd, &mut queue));
    SOCKETS.with(|table| {
        let socket = table.get_mut(index).unwrap();
        socket.queued = queue;
        socket.busy = false;
    });
    result
}

fn socket_close(index: usize) -> u64 {
    // Invalidate the token before the descriptor can be reused. Pending
    // bytes and the detached descriptor belong to the closing thread.
    let mut socket = SOCKETS.with(|table| table.remove(index)).unwrap();
    reactor::changed();
    threads::outside_network(|| {
        let flushed = flush(socket.source.fd, &mut socket.queued);
        let closed = operate(socket.source.fd, Stream::Close);
        if !flushed || closed != 0 { IO } else { 0 }
    })
}

// The guest dispatcher validates the live socket and supplies a guest
// pointer for slice operations. Only the bounded transfer reaches the ABI.
unsafe fn transfer(queue: &mut List<u8>, fd: c_int, op: u64, operand: u64, count: u64) -> u64 {
    let transfer_error = |status| (if status == -4 { WOULD_BLOCK } else { IO }) << 32;
    if op == 4 {
        let Ok(byte) = u8::try_from(operand) else { socket_trap() };
        if queue.len() == SOCKET_CHUNK && !flush(fd, queue) { return IO; }
        return if queue.push(byte) { 0 } else { IO };
    }
    if op == 5 {
        if !flush(fd, queue) { return 257; }
        let mut byte = 0;
        let size = operate(fd, Stream::Receive { bytes: core::slice::from_mut(&mut byte), wait: true });
        return match size { ..0 => 257, 0 => 256, _ => u64::from(byte) };
    }
    let wait = !matches!(op, 12 | 13);
    if wait {
        if !flush(fd, queue) { return IO << 32; }
    } else if !queue.is_empty() {
        let sent = operate(fd, Stream::Send { bytes: queue, wait: false });
        if sent < 0 { return transfer_error(sent); }
        let left = queue.len() - sent as usize;
        queue.copy_within(sent as usize.., 0);
        queue.truncate(left);
        if left != 0 { return WOULD_BLOCK << 32; }
    }
    let len = count.min(SOCKET_CHUNK as u64) as usize;
    let bytes = if len == 0 { core::ptr::NonNull::dangling().as_ptr() } else { operand as usize as *mut u8 };
    if bytes.is_null() { return IO << 32; }
    // SAFETY: the guest dispatcher supplies a span of count bytes,
    // readable for send and writable for receive. len is at most count.
    let operation = unsafe {
        match op {
            7 | 12 => Stream::Send { bytes: core::slice::from_raw_parts(bytes, len), wait },
            8 | 13 => Stream::Receive { bytes: core::slice::from_raw_parts_mut(bytes, len), wait },
            _ => socket_trap(),
        }
    };
    let size = operate(fd, operation);
    if size < 0 { transfer_error(size) } else { size as u64 }
}

/// One datagram out or in on a connected datagram socket: `count | error << 32`. A send is
/// all of the bytes or none. A receive takes the next datagram, cut off at the span given,
/// and waits two seconds for one.
unsafe fn datagram_transfer(fd: c_int, op: u64, operand: u64, count: u64) -> u64 {
    const EINTR: c_int = 4;
    #[cfg(target_os = "macos")]
    const EAGAIN: c_int = 35;
    #[cfg(target_os = "linux")]
    const EAGAIN: c_int = 11;
    #[cfg(target_os = "macos")]
    const ECONNREFUSED: c_int = 61;
    #[cfg(target_os = "linux")]
    const ECONNREFUSED: c_int = 111;
    const WAIT_MS: c_int = 2000;
    let sending = op == DATAGRAM_SEND;
    if sending && count > DATAGRAM_LIMIT { return TOO_LARGE << 32; }
    let len = count.min(65_536) as usize;
    let bytes = if len == 0 { core::ptr::NonNull::dangling().as_ptr() } else { operand as usize as *mut u8 };
    if bytes.is_null() { return IO << 32; }
    let mut waited = false;
    loop {
        // SAFETY: the guest dispatcher supplies a span of count bytes, readable for a send
        // and writable for a receive. len is at most count.
        let result = unsafe {
            if sending { super::sys::send(fd, core::slice::from_raw_parts(bytes, len), 0) }
            else { super::sys::recv(fd, core::slice::from_raw_parts_mut(bytes, len), 0) }
        };
        if result >= 0 {
            let moved = result as usize;
            // A datagram is not sent in part; one longer than the span is cut off at it.
            return if sending && moved != len { IO << 32 } else { moved.min(len) as u64 };
        }
        match super::errno::get() {
            EINTR => {}
            EAGAIN if !waited => {
                waited = true;
                if super::socket_primitives::ready(fd, sending, WAIT_MS) != 1 { return TIMED_OUT << 32; }
            }
            EAGAIN => return TIMED_OUT << 32,
            // The peer said nothing listens there, in answer to an earlier datagram.
            ECONNREFUSED => return REFUSED << 32,
            _ => return IO << 32,
        }
    }
}

struct NetworkGroup {
    handle: u64,
    members: Slab<u64>,
    listener: bool,
}

const GROUP_SLOTS: usize = 64;
static GROUPS: State<[Option<NetworkGroup>; GROUP_SLOTS]> =
    State::new([const { None }; GROUP_SLOTS]);
static NEXT_GROUP: Global<u64> = Global::new(GROUP_BASE);

fn group_mut(groups: &mut [Option<NetworkGroup>], handle: u64) -> &mut NetworkGroup {
    groups[handle as usize % GROUP_SLOTS].as_mut()
        .filter(|g| g.handle == handle).unwrap_or_else(|| socket_trap())
}

fn socket_group(op: u64, handle: u64, operand: u64) -> u64 {
    GROUPS.with(|groups| {
        if op == 15 {
            for _ in 0..GROUP_SLOTS {
                let token = NEXT_GROUP.get();
                if token >= TIMER_BIT { break; }
                NEXT_GROUP.set(token + 1);
                let group = &mut groups[token as usize % GROUP_SLOTS];
                if group.is_none() {
                    *group = Some(NetworkGroup { handle: token, members: Slab::new(), listener: handle == LISTENER });
                    return token;
                }
            }
            socket_trap();
        }
        let group = group_mut(groups, handle);
        SOCKETS.with(|sockets| {
            let token = if op == 17 {
                group.members.remove(operand as usize).unwrap_or_else(|| socket_trap())
            } else { operand };
            let socket = sockets.get_mut(slot(token)).unwrap_or_else(|| socket_trap());
            if socket.source.token != token || socket.busy || socket.connecting.is_some() || socket.failure != 0 || socket.grouped != (op == 17) {
                socket_trap();
            }
            socket.grouped = op == 16;
            reactor::changed();
            if op == 17 { return token; }
            group.members.insert(SOCKET_INDICES, u64::MAX, |_, _| token)
                .unwrap_or_else(|| socket_trap()) as u64
        })
    })
}

fn socket_close_group(handle: u64) -> bool {
    let group = GROUPS.with(|groups| {
        let place = &mut groups[handle as usize % GROUP_SLOTS];
        if place.as_ref()?.handle == handle { place.take() } else { None }
    });
    let Some(group) = group else { return false };
    for &token in group.members.values() {
        socket_close(slot(token));
    }
    true
}

pub(super) fn shutdown() {
    reactor::shutdown();
    GROUPS.with(|groups| *groups = [const { None }; GROUP_SLOTS]);
    SOCKETS.with(|sockets| {
        for socket in sockets.values() {
            operate(socket.source.fd, Stream::Close);
        }
        *sockets = Slab::new();
    });
}

enum Target {
    Socket(Source, Option<u64>),
    Worker(u64),
    Timer(u64),
    Closed,
}

fn target(group: u64, index: u64) -> Target {
    unsafe extern "C" {
        fn witchy_timer_due(handle: u64, due: *mut u64) -> bool;
    }
    let token = if group == 0 {
        index
    } else {
        GROUPS.with(|groups| {
            let group = group_mut(groups, group);
            if index == LISTENER_SLOT {
                if !group.listener { socket_trap(); }
                LISTENER
            } else {
                group.members.get(index as usize).copied().unwrap_or(0)
            }
        })
    };
    if token == LISTENER {
        return descriptor(token).map_or(Target::Closed, |source| Target::Socket(source, None));
    }
    if group == 0 && threads::workers::is_event(token) {
        return Target::Worker(token);
    }
    if group == 0 && token >= TIMER_BIT {
        let mut due = 0;
        // SAFETY: one initialized writable deadline.
        if unsafe { witchy_timer_due(token, &mut due) } {
            return Target::Timer(due);
        }
    }
    SOCKETS.with(|table| {
        let Some(socket) = table.get(slot(token)) else { return Target::Closed };
        if socket.source.token != token || socket.grouped != (group != 0) || socket.source.fd < 0 {
            return Target::Closed;
        }
        Target::Socket(socket.source, socket.connecting.map(|c| c.deadline))
    })
}

// The dispatcher supplies writable guest entries. No shared table or
// reference to a socket stays borrowed during a blocking wait.
unsafe fn socket_poll<const SCRIPTED: bool>(entries: *mut u64, count: u64, group: u64) -> u64 {
    if group != 0 {
        GROUPS.with(|groups| { group_mut(groups, group); });
    }
    if count == 0 { return 0; }
    if count > 8193 { socket_trap(); }
    // SAFETY: the guest supplies an exclusive slice of count entries.
    let entries = unsafe { core::slice::from_raw_parts_mut(entries, count as usize) };
    if group == 0 && entries.iter().all(|entry| *entry == 0) {
        return 0;
    }
    // User events can coalesce or refer to a different socket or team.
    // Recheck them against the original deadline, including after EINTR.
    let until = monotonic_ms() + 5000;
    let mut timeout = 5000;
    loop {
        let ready = poll_once::<SCRIPTED>(entries, group, timeout);
        if ready != 0 || (group == 0 && threads::workers::channels_idle(entries, false)) {
            return ready;
        }
        let left = until.saturating_sub(monotonic_ms());
        if left == 0 {
            return 0;
        }
        timeout = left as u32;
    }
}

fn poll_once<const SCRIPTED: bool>(entries: &mut [u64], group: u64, mut timeout: u32) -> u64 {
    unsafe extern "C" {
        safe fn witchy_clock_now_ms(grant: u64) -> u64;
    }
    use threads::workers;
    const CLOCK: u64 = 16;
    let reusable = !SCRIPTED && entries.len() >= 32;
    let mut driver = None;
    if reusable && let Some(mut previous) = Driver::idle() {
        if let Some(ready) = previous.reuse(entries, group, timeout) {
            previous.recycle();
            return ready;
        }
        driver = Some(previous);
    }
    let mut has_worker = false;
    let mut has_socket = false;
    let mut timer = None;
    let mut dial = u64::MAX;
    for &entry in entries.iter() {
        if entry == 0 && group == 0 { continue; }
        // A virtual socket contributes its next wake to the same clock as
        // the timers. A real descriptor or busy worker still prevents a jump.
        if SCRIPTED && group == 0 && scripted::owns(entry >> 8) {
            if let Some(due) = scripted::wake(entry) {
                timer = Some(due.min(timer.unwrap_or(due)));
            }
            continue;
        }
        match target(group, entry >> 8) {
            Target::Socket(source, deadline) => {
                has_socket = true;
                if !driver.get_or_insert_with(Driver::take).request(source, entry as u8) {
                    socket_trap();
                }
                if let Some(due) = deadline { dial = dial.min(due); }
            }
            Target::Timer(due) => timer = Some(due.min(timer.unwrap_or(due))),
            Target::Worker(ticket) => {
                has_worker = true;
                if workers::flags(ticket) != 0 { timeout = 0; }
            }
            Target::Closed => timeout = 0,
        }
    }
    if let Some(timer) = timer && timeout != 0 && super::clock_random::pinned() {
        // Nothing but time can end this wait, so time moves to the soonest
        // timer. A socket or worker can still answer first: while one is
        // pending the clock stands still, so no timeout overtakes real work.
        if !has_socket && (!has_worker || workers::channels_idle(entries, true)) {
            super::clock_random::advance_to(timer);
            timeout = 0;
        } else if timer <= witchy_clock_now_ms(CLOCK) {
            timeout = 0;
        }
    } else if let Some(timer) = timer && timeout != 0 {
        timeout = timer.saturating_sub(witchy_clock_now_ms(CLOCK)).min(timeout.into()) as u32;
    }
    if dial != u64::MAX && timeout != 0 {
        timeout = dial.saturating_sub(monotonic_ms()).min(timeout.into()) as u32;
    }
    if has_socket {
        let cache = (reusable && timeout != 0 && dial == u64::MAX
            && !has_worker && timer.is_none()).then_some(group);
        if !driver.as_mut().unwrap().wait(entries, has_worker, timeout, cache) { socket_trap(); }
    } else if timeout != 0 {
        if has_worker {
            let clock = timer.is_some() && super::clock_random::pinned();
            threads::outside_network(|| workers::wait(entries, timeout, clock));
        } else if timer.is_some() {
            threads::outside_network(|| super::sys::nanosleep(&super::sys::Timespec {
                seconds: i64::from(timeout / 1000),
                nanos: i64::from(timeout % 1000) * 1_000_000,
            }));
        }
    }
    let now = if timer.is_none() { 0 } else { witchy_clock_now_ms(CLOCK) };
    let elapsed = if dial == u64::MAX { 0 } else { monotonic_ms() };
    let mut ready = 0;
    for entry in entries {
        if *entry == 0 && group == 0 { continue; }
        if SCRIPTED && group == 0 && scripted::owns(*entry >> 8) {
            let flags = scripted::flags(*entry);
            *entry = (*entry & !28) | flags;
            ready += u64::from(flags != 0);
            continue;
        }
        let flags = match target(group, *entry >> 8) {
            Target::Socket(_, Some(due)) if elapsed >= due => 16,
            Target::Socket(source, _) => {
                let flags = driver.as_ref().map_or(16, |d| d.flags(source));
                u64::from(flags) & (16 | ((*entry & 3) << 2))
            }
            Target::Timer(due) => if now >= due { 4 } else { 0 },
            Target::Worker(ticket) => workers::flags(ticket),
            Target::Closed => 16,
        };
        *entry = (*entry & !28) | flags;
        ready += u64::from(flags != 0);
    }
    if let Some(driver) = driver { driver.recycle(); }
    ready
}

// Try the launcher's numeric answers in order. No resolution or blocking
// connect occurs in a task. Each attempt gets the synchronous five seconds.
fn next_address(endpoint: u32, start: u8) -> Option<(c_int, u8, Option<Connecting>)> {
    let remote = REMOTES.get(endpoint as usize)?;
    for i in start as usize..remote.count as usize {
        let address = &remote.addresses[i].0[..remote.lengths[i] as usize];
        if let Some((fd, pending)) = start_dial(address) {
            let connecting = pending.then(|| Connecting { endpoint, deadline: monotonic_ms() + 5000 });
            return Some((fd, i as u8, connecting));
        }
    }
    None
}

fn connection_status(index: usize, source: Source, pending: Connecting) -> u64 {
    // The reservation stays busy across the probe. No table index
    // becomes a borrowed pointer across an unlocked call.
    let status = threads::outside_network(|| {
        let result = ready(source.fd, true, 0);
        if (result == 0 && monotonic_ms() < pending.deadline)
            || (result < 0 && super::errno::get() == 4)
        {
            WOULD_BLOCK
        } else if result == 1 && dial_succeeded(source.fd) {
            0
        } else if result == 0 {
            TIMED_OUT
        } else {
            REFUSED
        }
    });
    if status == 0 || status == WOULD_BLOCK {
        SOCKETS.with(|table| {
            let socket = table.get_mut(index).unwrap();
            if status == 0 { socket.connecting = None; }
            socket.busy = false;
        });
        return status;
    }
    // A raw poll may name this handle without holding its owner. Keep
    // the previous descriptor installed until the next attempt is ready.
    let next = threads::outside_network(|| next_address(pending.endpoint, source.attempt + 1));
    let result = SOCKETS.with(|table| {
        let socket = table.get_mut(index).unwrap();
        socket.busy = false;
        if let Some((fd, attempt, next)) = next {
            socket.source.fd = fd;
            socket.source.attempt = attempt;
            socket.connecting = next;
            if next.is_some() { WOULD_BLOCK } else { 0 }
        } else {
            socket.source.fd = -1;
            socket.connecting = None;
            socket.failure = status;
            status
        }
    });
    reactor::changed();
    threads::outside_network(|| operate(source.fd, Stream::Close));
    result
}

fn socket_open(op: u64, endpoint: u32) -> u64 {
    let accepted = matches!(op, 9 | 11);
    let (fd, attempt, connecting) = if op == 14 {
        let Some(started) = threads::outside_network(|| next_address(endpoint, 0)) else { return FAILED_HANDLE + REFUSED };
        started
    } else {
        let mut fd = -1;
        let status = if accepted {
            let listener = listener_fd();
            let accept = || stream_operation(&[], listener, &mut fd, Stream::Accept { wait: op == 9 });
            threads::outside_network(accept)
        } else {
            let Some(remote) = REMOTES.get(endpoint as usize) else {
                return FAILED_HANDLE + REFUSED;
            };
            if op == DATAGRAM {
                // The first of the launcher's numeric answers that a socket can be made for.
                fd = threads::outside_network(|| {
                    remote.addresses.iter().zip(&remote.lengths).take(remote.count as usize)
                        .filter_map(|(address, &len)| address.0.get(..len as usize))
                        .map(super::socket_primitives::witchy_io_datagram)
                        .find(|&made| made >= 0)
                        .unwrap_or(-1)
                });
                if fd < 0 { return FAILED_HANDLE + IO; }
                0
            } else {
                threads::outside_network(|| stream_operation(&[remote], -1, &mut fd, Stream::Connect(0)))
            }
        };
        if status != 0 {
            return FAILED_HANDLE + match status {
                -3 if op == 9 => TIMED_OUT,
                -3 => WOULD_BLOCK,
                _ if accepted => IO,
                _ => REFUSED,
            };
        }
        (fd, 0, None)
    };
    // The descriptor stays local until installed, including across unlocked
    // blocking calls. A refused table grow must close the unclaimed fd.
    let handle = SOCKETS.with(|table| {
        let index = table.insert(SOCKET_INDICES, GENERATIONS, |index, generation| {
            let token = FIRST_SOCKET + generation * SOCKET_INDICES as u64 + index as u64;
            Socket {
                source: Source { token, fd, attempt },
                accepted, datagram: op == DATAGRAM, grouped: false, busy: false, connecting, failure: 0, queued: List::new(),
            }
        })?;
        Some(table.get(index)?.source.token)
    });
    if let Some(handle) = handle {
        if accepted {
            // Local-service accounting shares state with non-network grants.
            threads::outside_network(|| threads::locked(super::io_calls::accepted_connection));
        }
        handle
    } else {
        operate(fd, Stream::Close);
        FAILED_HANDLE + TOO_LARGE
    }
}

const NET: u64 = 4;
/// The operations of a datagram socket: make one for the address spelled, send one, take one.
const DATAGRAM: u64 = 22;
const DATAGRAM_SEND: u64 = 23;
const DATAGRAM_RECEIVE: u64 = 24;
/// The most a datagram holds over IPv4: 65535 less the IP and UDP headers.
const DATAGRAM_LIMIT: u64 = 65_507;
const FIRST_NARROWED: u64 = 65_536;
const ENDPOINT_LIMIT: usize = 16;
const FAILED_HANDLE: u64 = 8;

#[derive(Clone, Copy)]
struct PendingAddress {
    bytes: [u8; 256],
    len: usize,
}

static ADDRESSES: State<[PendingAddress; ENDPOINT_LIMIT + 1]> = State::new(
    [PendingAddress {
        bytes: [0; 256],
        len: 0,
    }; ENDPOINT_LIMIT + 1],
);

/// Adds a byte to the address being spelled at `index`. One past the room is dropped.
fn push_address_byte(index: usize, byte: u8) {
    ADDRESSES.with(|addresses| {
        let address = &mut addresses[index];
        if let Some(out) = address.bytes.get_mut(address.len) {
            *out = byte;
            address.len += 1;
        }
    })
}

/// Ends the address being spelled at `index` and gives a copy of it with one
/// NUL, at `len`. None when it filled the room or holds a NUL.
fn take_address(index: usize) -> Option<PendingAddress> {
    ADDRESSES.with(|addresses| {
        let address = &mut addresses[index];
        let len = core::mem::take(&mut address.len);
        if len >= address.bytes.len() || address.bytes.iter().take(len).any(|&byte| byte == 0) {
            return None;
        }
        address.bytes[len] = 0;
        Some(PendingAddress {
            bytes: address.bytes,
            len,
        })
    })
}

pub(super) fn listener_address(host_port: &core::ffi::CStr, port: u16, output: &mut [u8]) -> usize {
    let bytes = host_port.to_bytes();
    let Some(separator) = bytes.iter().rposition(|&byte| byte == b':') else {
        return 0;
    };
    let Some(host) = bytes.get(..separator) else {
        return 0;
    };
    let bracket = !host.starts_with(b"[") && host.iter().any(|&byte| byte == b':');
    let mut digits = [0; 5];
    let mut remaining = port;
    let mut digit_count = 0;
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (remaining % 10) as u8;
        digit_count += 1;
        remaining /= 10;
        if remaining == 0 {
            break;
        }
    }
    let length = host.len() + 1 + digit_count + if bracket { 2 } else { 0 };
    if output.len() < length {
        return 0;
    }
    let prefix = bracket.then_some(b'[');
    let suffix = bracket.then_some(b']');
    let address = prefix
        .into_iter()
        .chain(host.iter().copied())
        .chain(suffix)
        .chain(core::iter::once(b':'))
        .chain(digits.into_iter().skip(5 - digit_count));
    for (out, byte) in output.iter_mut().zip(address) {
        *out = byte;
    }
    length
}

#[derive(Clone, Copy)]
struct NetworkConfig {
    channel: c_int,
    endpoint_count: usize,
    listener: Option<&'static CStr>,
    port: u16,
}

static NETWORK: Global<NetworkConfig> = Global::new(NetworkConfig {
    channel: -1,
    endpoint_count: 0,
    listener: None,
    port: 0,
});

// The launcher binds once, before entering the guest.
// The endpoints are the first `endpoint_count` of the launcher's table.
pub(super) fn configure_network(
    channel: c_int,
    endpoint_count: usize,
    listener: Option<&'static CStr>,
    port: u16,
) {
    // Guest file operations may borrow Io mutably. Snapshot only the
    // immutable facts needed by the network before entering guest code.
    LISTENING.set(io_state::with(|io| io.listener()).unwrap_or(-1));
    REMOTES.clear();
    for index in 0..endpoint_count {
        let remote = io_state::with(|io| io.endpoint(index as u32)).flatten()
            .unwrap_or_else(|| socket_trap());
        if !REMOTES.push(remote) { socket_trap(); }
    }
    NETWORK.set(NetworkConfig {
        channel,
        endpoint_count,
        listener,
        port,
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_native_net(op: u64, handle: u64, operand: u64, count: u64) -> u64 {
    threads::network(|| unsafe { net_operation(op, handle, operand, count) })
}

unsafe fn net_operation(op: u64, handle: u64, operand: u64, count: u64) -> u64 {
    use super::endpoint_resolve::witchy_net_same_endpoint;
    use super::net_access::launch_endpoint;
    let NetworkConfig {
        channel,
        endpoint_count,
        listener,
        port,
    } = NETWORK.get();
    // `memory.poll`: the runtime's wait, with no grant to show. Its entries name
    // only what the tables here hold, so it reaches nothing the program lacks.
    if op == 19 {
        if handle != 0 {
            socket_trap();
        }
        return unsafe { socket_poll::<false>(operand as *mut u64, count, 0) };
    }
    if channel < 0 || endpoint_count > ENDPOINT_LIMIT {
        socket_trap();
    }
    let narrowed = handle
        .checked_sub(FIRST_NARROWED)
        .filter(|index| *index < endpoint_count as u64);
    let net = (handle == NET && endpoint_count != 0) || narrowed.is_some();
    let listening = listener.is_some();
    let listener_grant = handle == LISTENER && listening;
    let failed = handle > FAILED_HANDLE && handle <= FAILED_HANDLE + 7;
    match op {
        0..=2 | 14 | 20 | 21 | DATAGRAM => {
            if !net {
                socket_trap();
            }
            let index = narrowed.map_or(0, |index| index as usize + 1);
            if op == 0 {
                let byte = u8::try_from(operand).unwrap_or_else(|_| socket_trap());
                push_address_byte(index, byte);
                return 0;
            }
            // The native library always supplies one complete address.
            // Keep byte staging only for callers of the original raw ABI.
            let address = if matches!(op, 14 | 20 | 21) {
                if count == 0 || count >= 256 || operand == 0 {
                    return FAILED_HANDLE + 1;
                }
                let len = count as usize;
                let mut bytes = [0; 256];
                // SAFETY: the compiler supplies a readable byte slice for this call.
                bytes[..len].copy_from_slice(unsafe { core::slice::from_raw_parts(operand as *const u8, len) });
                PendingAddress { bytes, len }
            } else if let Some(address) = take_address(index) {
                address
            } else {
                return FAILED_HANDLE + 1;
            };
            let Ok(candidate) = CStr::from_bytes_with_nul(&address.bytes[..=address.len]) else {
                return FAILED_HANDLE + 1;
            };
            let span = narrowed.map_or(0..endpoint_count, |index| {
                let index = index as usize;
                index..index + 1
            });
            let endpoint = span.into_iter().find(|&index| {
                launch_endpoint(index)
                    .is_some_and(|configured| witchy_net_same_endpoint(candidate, configured))
            });
            let Some(endpoint) = endpoint else {
                return FAILED_HANDLE + 1;
            };
            return if matches!(op, 1 | 20) {
                FIRST_NARROWED + endpoint as u64
            } else {
                socket_open(op, endpoint as u32)
            };
        }
        9 | 11 if listener_grant => return socket_open(op, 0),
        9 | 11 => socket_trap(),
        18 => {
            if handle == 0 {
                socket_trap();
            }
            return unsafe { socket_poll::<false>(operand as *mut u64, count, handle) };
        }
        15 if !(net || listener_grant) => socket_trap(),
        15..=17 => return socket_group(op, handle, operand),
        6 if socket_close_group(handle) || net || failed => return 0,
        _ => {}
    }
    if op == 3 {
        if net { return 0; }
        if failed { return handle - FAILED_HANDLE; }
    }
    let index = slot(handle);
    let (accepted, source, pending, failure) = SOCKETS.with(|table| {
        let socket = table.get_mut(index).unwrap_or_else(|| socket_trap());
        if socket.source.token != handle || socket.grouped || socket.busy { socket_trap(); }
        // A datagram socket is no stream, and a stream no datagram socket: either may be
        // asked its status and closed.
        if !matches!(op, 3 | 6) && socket.datagram != matches!(op, DATAGRAM_SEND | DATAGRAM_RECEIVE) { socket_trap(); }
        if !matches!(op, 3 | 6) && (socket.connecting.is_some() || socket.failure != 0) {
            socket_trap();
        }
        if op == 3 && socket.connecting.is_some() { socket.busy = true; }
        (socket.accepted, socket.source, socket.connecting, socket.failure)
    });
    match op {
        3 => pending.map_or(failure, |p| connection_status(index, source, p)),
        4 | 5 | 7 | 8 | 12 | 13 => with_socket(index, |fd, queue| {
            // SAFETY: the guest supplied the span for this transfer.
            unsafe { transfer(queue, fd, op, operand, count) }
        }),
        DATAGRAM_SEND | DATAGRAM_RECEIVE => with_socket(index, |fd, _| {
            // SAFETY: the guest supplied the span for this transfer.
            unsafe { datagram_transfer(fd, op, operand, count) }
        }),
        6 => socket_close(index),
        10 if accepted && count != 0 => {
            let Some(endpoint) = listener else { return 0 };
            // The guest ABI supplies a writable span. Limit it to the maximum
            // bytes this operation could write before constructing a slice.
            let capacity = count.min(endpoint.to_bytes().len() as u64 + 8) as usize;
            let output = unsafe { core::slice::from_raw_parts_mut(operand as *mut u8, capacity) };
            listener_address(endpoint, port, output) as u64
        }
        10 => 0,
        _ => socket_trap(),
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// The listener's address is written whole or not at all: the host up to
    /// its last colon, a colon and the port in decimal, with brackets round a
    /// host that holds a colon and does not open with one. It is written
    /// exactly when the text has a colon and the buffer has room. This holds
    /// for every port, host text of up to five bytes and buffer of up to
    /// twelve, the longest such address.
    #[kani::proof]
    #[kani::unwind(14)]
    fn a_listener_address_fits_its_buffer() {
        let mut text: [u8; 6] = kani::any();
        text[5] = 0;
        let Ok(host_port) = core::ffi::CStr::from_bytes_until_nul(&text) else {
            return;
        };
        let port: u16 = kani::any();
        let mut buffer = [0u8; 12];
        let room: usize = kani::any();
        kani::assume(room <= buffer.len());
        let length = listener_address(host_port, port, &mut buffer[..room]);
        let bytes = host_port.to_bytes();
        let digits = match port {
            0..=9 => 1,
            10..=99 => 2,
            100..=999 => 3,
            1000..=9999 => 4,
            _ => 5,
        };
        // What the address should be, worked out from the text alone.
        let mut last = None;
        let mut earlier = false;
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] == b':' {
                earlier |= last.is_some();
                last = Some(at);
            }
            at += 1;
        }
        let Some(host) = last else {
            assert_eq!(length, 0);
            return;
        };
        let bracketed = earlier && bytes[0] != b'[';
        let whole = host + 1 + digits + 2 * usize::from(bracketed);
        kani::cover!(
            length == 0 && room == 5 && bytes.len() == 5 && bytes[3] == b':',
            "no room"
        );
        if room < whole {
            assert_eq!(length, 0);
            let index: usize = kani::any();
            kani::assume(index < buffer.len());
            assert_eq!(buffer[index], 0);
            return;
        }
        assert_eq!(length, whole);
        kani::cover!(bracketed, "a bare IPv6 host gains brackets");
        kani::cover!(port == u16::MAX);
        let colon = length - digits - 1;
        assert_eq!(buffer[colon], b':');
        let mut value = 0u32;
        let mut at = colon + 1;
        while at < length {
            assert!(buffer[at].is_ascii_digit());
            value = value * 10 + u32::from(buffer[at] - b'0');
            at += 1;
        }
        assert_eq!(value, u32::from(port));
        if bracketed {
            assert_eq!(buffer[0], b'[');
            assert_eq!(buffer[colon - 1], b']');
        }
        let index: usize = kani::any();
        kani::assume(index < host);
        assert_eq!(buffer[index + usize::from(bracketed)], bytes[index]);
    }
}
