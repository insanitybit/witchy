//! The program's I/O entry points, each a direct call on its I/O state.

use core::ffi::c_int;

#[path = "file_limits.rs"]
pub(super) mod file_limits;

const IO_ERROR: c_int = -1;
pub(super) const REMOVE_EMPTY_DIR: u8 = 35;

use super::dir_access::{DirectoryChange, Open};
use super::io_state::{self, Io};
use super::net_access::{Stream, stream_operation};

/// Run `f` on the program's I/O state; `IO_ERROR` when it has none.
fn io(f: impl FnOnce(&mut Io) -> c_int) -> c_int {
    io_state::with(f).unwrap_or(IO_ERROR)
}

/// A new descriptor of the root (`source` `SLOTS`) or a directory slot, or -1.
pub(super) fn directory_descriptor(source: u32, writable: bool) -> c_int {
    io_state::with(|io| io.directory(source, writable)).unwrap_or(-1)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_net_connect(_channel: c_int, slot: u32, endpoint: u32) -> c_int {
    if !super::threads::threaded() {
        return io(|io| io.stream(slot, Stream::Connect(endpoint as usize)));
    }
    let Some(remote) = io_state::with(|io| io.endpoint(endpoint)).flatten() else {
        return IO_ERROR;
    };
    let mut fd = -1;
    let status = super::threads::unlocked(|| {
        stream_operation(&[remote], -1, &mut fd, Stream::Connect(0))
    });
    if status == 0 {
        io_state::with(|io| io.install_stream(slot, fd)).unwrap();
    }
    status
}

#[unsafe(no_mangle)]
extern "C" fn witchy_net_accept(_channel: c_int, slot: u32, wait: bool) -> c_int {
    let status = if wait && super::threads::threaded() {
        // The listener is a launch grant and remains open through shutdown.
        let Some(listener) = io_state::with(|io| io.sockets().0) else { return IO_ERROR };
        let mut fd = -1;
        let status = super::threads::unlocked(|| {
            stream_operation(&[], listener, &mut fd, Stream::Accept { wait })
        });
        if status == 0 {
            io_state::with(|io| io.install_stream(slot, fd)).unwrap();
        }
        status
    } else {
        io(|io| io.stream(slot, Stream::Accept { wait }))
    };
    if status == 0 {
        super::net_access::local_service::accepted_connection();
        ACCEPTED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    status
}

/// How many connections this program has accepted.
static ACCEPTED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(super) fn accepted() -> u64 {
    ACCEPTED.load(core::sync::atomic::Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_net_close(_channel: c_int, slot: u32) -> c_int {
    io(|io| io.stream(slot, Stream::Close))
}

// net_guest reserves the socket across this call, so neither close nor
// another transfer can reuse the descriptor. Only send and receive use it.
fn blocking_transfer(slot: u32, operation: Stream<'_>) -> c_int {
    if !super::threads::threaded() {
        return io(|io| io.stream(slot, operation));
    }
    let Some(mut fd) = io_state::with(|io| io.stream_fd(slot)).flatten() else {
        return IO_ERROR;
    };
    super::threads::unlocked(|| stream_operation(&[], -1, &mut fd, operation))
}

pub(super) fn witchy_net_send(_channel: c_int, slot: u32, bytes: &[u8]) -> c_int {
    blocking_transfer(slot, Stream::Send { bytes, wait: true })
}

pub(super) fn witchy_net_receive(_channel: c_int, slot: u32, bytes: &mut [u8]) -> c_int {
    blocking_transfer(slot, Stream::Receive { bytes, wait: true })
}

pub(super) fn witchy_net_try_send(_channel: c_int, slot: u32, bytes: &[u8]) -> c_int {
    io(|io| io.stream(slot, Stream::Send { bytes, wait: false }))
}

pub(super) fn witchy_net_try_receive(_channel: c_int, slot: u32, bytes: &mut [u8]) -> c_int {
    io(|io| io.stream(slot, Stream::Receive { bytes, wait: false }))
}

pub(super) fn witchy_net_poll(_channel: c_int, entries: &mut [u8; 17], timeout: u32) -> c_int {
    if timeout == 0 || !super::threads::threaded() {
        return io(|io| io.poll(entries, timeout));
    }
    let Some((listener, mut sockets)) = io_state::with(|io| io.sockets()) else { return IO_ERROR };
    if timeout > 5000 { return IO_ERROR; }
    // A raw integer poll entry does not keep a socket alive. Pin requested
    // descriptors for the unlocked wait so a recycled fd cannot be confused
    // with the original socket. The guest rechecks generation on return.
    // The listener is held until process shutdown.
    let mut complete = true;
    for (i, fd) in sockets.iter_mut().enumerate() {
        if entries[i + 1] & 4 != 0 && *fd >= 0 {
            *fd = super::sys::duplicate_close_on_exec(*fd, 3);
            complete &= *fd >= 0;
        } else {
            *fd = -1;
        }
    }
    let ok = complete && super::threads::unlocked(|| {
        super::socket_primitives::witchy_io_readiness(listener, &sockets, entries, timeout as c_int)
    });
    for copy in sockets {
        if copy >= 0 {
            unsafe extern "C" {
                safe fn close(fd: c_int) -> c_int;
            }
            close(copy);
        }
    }
    if !complete {
        // Descriptor pressure must not turn a readiness query into a trap.
        // Poll once under the lock and allow a spurious wakeup.
        return io(|io| io.poll(entries, 0));
    }
    if ok { 0 } else { IO_ERROR }
}

pub(super) fn witchy_io_file_open(_channel: c_int, slot: u32, path: &[u8], kind: u32) -> c_int {
    let open = match kind {
        6 => Open::FullDir,
        4 => Open::WriteDir,
        2 => Open::ReadDir,
        _ => Open::File,
    };
    io(|io| io.open(slot, open, path))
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

pub(super) fn open_snapshot(_channel: c_int, slot: u32, path: &[u8]) -> Result<u64, c_int> {
    io_state::with(|io| io.snapshot(slot, path)).unwrap_or(Err(IO_ERROR))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_file_close(_channel: c_int, slot: u32) -> c_int {
    io(|io| io.close_slot(slot))
}

pub(super) fn witchy_io_file_probe(_channel: c_int, path: &[u8]) -> c_int {
    io_state::with(|io| io.probe(path)).unwrap_or(0)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_directory_list(_channel: c_int, slot: u32, source: u8, plain: bool) -> c_int {
    io(|io| io.list(slot, source, plain))
}

pub(super) fn witchy_io_file_commit(_channel: c_int, slot: u32) -> c_int {
    io(|io| io.output_finish(slot, true))
}

/// Write `bytes` to the output in `slot`: the count, or a negative result.
pub(super) fn witchy_io_output_write(slot: u32, bytes: &[u8]) -> c_int {
    io(|io| io.output_write(slot, bytes))
}

pub(super) fn witchy_io_directory_change(
    _channel: c_int,
    source: u32,
    path: &[u8],
    operation: u8,
) -> c_int {
    let change = match operation {
        17 => DirectoryChange::Make,
        21 => DirectoryChange::RemoveFile,
        _ => DirectoryChange::RemoveEmptyDir,
    };
    io_state::with(|io| io.change(source, path, change)).unwrap_or(5)
}

pub(super) fn witchy_io_output_open(
    _channel: c_int,
    slot: u32,
    path: &[u8],
    exclusive: bool,
    append: bool,
) -> c_int {
    io(|io| io.output_open(slot, path, exclusive, append))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_io_output_drop(_channel: c_int, slot: u32) -> c_int {
    io(|io| io.output_finish(slot, false))
}

pub(super) fn witchy_io_rename(
    _channel: c_int, source: u32, from: &[u8], to: &[u8], exclusive: bool,
) -> c_int {
    io_state::with(|io| io.rename(source, from, to, exclusive)).unwrap_or(5)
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

/// Flush a launcher-owned byte queue whose first `length` bytes are pending.
/// The queue is consumed even if the socket fails, so close or retry cannot
/// resend a transmitted prefix.
pub(super) fn witchy_net_flush_queue(
    channel: c_int,
    slot: u32,
    bytes: &[u8],
    length: &mut usize,
) -> c_int {
    let left = core::mem::replace(length, 0);
    let Some(mut bytes) = bytes.get(..left) else {
        return IO_ERROR;
    };
    while !bytes.is_empty() {
        let sent = witchy_net_send(channel, slot, bytes);
        if sent <= 0 || sent as usize > bytes.len() {
            return IO_ERROR;
        }
        bytes = &bytes[sent as usize..];
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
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
