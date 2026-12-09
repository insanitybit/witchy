//! The guest's network ABI: its sockets, groups and readiness polls, carried over the
//! broker channel.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use super::global::{Global, State};
use core::ffi::{CStr, c_int};

const SOCKET_SLOTS: usize = 16;
const SOCKET_CHUNK: usize = 16384;
/// The first socket token. Tokens count up from here, clear of the grant handles.
const FIRST_SOCKET: u64 = 131072;

// The guest's one thread is the table's only user.
#[derive(Clone, Copy)]
struct NativeSocket {
    handle: u64,
    queued_length: usize,
    accepted: bool,
    grouped: bool,
    queued: [u8; SOCKET_CHUNK],
}

unsafe extern "C" {
    safe fn witchy_net_close(channel: c_int, slot: u32) -> c_int;
}

const SOCKET_IO_ERROR: c_int = 5;

impl NativeSocket {
    const EMPTY: Self = Self {
        handle: 0,
        queued_length: 0,
        accepted: false,
        grouped: false,
        queued: [0; SOCKET_CHUNK],
    };

    fn flush(&mut self, channel: c_int, slot: u32) -> c_int {
        if self.queued_length > self.queued.len() {
            return SOCKET_IO_ERROR;
        }
        super::broker_transport::witchy_net_flush_queue(
            channel,
            slot,
            &self.queued,
            &mut self.queued_length,
        )
    }
}

// A use of the table may wait on the broker channel, which is a blocking read
// or write: no task is switched and no guest code runs inside one. No signal or
// exit handler reaches the table.
static SOCKETS: State<[NativeSocket; SOCKET_SLOTS]> =
    State::new([NativeSocket::EMPTY; SOCKET_SLOTS]);

/// The token of the socket in `slot`, and whether it is in a group. A slot past
/// the table reads as empty.
fn socket_state(slot: usize) -> (u64, bool) {
    SOCKETS.with(|sockets| {
        sockets
            .get(slot)
            .map_or((0, false), |socket| (socket.handle, socket.grouped))
    })
}

/// Must not be called inside a use of the socket table.
fn socket_close(channel: c_int, slot: u32) -> c_int {
    SOCKETS.with(|sockets| {
        let Some(socket) = sockets.get_mut(slot as usize) else {
            return SOCKET_IO_ERROR;
        };
        let flushed = socket.flush(channel, slot);
        let closed = witchy_net_close(channel, slot);
        socket.handle = 0;
        socket.accepted = false;
        socket.grouped = false;
        if flushed != 0 || closed != 0 {
            SOCKET_IO_ERROR
        } else {
            0
        }
    })
}

// The guest dispatcher validates the live socket and supplies a guest
// pointer for slice operations. Only the bounded transfer reaches the ABI.
// Must not be called inside a use of the socket table.
unsafe fn socket_transfer(channel: c_int, slot: u32, op: u64, operand: u64, count: u64) -> u64 {
    SOCKETS.with(|sockets| {
        let Some(socket) = sockets.get_mut(slot as usize) else {
            socket_trap()
        };
        // SAFETY: the caller's promise about `operand` and `count`.
        unsafe { transfer(socket, channel, slot, op, operand, count) }
    })
}

