//! `File<Write>`: bytes buffered as Rust's `BufWriter` buffers them, written
//! to a staged file and published at commit.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use super::global::Global;
use core::{
    ffi::{c_int, c_void},
    ptr::null_mut,
};

use super::{
    dir_access::TOO_LARGE as LINK_TOO_LARGE,
    io_calls::{witchy_io_file_commit, witchy_io_output_open, witchy_io_output_write},
    file_reader::channel,
};

const SLOTS: usize = 16;
const ROOT: u64 = 2048;
const IO: u64 = 5;
const TOO_LARGE: u64 = 3;
/// Bytes held before they are written, as Rust's `BufWriter` holds them.
const BUFFER: usize = 8192;

#[derive(Clone, Copy)]
struct Output {
    handle: u64,
    length: usize,
    bytes: *mut u8,
    /// A code for a write that failed, reported by the next call.
    failed: u64,
}

impl Output {
    const EMPTY: Self = Self {
        handle: 0,
        length: 0,
        bytes: null_mut(),
        failed: 0,
    };
}

static mut ROOT_BYTES: [u8; BUFFER] = [0; BUFFER];
static ROOT_OUTPUT: Global<Output> = Global::new(Output {
    handle: ROOT,
    length: 0,
    bytes: (&raw mut ROOT_BYTES).cast(),
    failed: 0,
});
static OUTPUTS: Global<[Output; SLOTS]> = Global::new([Output::EMPTY; SLOTS]);
static NEXT: Global<u64> = Global::new(8192);

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(bytes: *mut c_void);
    safe fn exit(status: c_int) -> !;
    safe fn witchy_io_output_drop(channel: c_int, slot: u32) -> c_int;
}

/// The code for a negative write result.
fn write_failure(result: c_int) -> u64 {
    if result == LINK_TOO_LARGE { TOO_LARGE } else { IO }
}

/// Write `bytes` to the output in `slot`: zero, or a failure code.
fn write_through(slot: usize, bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let result = witchy_io_output_write(slot as u32, bytes);
    if result < 0 { write_failure(result) } else { 0 }
}

/// Write what `output` holds. The output's buffer holds `length` bytes.
fn flush(slot: usize, output: &mut Output) -> u64 {
    // SAFETY: a live output owns BUFFER bytes at `bytes`, of which writes
    // have initialized the first `length`.
    let held = unsafe { core::slice::from_raw_parts(output.bytes, output.length) };
    let code = write_through(slot, held);
    output.length = 0;
    if output.failed == 0 {
        output.failed = code;
    }
    code
}

fn trap() -> ! {
    hardware_trap::trap()
}

fn status(result: c_int) -> u64 {
    if result < 0 { IO } else { result as u64 }
}

/// The directory dispatcher supplies a path valid for the duration of the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_open_directory_output(
    path: *const u8,
    length: usize,
    exclusive: bool,
    append: bool,
) -> u64 {
    // SAFETY: the directory dispatcher supplies `length` readable bytes at
    // `path` that stay valid for the duration of the call.
    let path = unsafe { core::slice::from_raw_parts(path, length) };
    for _ in 0..SLOTS {
        let handle = NEXT.get();
        if handle == u64::MAX {
            break;
        }
        NEXT.set(handle + 1);
        let slot = handle as usize % SLOTS;
        let mut outputs = OUTPUTS.get();
        if outputs[slot].handle != 0 {
            continue;
        }
        let bytes = unsafe { malloc(BUFFER) }.cast::<u8>();
        if bytes.is_null() {
            return IO;
        }
        // Reserve the slot before dropping the runtime lock. Never put back an old
        // copy of the other slots after an open that allowed another writer to run.
        outputs[slot].handle = handle;
        OUTPUTS.set(outputs);
        let result = witchy_io_output_open(channel(), slot as u32, path, exclusive, append);
        let mut outputs = OUTPUTS.get();
        if result != 0 {
            outputs[slot] = Output::EMPTY;
            OUTPUTS.set(outputs);
            unsafe { free(bytes.cast()) };
            return status(result);
        }
        outputs[slot] = Output {
            handle,
            length: 0,
            bytes,
            failed: 0,
        };
        OUTPUTS.set(outputs);
        return handle;
    }
    IO
}

/// For a slice write, the guest emitter supplies a readable span. Output
/// buffers are private to each owned file until it is finished or abandoned.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn witchy_write_file(op: u64, handle: u64, value: u64, count: u64) -> u64 {
    let channel = channel();
    if channel < 0 {
        trap();
    }
    if (1..=IO).contains(&handle) && matches!(op, 0 | 3 | 4) {
        return if op == 0 { handle } else { 0 };
    }
    let (slot, mut output) = if handle == ROOT {
        (SLOTS, ROOT_OUTPUT.get())
    } else {
        let slot = handle as usize % SLOTS;
        (slot, OUTPUTS.get()[slot])
    };
    if handle == 0 || output.handle != handle {
        trap();
    }
    // Puts the output back in the place it was copied from.
    let store = |output: Output| {
        if slot == SLOTS {
            ROOT_OUTPUT.set(output);
        } else {
            let mut outputs = OUTPUTS.get();
            outputs[slot] = output;
            OUTPUTS.set(outputs);
        }
    };
    match op {
        0 => return 0,
        3 | 4 => {
            let result = if op == 3 {
                flush(slot, &mut output);
                if output.failed != 0 {
                    witchy_io_output_drop(channel, slot as u32);
                    output.failed as c_int
                } else {
                    witchy_io_file_commit(channel, slot as u32)
                }
            } else {
                witchy_io_output_drop(channel, slot as u32)
            };
            if slot == SLOTS {
                output.length = 0;
                output.failed = 0;
                store(output);
            } else {
                unsafe { free(output.bytes.cast()) };
                store(Output::EMPTY);
            }
            if result == -1 {
                super::sys::write(2, b"witchy: a write reached a secret's object, or the operation failed; the run is stopped\n");
                exit(2);
            }
            return status(result);
        }
        1 | 2 => {}
        _ => trap(),
    }
    if output.failed != 0 {
        let code = output.failed;
        return if op == 1 { code } else { code << 32 };
    }
    if op == 1 {
        let Ok(byte) = u8::try_from(value) else {
            trap()
        };
        if output.length == BUFFER {
            let code = flush(slot, &mut output);
            store(output);
            if code != 0 {
                return code;
            }
        }
        // SAFETY: a live output owns BUFFER bytes at `bytes`, and its length
        // is short of that after the flush above.
        unsafe { output.bytes.add(output.length).write(byte) };
        output.length += 1;
        store(output);
        return 0;
    }
    let count = count as usize;
    let code = if output.length + count <= BUFFER {
        if count != 0 {
            // SAFETY: the emitter supplies `count` readable bytes at `value`,
            // and the buffer has room for them after `length`.
            unsafe { core::ptr::copy_nonoverlapping(value as *const u8, output.bytes.add(output.length), count) };
        }
        output.length += count;
        0
    } else {
        // A write larger than the buffer goes straight to the descriptor.
        let flushed = flush(slot, &mut output);
        if flushed != 0 {
            flushed
        } else {
            // SAFETY: the emitter supplies `count` readable bytes at `value`.
            let bytes = unsafe { core::slice::from_raw_parts(value as *const u8, count) };
            let code = write_through(slot, bytes);
            output.failed = code;
            code
        }
    };
    store(output);
    if code != 0 { code << 32 } else { count as u64 }
}
