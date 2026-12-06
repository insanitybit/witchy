//! One scoped SQLite transaction over a private stream. The launcher owns the
//! sandbox and gives the broker a validated grant and its end of the stream.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
    vec,
};
use witchy_sqlite_scope::{Grant, MAX_REPLY_BYTES, request_fits};

const TRANSACTION_TIMEOUT: Duration = Duration::from_secs(5);
const WORDS: usize = 4;
const HEADER_BYTES: usize = WORDS * size_of::<u32>();

/// Serve one request, then close the stream. Trailing frames have no authority.
/// The header contains the lengths of the plan, bindings, blob, and reply
/// buffer as big-endian u32s. A reply is its length, then the engine's bytes.
pub fn serve(
    mut channel: UnixStream,
    grant: &Grant,
    launch_deadline: Option<Instant>,
) -> io::Result<()> {
    let mut header = [0; HEADER_BYTES];
    let mut read = |buffer: &mut [u8], left| {
        channel.set_read_timeout(Some(left))?;
        (&channel).read(buffer)
    };
    // Idle time before the guest invokes SQLite counts only toward the launch
    // deadline. Once framing starts, the request keeps a single shorter limit.
    if let Some(end) = launch_deadline {
        transfer(&mut header[..1], end, &mut read)?;
    } else {
        channel.set_read_timeout(None)?;
        (&channel).read_exact(&mut header[..1])?;
    }
    let local_deadline = Instant::now() + TRANSACTION_TIMEOUT;
    let deadline = launch_deadline.map_or(local_deadline, |end| end.min(local_deadline));
    transfer(&mut header[1..], deadline, &mut read)?;
    let [plan, bindings, blob, capacity] = core::array::from_fn(|i| {
        let offset = i * size_of::<u32>();
        u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap()) as usize
    });
    if !request_fits(plan, bindings, blob, capacity) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid SQLite request lengths",
        ));
    }
    // request_fits bounds all three addends before allocation or database access.
    let mut request = vec![0; plan + bindings + blob];
    transfer(&mut request, deadline, read)?;
    let (plan, rest) = request.split_at(plan);
    let (bindings, blob) = rest.split_at(bindings);
    let mut reply = grant
        .execute(
            plan,
            bindings,
            blob,
            capacity.min(MAX_REPLY_BYTES),
            deadline,
        )
        .unwrap_or_else(|| vec![2]);
    let mut length = (reply.len() as u32).to_be_bytes();
    let mut write = |buffer: &mut [u8], left| {
        channel.set_write_timeout(Some(left))?;
        channel.write(buffer)
    };
    transfer(&mut length, deadline, &mut write)?;
    transfer(&mut reply, deadline, write)
}

/// Recompute the remaining time on every system call, including retries after
/// short I/O. A peer cannot extend its deadline by sending a byte at a time.
fn transfer(
    mut buffer: &mut [u8],
    deadline: Instant,
    mut copy: impl FnMut(&mut [u8], Duration) -> io::Result<usize>,
) -> io::Result<()> {
    while !buffer.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match copy(buffer, left) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => buffer = &mut buffer[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