/// As `socket_transfer`, on the socket that `slot` names.
unsafe fn transfer(
    socket: &mut NativeSocket,
    channel: c_int,
    slot: u32,
    op: u64,
    operand: u64,
    count: u64,
) -> u64 {
    unsafe extern "C" {
        safe fn witchy_network_remaining() -> u64;
        safe fn witchy_network_charge(bytes: usize);
    }
    use super::broker_transport::{
        witchy_net_receive, witchy_net_send, witchy_net_try_receive, witchy_net_try_send,
    };
    const TOO_LARGE: u64 = 3;
    const IO: u64 = SOCKET_IO_ERROR as u64;
    const WOULD_BLOCK: u64 = 7;

    let remaining = || witchy_network_remaining();
    let charge = |size| witchy_network_charge(size);
    let transfer_error = |status| (if status == -4 { WOULD_BLOCK } else { IO }) << 32;
    if op == 4 {
        let Ok(byte) = u8::try_from(operand) else {
            socket_trap()
        };
        if remaining() == 0 {
            return TOO_LARGE;
        }
        if socket.queued_length == SOCKET_CHUNK && socket.flush(channel, slot) != 0 {
            return IO;
        }
        let Some(out) = socket.queued.get_mut(socket.queued_length) else {
            return IO;
        };
        *out = byte;
        socket.queued_length += 1;
        charge(1);
        return 0;
    }
    if op == 5 {
        if remaining() == 0 || socket.flush(channel, slot) != 0 {
            return 257;
        }
        let mut byte = 0;
        let size = witchy_net_receive(channel, slot, core::slice::from_mut(&mut byte));
        return match size {
            ..0 => 257,
            0 => 256,
            _ => {
                charge(size as usize);
                u64::from(byte)
            }
        };
    }

    let nonblocking = matches!(op, 12 | 13);
    if nonblocking {
        if socket.queued_length != 0 {
            let Some(queued) = socket.queued.get(..socket.queued_length) else {
                return IO << 32;
            };
            let sent = witchy_net_try_send(channel, slot, queued);
            if sent < 0 {
                return transfer_error(sent);
            }
            let sent = sent as usize;
            if sent > socket.queued_length || socket.queued_length > SOCKET_CHUNK {
                return IO << 32;
            }
            socket.queued.copy_within(sent..socket.queued_length, 0);
            socket.queued_length -= sent;
            if socket.queued_length != 0 {
                return WOULD_BLOCK << 32;
            }
        }
    } else if socket.flush(channel, slot) != 0 {
        return IO << 32;
    }

    let budget = remaining();
    // Blocking sends can produce a partial write followed by budget exhaustion.
    if op != 7 && budget == 0 {
        return TOO_LARGE << 32;
    }
    let len = count.min(budget).min(SOCKET_CHUNK as u64) as usize;
    let bytes = operand as usize as *mut u8;
    let missing = bytes.is_null() && len != 0;
    // An empty span needs no guest memory, and its address may be null.
    let bytes = if len == 0 {
        core::ptr::NonNull::dangling().as_ptr()
    } else {
        bytes
    };
    // SAFETY: the guest dispatcher supplies a span of `count` bytes, readable
    // for a send and writable for a receive, and `len` is at most `count`.
    // No span is formed from a null address.
    let size = unsafe {
        match op {
            7 | 8 | 12 | 13 if missing => -1,
            7 => witchy_net_send(channel, slot, core::slice::from_raw_parts(bytes, len)),
            8 => witchy_net_receive(channel, slot, core::slice::from_raw_parts_mut(bytes, len)),
            12 => witchy_net_try_send(channel, slot, core::slice::from_raw_parts(bytes, len)),
            13 => {
                witchy_net_try_receive(channel, slot, core::slice::from_raw_parts_mut(bytes, len))
            }
            _ => socket_trap(),
        }
    };
    if size < 0 {
        return if nonblocking {
            transfer_error(size)
        } else {
            IO << 32
        };
    }
    if size > 0 || op == 7 {
        charge(size as usize);
    }
    let status = if op == 7 && count > budget && remaining() == 0 {
        TOO_LARGE << 32
    } else {
        0
    };
    size as u64 | status
}

#[derive(Clone, Copy)]
struct NetworkGroup {
    handle: u64,
    members: [u64; SOCKET_SLOTS],
    listener: bool,
}

const GROUP_SLOTS: usize = 64;
const GROUP_BASE: u64 = 1 << 47;
const TIMER_BIT: u64 = 1 << 48;
const LISTENER: u64 = 512;

static GROUPS: State<[NetworkGroup; GROUP_SLOTS]> = State::new(
    [NetworkGroup {
        handle: 0,
        members: [0; SOCKET_SLOTS],
        listener: false,
    }; GROUP_SLOTS],
);
static NEXT_GROUP: Global<u64> = Global::new(GROUP_BASE);

fn socket_trap() -> ! {
    hardware_trap::trap()
}

fn live_group(groups: &mut [NetworkGroup; GROUP_SLOTS], handle: u64) -> Option<&mut NetworkGroup> {
    let group = &mut groups[handle as usize % GROUP_SLOTS];
    (handle != 0 && group.handle == handle).then_some(group)
}

fn socket_group(op: u64, handle: u64, operand: u64) -> u64 {
    // The socket table is used inside the use of the groups, and nowhere are
    // the groups used inside a use of the socket table.
    GROUPS.with(|groups| {
        if op == 15 {
            for _ in 0..GROUP_SLOTS {
                let token = NEXT_GROUP.get();
                if token >= TIMER_BIT {
                    break;
                }
                NEXT_GROUP.set(token + 1);
                let group = &mut groups[token as usize % GROUP_SLOTS];
                if group.handle == 0 {
                    *group = NetworkGroup {
                        handle: token,
                        members: [0; SOCKET_SLOTS],
                        listener: handle == LISTENER,
                    };
                    return token;
                }
            }
            socket_trap();
        }
        let group = live_group(groups, handle).unwrap_or_else(|| socket_trap());
        SOCKETS.with(|sockets| {
            if op == 17 {
                let member = group
                    .members
                    .get_mut(operand as usize)
                    .unwrap_or_else(|| socket_trap());
                let token = *member;
                let socket = &mut sockets[token as usize % SOCKET_SLOTS];
                if token == 0 || socket.handle != token {
                    socket_trap();
                }
                *member = 0;
                socket.grouped = false;
                return token;
            }
            let socket = &mut sockets[operand as usize % SOCKET_SLOTS];
            if op != 16 || operand == 0 || socket.handle != operand || socket.grouped {
                socket_trap();
            }
            let Some(index) = group.members.iter().position(|member| *member == 0) else {
                socket_trap();
            };
            group.members[index] = operand;
            socket.grouped = true;
            index as u64
        })
    })
}

