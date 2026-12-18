//! File reads, from the launch file grant or a file the program opened.

use super::global::Global;
use core::ffi::c_int;


const SNAPSHOT: u64 = 256;
const CHUNK: u64 = 16_384;

static CHANNEL: Global<c_int> = Global::new(-1);
// A snapshot is a file opened at a known length. The program tracks how much
// remains, for length queries, and checks each read against it.
static SNAPSHOTS: [Global<Option<u64>>; super::dir_access::SLOTS] = [const { Global::new(None) }; super::dir_access::SLOTS];

pub(super) fn channel() -> c_int {
    CHANNEL.get()
}

unsafe extern "C" {
    safe fn witchy_io_file_close(channel: c_int, slot: u32) -> c_int;
    safe fn witchy_snapshot_check();
    safe fn witchy_snapshot_byte() -> u64;
    fn witchy_snapshot_read(out: *mut u8, count: usize) -> u64;
    safe fn witchy_snapshot_close();
    safe fn witchy_snapshot_remaining() -> u64;
    safe fn _exit(status: c_int) -> !;
}

// Called once before guest entry.
pub(super) fn bind_channel(channel: c_int) {
    CHANNEL.set(channel);
}

pub(super) fn bind_snapshot(slot: usize, length: u64) {
    SNAPSHOTS[slot].set(Some(length));
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_file_snapshot_remaining(handle: u64) -> u64 {
    if handle == SNAPSHOT {
        return witchy_snapshot_remaining();
    }
    let slot = super::directory::file_slot(handle, false);
    SNAPSHOTS[slot as usize].get().unwrap_or_else(|| {
        super::sys::write(2, b"witchy: file is not a snapshot\n");
        _exit(2)
    })
}

fn read_file(slot: u32, out: Option<&mut [u8]>) -> u64 {
    let snapshot = &SNAPSHOTS[slot as usize];
    let Some(remaining) = snapshot.get() else {
        return bounded_file_read(channel(), slot, out);
    };
    let Some(out) = out else { _exit(2) };
    let length = (out.len() as u64).min(remaining) as usize;
    if length != 0 {
        let got = super::io_calls::witchy_io_file_read(channel(), slot, &mut out[..length]);
        if got < 0 || got as usize != length {
            super::sys::write(2, b"witchy: native file snapshot read failed\n");
            _exit(2);
        }
        snapshot.set(Some(remaining - length as u64));
    }
    length as u64
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_file_status(handle: u64) -> u64 {
    if (1..=5).contains(&handle) {
        return handle;
    }
    if handle == SNAPSHOT {
        witchy_snapshot_check();
    } else {
        super::directory::file_slot(handle, false);
    }
    0
}

/// `File<Read>.raw_seek(offset)`: position a regular file the program opened; its size
/// plus one, or 0 when it cannot be positioned (a snapshot, the launch grant, a listing).
#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_file_seek(handle: u64, offset: u64) -> u64 {
    if handle == SNAPSHOT || offset > i64::MAX as u64 {
        return 0;
    }
    let slot = super::directory::file_slot(handle, false);
    if SNAPSHOTS[slot as usize].get().is_some() {
        return 0;
    }
    super::io_state::with(|io| io.seek(slot, offset))
        .flatten()
        .and_then(|size| size.checked_add(1))
        .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_file_byte(handle: u64) -> u64 {
    if handle == SNAPSHOT {
        return witchy_snapshot_byte();
    }
    let mut byte = [0];
    let slot = super::directory::file_slot(handle, false);
    let size = read_file(slot, Some(&mut byte));
    if size == 0 { 256 } else { u64::from(byte[0]) }
}

#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn witchy_file_read(handle: u64, address: u64, count: u64) -> u64 {
    let out = address as *mut u8;
    if handle == SNAPSHOT {
        return unsafe { witchy_snapshot_read(out, count as usize) };
    }
    let slot = super::directory::file_slot(handle, false);
    let count = count.min(CHUNK) as usize;
    let out = if count == 0 {
        Some(&mut [][..])
    } else if out.is_null() {
        None
    } else {
        // SAFETY: the guest emitter passes an address that takes `count`
        // bytes, and nothing else refers to them during the call.
        Some(unsafe { core::slice::from_raw_parts_mut(out, count) })
    };
    read_file(slot, out)
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn witchy_file_close(handle: u64) -> u64 {
    if (1..=5).contains(&handle) {
        return 0;
    }
    if handle == SNAPSHOT {
        witchy_snapshot_close();
        return 0;
    }
    let slot = super::directory::file_slot(handle, true);
    SNAPSHOTS[slot as usize].set(None);
    let channel = channel();
    u64::from(witchy_io_file_close(channel, slot) < 0)
}

/// Read into `bytes`, returning zero for EOF or an empty request. `None` is a
/// request with nowhere to put its bytes. I/O failure stops the run before it
/// can accept a prefix.
fn bounded_file_read(channel: core::ffi::c_int, slot: u32, bytes: Option<&mut [u8]>) -> u64 {
    unsafe extern "C" {
        safe fn exit(status: core::ffi::c_int) -> !;
    }
    let stop = || -> ! {
        super::sys::write(2, b"witchy: native file read failed; the run is stopped\n");
        exit(2)
    };
    let Some(output) = bytes else { stop() };
    if output.is_empty() {
        return 0;
    }
    let result = super::io_calls::witchy_io_file_read(channel, slot, output);
    if result < 0 {
        stop();
    }
    result as u64
}
