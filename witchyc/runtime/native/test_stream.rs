//! Local connected sockets for native package tests. There is no descriptor,
//! resolver or connection attempt. All accesses hold the network lock.
use super::super::{case_time, clock_random, test_status::*};
use super::{IO, State, TIMED_OUT, WOULD_BLOCK, net_operation, socket_poll, socket_trap, threads};
use core::ffi::c_int;

unsafe extern "C" {
    safe fn exit(status: c_int) -> !;
}

// The listening grant is 512. Narrowed endpoint handles start at 65536.
// Never reassign an identity in one test process.
const FIRST: u64 = 4096;
const STREAMS: usize = 8;
const _: () = assert!(FIRST > super::LISTENER && FIRST + STREAMS as u64 <= super::FIRST_NARROWED);
const MAX_EVENTS: usize = 16;
const BYTES: usize = 4096;
const CLOCK: u64 = 16;

#[derive(Clone, Copy, PartialEq)]
enum End {
    Open,
    Eof,
    Reset,
}

#[derive(Clone, Copy)]
struct Event {
    at: u64,
    available: usize,
    end: End,
}

struct Peer {
    issued: bool,
    open: bool,
    events: [Event; MAX_EVENTS],
    count: usize,
    next: usize,
    incoming: [u8; BYTES],
    consumed: usize,
    schedule: Option<u64>,
    written: [u8; BYTES],
    sent: usize,
    write_limit: usize,
}

impl Peer {
    const EMPTY: Self = Self {
        issued: false,
        open: false,
        events: [Event { at: 0, available: 0, end: End::Open }; MAX_EVENTS],
        count: 0,
        next: 0,
        incoming: [0; BYTES],
        consumed: 0,
        schedule: None,
        written: [0; BYTES],
        sent: 0,
        write_limit: BYTES,
    };

    fn push(&mut self, at: u64, bytes: &[u8], end: End) {
        let last = self.events[self.count.saturating_sub(1)];
        if at > i64::MAX as u64
            || at < last.at
            || last.end != End::Open
            || (end == End::Open && bytes.is_empty())
        {
            exit(BAD_SCRIPT);
        }
        if self.count == MAX_EVENTS || bytes.len() > BYTES - last.available {
            exit(TEST_LIMIT);
        }
        let available = last.available + bytes.len();
        self.incoming[last.available..available].copy_from_slice(bytes);
        self.events[self.count] = Event { at, available, end };
        self.count += 1;
    }

    // Once delivered, bytes remain readable even if the test resets its
    // wall clock. Consecutive deliveries have no packet boundaries.
    fn visible(&mut self, now: u64) -> (usize, End) {
        while self.next < self.count && self.events[self.next].at <= now {
            self.next += 1;
        }
        if self.next == 0 {
            return (0, End::Open);
        }
        let last = self.events[self.next - 1];
        (last.available - self.consumed, last.end)
    }

    fn ready(&mut self, now: u64, interest: u64) -> u64 {
        if !self.open {
            return 16;
        }
        let (bytes, end) = self.visible(now);
        if end == End::Reset && bytes == 0 {
            return 16;
        }
        let read = bytes != 0 || end != End::Open;
        let flags = (if read { 4 } else { 0 }) | 8;
        flags & ((interest & 3) << 2)
    }

    fn receive(&mut self, data: &mut [u8], nonblocking: bool) -> u64 {
        if data.is_empty() {
            return 0;
        }
        let (bytes, end) = self.visible(now());
        if bytes == 0 {
            return match end {
                End::Eof => 0,
                End::Reset => IO << 32,
                End::Open if nonblocking => WOULD_BLOCK << 32,
                End::Open => TIMED_OUT << 32,
            };
        }
        let n = data.len().min(bytes);
        data[..n].copy_from_slice(&self.incoming[self.consumed..self.consumed + n]);
        self.consumed += n;
        n as u64
    }

    fn send(&mut self, data: &[u8]) -> u64 {
        if self.visible(now()).1 == End::Reset {
            return IO << 32;
        }
        let n = data.len().min(self.write_limit);
        if n > BYTES - self.sent {
            exit(TEST_LIMIT);
        }
        self.written[self.sent..self.sent + n].copy_from_slice(&data[..n]);
        self.sent += n;
        n as u64
    }