/// The members of the live group `handle`, copied out.
fn group_members(handle: u64) -> Option<[u64; SOCKET_SLOTS]> {
    GROUPS.with(|groups| live_group(groups, handle).map(|group| group.members))
}

fn socket_close_group(channel: c_int, handle: u64) -> bool {
    // The members are copied out, so neither table is in use while a member
    // is closed.
    let Some(members) = group_members(handle) else {
        return false;
    };
    for token in members {
        if token != 0 {
            let slot = token as usize % SOCKET_SLOTS;
            if socket_state(slot).0 != token {
                socket_trap();
            }
            socket_close(channel, slot as u32);
        }
    }
    // Closing a socket changes no group, so this is the group found above.
    GROUPS.with(|groups| groups[handle as usize % GROUP_SLOTS].handle = 0);
    true
}

enum PollTarget {
    Socket(usize),
    Timer(u64),
    Closed,
}

// The dispatcher supplies the group (if any) and the writable guest entries.
unsafe fn socket_poll(
    channel: c_int,
    listener: bool,
    entries: *mut u64,
    count: u64,
    group: u64,
) -> u64 {
    unsafe extern "C" {
        fn witchy_timer_due(handle: u64, due: *mut u64) -> bool;
        safe fn witchy_clock_now_ms(grant: u64) -> u64;
    }
    const LISTENER_SLOT: u64 = 16_777_215;
    const CLOCK: u64 = 16;

    if count > 4097 {
        socket_trap();
    }
    // A copy: nothing below changes a group.
    let group = if group == 0 {
        None
    } else {
        let live = GROUPS.with(|groups| live_group(groups, group).map(|group| *group));
        Some(live.unwrap_or_else(|| socket_trap()))
    };
    if count == 0 {
        return 0;
    }
    let entries = unsafe { core::slice::from_raw_parts_mut(entries, count as usize) };
    let target = |slot: u64| {
        let handle = if let Some(group) = &group {
            if slot == LISTENER_SLOT {
                if !group.listener {
                    socket_trap();
                }
                LISTENER
            } else {
                group.members.get(slot as usize).copied().unwrap_or(0)
            }
        } else {
            slot
        };
        if handle == LISTENER && listener {
            return PollTarget::Socket(0);
        }
        let index = handle as usize % SOCKET_SLOTS;
        let (token, grouped) = socket_state(index);
        if handle != 0 && token == handle && (group.is_some() || !grouped) {
            return PollTarget::Socket(index + 1);
        }
        let mut due = 0;
        if group.is_none() && unsafe { witchy_timer_due(handle, &mut due) } {
            return PollTarget::Timer(due);
        }
        PollTarget::Closed
    };

    let mut request = [0; SOCKET_SLOTS + 1];
    let mut timeout = 5000;
    let mut has_socket = false;
    let mut soonest: Option<u64> = None;
    for &entry in entries.iter() {
        if entry == 0 && group.is_none() {
            continue;
        }
        match target(entry >> 8) {
            PollTarget::Socket(index) => {
                request[index] |= (entry as u8 & 3) | 4;
                has_socket = true;
            }
            PollTarget::Timer(due) => soonest = Some(soonest.map_or(due, |time| time.min(due))),
            PollTarget::Closed => timeout = 0,
        }
    }
    if let Some(due) = soonest.filter(|_| timeout != 0) {
        timeout = due
            .saturating_sub(witchy_clock_now_ms(CLOCK))
            .min(timeout.into()) as u32;
    }
    if channel < 0 {
        // No broker, so no socket: `memory.poll` in a program with no network
        // waits here, and only for a timer.
        if has_socket {
            socket_trap();
        }
        if soonest.is_some() && timeout != 0 {
            super::sys::nanosleep(&super::sys::Timespec {
                seconds: i64::from(timeout / 1000),
                nanos: i64::from(timeout % 1000) * 1_000_000,
            });
        }
    } else if (has_socket || soonest.is_some())
        && super::broker_transport::witchy_net_poll(channel, &mut request, timeout) < 0
    {
        socket_trap();
    }
    let now = soonest.map_or(0, |_| witchy_clock_now_ms(CLOCK));
    let mut ready = 0;
    for entry in entries {
        if *entry == 0 && group.is_none() {
            continue;
        }
        let flags = match target(*entry >> 8) {
            PollTarget::Socket(index) => u64::from(request[index]) & (16 | ((*entry & 3) << 2)),
            PollTarget::Timer(due) => {
                if now >= due {
                    4
                } else {
                    0
                }
            }
            PollTarget::Closed => 16,
        };
        *entry = (*entry & !28) | flags;
        ready += u64::from(flags != 0);
    }
    ready
}

