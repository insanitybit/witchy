//! The program's I/O entry points, each a direct call on its I/O state.

use core::ffi::c_int;

#[path = "file_limits.rs"]
pub(super) mod file_limits;

const IO_ERROR: c_int = -1;
pub(super) const REMOVE_EMPTY_DIR: u8 = 35;

use super::dir_access::{self, DirectoryChange, Output};
use super::threads;
use super::io_state::{self, Io};


/// Run `f` on the program's I/O state; `IO_ERROR` when it has none.
fn io(f: impl FnOnce(&mut Io) -> c_int) -> c_int {
    io_state::with(f).unwrap_or(IO_ERROR)
}

/// A new descriptor of the root (`source` `SLOTS`) or a directory slot, or -1.
pub(super) fn directory_descriptor(source: u32, writable: bool) -> c_int {
    io_state::with(|io| io.directory(source, writable)).unwrap_or(-1)
}

pub(super) fn accepted_connection() {
    super::net_access::local_service::accepted_connection();
    ACCEPTED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// How many connections this program has accepted.
static ACCEPTED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(super) fn accepted() -> u64 {
    ACCEPTED.load(core::sync::atomic::Ordering::Relaxed)
}

pub(super) fn witchy_io_file_read(_channel: c_int, slot: u32, bytes: &mut [u8]) -> c_int {
    // A regular file's read waits on the disk without the runtime lock, so other threads' reads
    // and runtime calls go on meanwhile. The descriptor is this slot's, and the slot belongs to
    // the `File` the calling thread owns: no other thread closes or reuses it during the read.
    if let Some(fd) = io_state::with(|io| io.file_descriptor(slot)).flatten() {
        return super::threads::unlocked(|| loop {
            let got = super::sys::read(fd, bytes);
            if got < 0 && super::errno::get() == 4 {
                continue;
            }
            break if got >= 0 { got as c_int } else { super::dir_access::IO_ERROR };
        });
    }
    // As for regular files, the caller owns the handle. Keep its slot
    // reserved and move the cursor out before releasing the runtime lock.
    if let Some(mut stream) = io_state::with(|io| io.take_stream(slot as usize)).flatten() {
        let count = super::threads::unlocked(|| stream.read(bytes));
        if io_state::with(|io| io.put_stream(slot as usize, stream, false)) != Some(true) {
            return super::dir_access::IO_ERROR;
        }
        return count;
    }
    io(|io| io.read(slot, bytes))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_file_close(_channel: c_int, slot: u32) -> c_int {
    io(|io| io.close_slot(slot))
}

fn finish(slot: usize, commit: bool) -> c_int {
    let Some((mut output, staging)) = io_state::with(|io| io.take_output(slot)).flatten() else {
        return IO_ERROR;
    };
    threads::unlocked(|| dir_access::output_finish(&mut output, commit, slot == io_state::SLOTS, staging))
}

pub(super) fn witchy_io_file_commit(_channel: c_int, slot: u32) -> c_int {
    finish(slot as usize, true)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_output_drop(_channel: c_int, slot: u32) -> c_int {
    finish(slot as usize, false)
}

/// No borrow of IO or another file's scratch buffer can span a blocking write.
pub(super) fn witchy_io_output_write(slot: u32, bytes: &[u8]) -> c_int {
    let slot = slot as usize;
    let Some((mut output, staging)) = io_state::with(|io| io.take_output(slot)).flatten() else {
        return IO_ERROR;
    };
    let result = threads::unlocked(|| dir_access::output_write(&mut output, bytes, staging));
    io_state::with(|io| io.put_output(slot, output));
    result
}

pub(super) fn witchy_io_output_open(
    _channel: c_int, slot: u32, path: &[u8], exclusive: bool, append: bool,
) -> c_int {
    let Some(&source) = path.first() else { return IO_ERROR };
    if slot as usize >= io_state::SLOTS { return IO_ERROR; }
    let Some((base, mode)) = io_state::with(|io| io.write_base(u32::from(source))) else {
        return IO_ERROR;
    };
    let mut output = Output::EMPTY;
    let result = threads::unlocked(|| dir_access::output_open(base, mode, path, exclusive, append, &mut output));
    if result == 0 {
        io_state::with(|io| io.put_output(slot as usize, output));
    }
    result
}

pub(super) fn witchy_io_directory_change(
    _channel: c_int, source: u32, path: &[u8], operation: u8,
) -> c_int {
    let change = match operation {
        17 => DirectoryChange::Make,
        21 => DirectoryChange::RemoveFile,
        _ => DirectoryChange::RemoveEmptyDir,
    };
    let (base, mode) = io_state::with(|io| io.write_base(source)).unwrap_or((-1, 0));
    let mut scratch = [0; 16384];
    if base < 0 || path.is_empty() || path.len() >= scratch.len() { return 5; }
    scratch[..path.len()].copy_from_slice(path);
    threads::unlocked(|| threads::publication(|| {
        c_int::from(dir_access::witchy_io_modify_directory(base, &mut scratch, path.len(), mode, change))
    }))
}

pub(super) fn witchy_io_rename(
    _channel: c_int, source: u32, from: &[u8], to: &[u8], exclusive: bool,
) -> c_int {
    let (base, mode) = io_state::with(|io| io.write_base(source)).unwrap_or((-1, 0));
    if base < 0 { return 5; }
    let mut scratch = [0; 16384];
    let total = from.len() + to.len() + 2;
    if from.is_empty() || to.is_empty() || total >= scratch.len() { return 2; }
    scratch[..2].copy_from_slice(&(from.len() as u16).to_be_bytes());
    scratch[2..2 + from.len()].copy_from_slice(from);
    scratch[2 + from.len()..total].copy_from_slice(to);
    threads::unlocked(|| threads::publication(|| {
        c_int::from(dir_access::witchy_io_rename_rooted(base, &mut scratch, total, mode, exclusive))
    }))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_root_close(_channel: c_int, writable: bool) -> c_int {
    io(|io| io.close_root(writable))
}

pub(super) fn witchy_io_exec_args(_channel: c_int, bytes: &[u8]) -> c_int {
    io(|io| io.exec_append(27, bytes))
}

pub(super) fn witchy_io_exec_input(_channel: c_int, bytes: &[u8]) -> c_int {
    io(|io| io.exec_append(30, bytes))
}

pub(super) fn witchy_io_exec_env(_channel: c_int, bytes: &[u8]) -> c_int {
    io(|io| io.exec_append(31, bytes))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_exec_cwd(_channel: c_int, source: u32, writable: bool) -> c_int {
    io(|io| io.exec_cwd(source, writable))
}

pub(super) fn witchy_io_exec_run(
    _channel: c_int,
    program: u32,
    timeout: u32,
    budget: u32,
    argc: u32,
    code: &mut i64,
    length: &mut u32,
    error_length: &mut u32,
) -> c_int {
    let mut request = [0u8; 11];
    request[0] = program as u8;
    request[1..5].copy_from_slice(&timeout.to_be_bytes());
    request[5..9].copy_from_slice(&budget.to_be_bytes());
    request[9] = argc as u8;
    if io_state::with(|io| io.exec_run(&mut request)) != Some(true) {
        return 5;
    }
    *code = i64::from(u16::from_be_bytes([request[1], request[2]]));
    *length = u32::from_be_bytes([request[3], request[4], request[5], request[6]]);
    *error_length = u32::from_be_bytes([request[7], request[8], request[9], request[10]]);
    i32::from(request[0])
}

pub(super) fn witchy_io_exec_out(_channel: c_int, bytes: &mut [u8]) -> c_int {
    io_state::exec_output(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::net_access::{Stream, stream_operation};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    #[test]
    fn transport_delivers_exact_bytes_and_detects_eof() {
        let (sender, receiver) = UnixStream::pair().unwrap();
        let bytes = b"framed payload";
        let mut received = [0u8; 14];
        let mut tx = sender.as_raw_fd();
        let mut rx = receiver.as_raw_fd();
        let mut sent = 0;
        while sent < bytes.len() {
            let send = Stream::Send { bytes: &bytes[sent..], wait: true };
            let n = stream_operation(&[], -1, &mut tx, send);
            assert!(n > 0);
            sent += n as usize;
        }
        drop(sender);
        let mut read = 0;
        while read < received.len() {
            let receive = Stream::Receive { bytes: &mut received[read..], wait: true };
            let n = stream_operation(&[], -1, &mut rx, receive);
            assert!(n > 0);
            read += n as usize;
        }
        assert_eq!(&received, bytes);
        let eof = Stream::Receive { bytes: &mut received[..1], wait: true };
        assert_eq!(stream_operation(&[], -1, &mut rx, eof), 0);
    }
}