    // SAFETY: the native emitter checks each operation's slice type, and
    // passes its live address and length for this call alone.
    unsafe fn operation(&mut self, op: u64, arg: u64, count: u64) -> u64 {
        if !self.open {
            exit(CLOSED_HANDLE);
        }
        if count != 0 && arg == 0 && matches!(op, 7 | 8 | 12 | 13 | 27 | 31) {
            socket_trap();
        }
        match op {
            3 => 0,
            4 => self.send(&[u8::try_from(arg).unwrap_or_else(|_| socket_trap())]) >> 32,
            5 => {
                let mut byte = [0];
                match self.receive(&mut byte, false) {
                    0 => 256,
                    1 => u64::from(byte[0]),
                    _ => 257,
                }
            }
            6 => {
                self.open = false;
                0
            }
            7 | 12 | 27 => {
                let n = count.min((BYTES + 1) as u64) as usize;
                let data = if n == 0 {
                    &[][..]
                } else {
                    unsafe { core::slice::from_raw_parts(arg as *const u8, n) }
                };
                if op == 27 {
                    let at = self.schedule.take().unwrap_or_else(|| exit(BAD_SCRIPT));
                    self.push(at, data, End::Open);
                    0
                } else {
                    self.send(data)
                }
            }
            8 | 13 | 31 => {
                let n = count.min(BYTES as u64) as usize;
                let data = if n == 0 {
                    &mut [][..]
                } else {
                    unsafe { core::slice::from_raw_parts_mut(arg as *mut u8, n) }
                };
                if op == 31 {
                    if n < self.sent {
                        exit(TEST_LIMIT);
                    }
                    data[..self.sent].copy_from_slice(&self.written[..self.sent]);
                    self.sent as u64
                } else {
                    self.receive(data, op == 13)
                }
            }
            26 => {
                if self.schedule.replace(arg).is_some() {
                    exit(BAD_SCRIPT);
                }
                0
            }
            28 | 29 => {
                self.push(arg, &[], if op == 28 { End::Eof } else { End::Reset });
                0
            }
            30 => {
                if !(1..=BYTES as u64).contains(&arg) {
                    exit(BAD_SCRIPT);
                }
                self.write_limit = arg as usize;
                0
            }
            _ => exit(UNSUPPORTED_IO),
        }
    }
}

static PEERS: State<[Peer; STREAMS]> = State::new([const { Peer::EMPTY }; STREAMS]);

fn now() -> u64 {
    clock_random::witchy_clock_now_ms(CLOCK)
}

pub(super) fn owns(handle: u64) -> bool {
    (FIRST..FIRST + STREAMS as u64).contains(&handle)
}

pub(super) fn wake(entry: u64) -> Option<u64> {
    PEERS.with(|peers| {
        let peer = &mut peers[((entry >> 8) - FIRST) as usize];
        let instant = now();
        if peer.ready(instant, entry) != 0 {
            return Some(instant);
        }
        if peer.next < peer.count { Some(peer.events[peer.next].at) } else { None }
    })
}

pub(super) fn flags(entry: u64) -> u64 {
    PEERS.with(|peers| peers[((entry >> 8) - FIRST) as usize].ready(now(), entry))
}

// SAFETY: the emitter supplies the same operands as the native socket ABI.
// Controller operations are restricted to the standard test library.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_net(op: u64, handle: u64, arg: u64, count: u64) -> u64 {
    threads::network(|| {
        if op == 25 {
            if handle != CLOCK || !case_time::admitted() || !clock_random::pinned() {
                socket_trap();
            }
            return PEERS.with(|peers| {
                let Some(i) = peers.iter().position(|peer| !peer.issued) else { exit(TEST_LIMIT) };
                peers[i].issued = true;
                peers[i].open = true;
                FIRST + i as u64
            });
        }
        if op == 19 {
            if handle != 0 {
                socket_trap();
            }
            return unsafe { socket_poll::<true>(arg as *mut u64, count, 0) };
        }
        if owns(handle) {
            return PEERS.with(|peers| unsafe { peers[(handle - FIRST) as usize].operation(op, arg, count) });
        }
        if op == 16 && owns(arg) || op >= 26 {
            exit(UNSUPPORTED_IO);
        }
        unsafe { net_operation(op, handle, arg, count) }
    })
}