static NEXT_SOCKET: Global<u64> = Global::new(FIRST_SOCKET);

// The dispatcher validates the grant and resolves the endpoint before opening.
fn socket_open(channel: c_int, op: u64, endpoint: u32) -> u64 {
    unsafe extern "C" {
        safe fn witchy_net_connect(channel: c_int, slot: u32, endpoint: u32) -> c_int;
        safe fn witchy_net_accept(channel: c_int, slot: u32, wait: bool) -> c_int;
    }
    const FAILED_HANDLE: u64 = 8;
    const TOO_LARGE: u64 = 3;
    const REFUSED: u64 = 4;
    const TIMED_OUT: u64 = 6;
    const WOULD_BLOCK: u64 = 7;
    const BROKER_TIMED_OUT: c_int = -3;

    for _ in 0..SOCKET_SLOTS {
        let token = NEXT_SOCKET.get();
        if token >= GROUP_BASE {
            break;
        }
        NEXT_SOCKET.set(token + 1);
        let slot = token as usize % SOCKET_SLOTS;
        if socket_state(slot).0 != 0 {
            continue;
        }
        let result = {
            match op {
                2 => witchy_net_connect(channel, slot as u32, endpoint),
                9 | 11 => witchy_net_accept(channel, slot as u32, op == 9),
                _ => socket_trap(),
            }
        };
        let error = match result {
            0 => {
                // The broker call is over, so the table is used only here.
                SOCKETS.with(|sockets| {
                    let socket = &mut sockets[slot];
                    socket.handle = token;
                    socket.accepted = op != 2;
                });
                return token;
            }
            BROKER_TIMED_OUT if op == 9 => TIMED_OUT,
            BROKER_TIMED_OUT => WOULD_BLOCK,
            _ if op == 2 => REFUSED,
            _ => SOCKET_IO_ERROR as u64,
        };
        return FAILED_HANDLE + error;
    }
    FAILED_HANDLE + TOO_LARGE
}

const NET: u64 = 4;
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
    NETWORK.set(NetworkConfig {
        channel,
        endpoint_count,
        listener,
        port,
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_native_net(op: u64, handle: u64, operand: u64, count: u64) -> u64 {
    use super::broker_endpoint::witchy_net_same_endpoint;
    use super::broker_socket::launch_endpoint;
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
        return unsafe { socket_poll(channel, listener.is_some(), operand as *mut u64, count, 0) };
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
        0..=2 => {
            if !net {
                socket_trap();
            }
            let index = narrowed.map_or(0, |index| index as usize + 1);
            if op == 0 {
                let byte = u8::try_from(operand).unwrap_or_else(|_| socket_trap());
                push_address_byte(index, byte);
                return 0;
            }
            // A copy, so the table is not in use while endpoints are compared
            // and the socket is opened.
            let Some(address) = take_address(index) else {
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
            return if op == 1 {
                FIRST_NARROWED + endpoint as u64
            } else {
                socket_open(channel, op, endpoint as u32)
            };
        }
        9 | 11 if listener_grant => return socket_open(channel, op, 0),
        9 | 11 => socket_trap(),
        18 => {
            if handle == 0 {
                socket_trap();
            }
            return unsafe { socket_poll(channel, listening, operand as *mut u64, count, handle) };
        }
        15 if !(net || listener_grant) => socket_trap(),
        15..=17 => return socket_group(op, handle, operand),
        6 if socket_close_group(channel, handle) || net || failed => return 0,
        _ => {}
    }
    let slot = handle as usize % SOCKET_SLOTS;
    // Copies: the transfer and the close below use the table themselves.
    let (token, grouped, accepted) = SOCKETS.with(|sockets| {
        let socket = &sockets[slot];
        (socket.handle, socket.grouped, socket.accepted)
    });
    let live = handle != 0 && token == handle;
    if op == 3 {
        if net || live {
            return 0;
        }
        if failed {
            return handle - FAILED_HANDLE;
        }
    }
    if !live || grouped {
        socket_trap();
    }
    match op {
        4 | 5 | 7 | 8 | 12 | 13 => unsafe {
            socket_transfer(channel, slot as u32, op, operand, count)
        },
        6 => socket_close(channel, slot as u32) as u64,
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
