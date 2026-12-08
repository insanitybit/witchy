//! Native byte budgets for the run. One process, on one thread, counts them down.

use super::budget;
use super::global::Global;

#[derive(Clone, Copy)]
struct Counters {
    output: u64,
    network: u64,
}

impl Counters {
    fn counter(&mut self, network: bool) -> &mut u64 {
        if network {
            &mut self.network
        } else {
            &mut self.output
        }
    }
}

static COUNTERS: Global<Counters> = Global::new(Counters {
    output: u64::MAX,
    network: u64::MAX,
});

fn total(network: bool) -> u64 {
    *COUNTERS.get().counter(network)
}

fn set_total(network: bool, value: u64) {
    let mut counters = COUNTERS.get();
    *counters.counter(network) = value;
    COUNTERS.set(counters);
}

pub(super) fn witchy_budget_configure(text: &core::ffi::CStr, network: bool) -> bool {
    let Some(limit) = budget::parse_limit(text.to_bytes()) else {
        return false;
    };
    set_total(network, limit);
    true
}

fn try_charge(network: bool, bytes: u64) -> bool {
    let Some(left) = budget::debit(total(network), bytes) else {
        return false;
    };
    set_total(network, left);
    true
}

pub(super) fn try_charge_network(bytes: u64) -> bool {
    try_charge(true, bytes)
}

fn charge(network: bool, bytes: u64) {
    unsafe extern "C" {
        safe fn exit(status: i32) -> !;
    }
    if !try_charge(network, bytes) {
        exit(2);
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_console_charge(bytes: usize) {
    charge(false, bytes as u64);
}

#[unsafe(no_mangle)]
extern "C" fn witchy_network_charge(bytes: usize) {
    charge(true, bytes as u64);
}

#[unsafe(no_mangle)]
extern "C" fn witchy_network_remaining() -> u64 {
    total(true)
}

static FILESYSTEM: Global<u64> = Global::new(u64::MAX);

pub(super) fn filesystem_total() -> u64 {
    FILESYSTEM.get()
}

pub(super) fn charge_snapshot(bytes: u64) -> bool {
    let Some(left) = budget::debit(filesystem_total(), bytes) else {
        return false;
    };
    FILESYSTEM.set(left);
    true
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_filesystem_remaining() -> u64 {
    filesystem_total()
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_filesystem_charge(bytes: u64) {
    unsafe extern "C" {
        safe fn exit(status: core::ffi::c_int) -> !;
    }
    if !charge_snapshot(bytes) {
        exit(2)
    }
}

pub(super) fn witchy_filesystem_limit(text: &core::ffi::CStr) -> bool {
    let Some(limit) = budget::parse_limit(text.to_bytes()) else {
        return false;
    };
    FILESYSTEM.set(limit);
    true
}

/// Read up to the remaining filesystem quota into `bytes`, returning zero for
/// EOF or an empty request. `None` is a request with nowhere to put its
/// bytes. I/O failure stops the run before it can accept a prefix.
pub(super) fn bounded_file_read(
    channel: core::ffi::c_int,
    slot: u32,
    bytes: Option<&mut [u8]>,
) -> u64 {
    use core::ffi::c_int;
    unsafe extern "C" {
        safe fn exit(status: c_int) -> !;
    }
    if bytes.as_ref().is_some_and(|bytes| bytes.is_empty()) {
        return 0;
    }
    // At the exact limit check for EOF without writing a probe into guest storage.
    let limit = witchy_filesystem_remaining();
    let mut probe = [0];
    let stop = || -> ! {
        super::sys::write(2, b"witchy: native file read failed; the run is stopped\n");
        exit(2)
    };
    let output = if limit == 0 {
        &mut probe[..]
    } else if let Some(bytes) = bytes {
        let count = bytes.len().min(limit as usize);
        &mut bytes[..count]
    } else {
        stop()
    };
    let result = super::broker_transport::witchy_broker_file_read(channel, slot, output);
    if result < 0 {
        stop();
    }
    let read = result as u64;
    if read != 0 {
        witchy_filesystem_charge(read);
    }
    read
}
