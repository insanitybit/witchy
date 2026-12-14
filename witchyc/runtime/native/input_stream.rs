//! Standard input, streamed as the program reads it, and `--input=PATH`
//! bound as standard input before `main`.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use super::file_identity::Identity;
#[cfg(target_os = "linux")]
use super::linux_stat::stat;
#[cfg(target_os = "macos")]
use super::seatbelt::stat;
use core::ffi::c_int;

unsafe extern "C" {
    safe fn dup2(from: c_int, to: c_int) -> c_int;
    safe fn close(fd: c_int) -> c_int;
}

fn witchy_bind_input_file(path: &core::ffi::CStr, identity: Option<&Identity>) -> bool {
    // O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK.
    #[cfg(target_os = "macos")]
    let fd = super::sys::open(path, 0x2100_0004);
    #[cfg(target_os = "linux")]
    let fd = super::linux_stat::open_no_symlinks(path);
    if fd < 0 {
        return false;
    }
    bind_opened(fd, identity, false)
}

/// Consume a launch-resolved descriptor and bind it as stdin. Inherited pipes
/// are allowed only when the trusted resolver opened them as an input source.
pub(super) fn bind_opened(fd: c_int, identity: Option<&Identity>, allow_pipe: bool) -> bool {
    if fd < 0 {
        return false;
    }
    let ok = stat(fd).is_some_and(|info| {
        (super::secret_guard::safe_file(&info)
            || (allow_pipe
                && info.mode & 0o170000 == 0o010000
                && !super::secret_guard::secret(&info)))
            && info.size >= 0
            && identity.is_none_or(|identity| {
                identity.device == info.device as u64 && identity.inode == info.inode
            })
            && dup2(fd, 0) == 0
    });
    if fd != 0 {
        close(fd);
    }
    ok
}

/// Refuse a secret source or multiply linked regular file on stdin, including
/// inherited stdin that was not bound by pathname.
pub(super) fn safe_stdin() -> bool {
    stat(0).is_some_and(|info| {
        !super::secret_guard::secret(&info) && (info.mode & 0o170000 != 0o100000 || info.links == 1)
    })
}

fn trap() -> ! {
    hardware_trap::trap()
}

/// Standard input's read-ahead, which byte reads and bulk reads share: one cursor.
struct Buffer {
    bytes: [u8; 8192],
    at: usize,
    end: usize,
}

// All entry points share this cursor. Either the issuing thread is the
// only possible reader, or every operation holds the stdin lock.
static INPUT: super::global::State<Buffer> = super::global::State::new(Buffer { bytes: [0; 8192], at: 0, end: 0 });

/// One `read(2)` of stdin into `out`: the count, 0 at the end. An error traps.
fn read_stdin(out: &mut [u8]) -> usize {
    loop {
        let count = super::sys::read(0, out);
        if count >= 0 {
            return count as usize;
        }
        if super::errno::get() != 4 {
            trap();
        }
    }
}

/// Drain any read-ahead first. Otherwise read directly into the borrowed slice.
fn read_some(out: &mut [u8]) -> usize {
    INPUT.with(|buffer| {
        if buffer.at == buffer.end {
            return read_stdin(out);
        }
        let count = out.len().min(buffer.end - buffer.at);
        out[..count].copy_from_slice(&buffer.bytes[buffer.at..buffer.at + count]);
        buffer.at += count;
        count
    })
}

impl Buffer {
    #[cold]
    #[inline(never)]
    fn refill(&mut self) {
        self.at = 0;
        self.end = read_stdin(&mut self.bytes);
    }

    #[inline(always)]
    fn next_byte(&mut self) -> Option<u8> {
        if self.at == self.end {
            self.refill();
            if self.end == 0 {
                return None;
            }
        }
        let byte = self.bytes[self.at];
        self.at += 1;
        Some(byte)
    }
}

/// `Console<Read>.next_bytes`: read into the caller's slice what stdin has now, up to its
/// length; 0 at the end. It shares the byte reader's cursor.
// SAFETY: the emitter passes a uniquely borrowed byte slice for the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_read_input_bulk(grant: u64, address: u64, length: usize) -> u64 {
    if grant != 8 {
        trap();
    }
    if length == 0 {
        return 0;
    }
    if address == 0 || length > isize::MAX as usize {
        trap();
    }
    // SAFETY: this is the caller's exclusive slice. No pointer escapes.
    let output = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length) };
    super::threads::input(|| read_some(output) as u64)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_read(grant: u64, run: u64) -> u64 {
    if grant != 8 {
        trap();
    }
    super::threads::input(|| INPUT.with(|buffer| read_run(buffer, run)))
}

/// SAFETY: native lowering selects this entry only when no worker can
/// access stdin, even via a helper, scheduled task or bulk read. A guest
/// task cannot switch during a read. The grant check still applies.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_read_local(grant: u64, run: u64) -> u64 {
    if grant != 8 {
        trap();
    }
    INPUT.with(|buffer| read_run(buffer, run))
}

#[inline(always)]
fn read_run(buffer: &mut Buffer, run: u64) -> u64 {
    if run == 0 {
        return buffer.next_byte().map_or(256, u64::from);
    }
    read_multiple(buffer)
}

#[inline(never)]
fn read_multiple(buffer: &mut Buffer) -> u64 {
    let mut word = 0;
    let mut count = 0;
    for position in 0..7 {
        let Some(byte) = buffer.next_byte() else { break };
        word |= u64::from(byte) << (8 * position);
        count += 1;
        if byte == b'\n' || byte >= 128 {
            break;
        }
    }
    word | (count << 56)
}

/// Bind a named input file as standard input before `main`. The pathname
/// and optional identity are borrowed from the launcher, and `stderr` is its
/// diagnostic stream.
pub(super) fn witchy_launch_input(
    path: Option<&core::ffi::CStr>,
    opened: c_int,
    identity: Option<&super::file_identity::Identity>,
    stderr: super::sys::Stream,
) -> bool {
    let error = if opened >= 0 {
        if bind_opened(opened, identity, true) {
            return true;
        }
        c"--input=PATH requires a regular file without symlinks matching any identity\n"
    } else if let Some(path) = path {
        if witchy_bind_input_file(path, identity) {
            return true;
        }
        c"--input=PATH requires a regular file without symlinks matching any identity\n"
    } else {
        if identity.is_none() {
            return true;
        }
        c"--input=PATH requires a regular file without symlinks matching any identity\n"
    };
    stderr.put(error);
    false
}
