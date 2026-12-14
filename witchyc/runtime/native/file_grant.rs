//! The launch's `File<Read>` grant: a descriptor the program reads as it asks,
//! or the bytes of a link in a locked directory.

#[path = "hardware_trap.rs"]
mod hardware_trap;

use super::global::State;
#[cfg(target_os = "linux")]
use super::linux_stat::stat;
#[cfg(target_os = "macos")]
use super::seatbelt::stat;
use super::sys::Stream;
use core::ffi::{CStr, c_int};

unsafe extern "C" {
    fn readlinkat(directory: c_int, name: *const core::ffi::c_char, out: *mut u8, size: usize) -> isize;
    safe fn close(fd: c_int) -> c_int;
    safe fn exit(status: c_int) -> !;
}

const EINTR: c_int = 4;
const ENOENT: c_int = 2;
const BUFFER: usize = 8192;

/// What the grant reads from, and the bytes read ahead of the program, as
/// Rust's `BufReader` keeps them.
struct Held {
    /// The granted descriptor, or -1 for a link's bytes, which are all in `buffer`.
    fd: c_int,
    /// Bytes the program has not read yet, counted from its length at launch.
    remaining: u64,
    buffer: [u8; BUFFER],
    start: usize,
    end: usize,
}

static FILE: State<Option<Held>> = State::new(None);

fn trap() -> ! {
    hardware_trap::trap()
}

/// The length of a regular file with one link that is no secret's source,
/// or a failure code.
pub(super) fn regular_length(fd: c_int) -> Result<u64, u8> {
    let info = stat(fd).ok_or(5u8)?;
    if !super::secret_guard::safe_file(&info) {
        return Err(2);
    }
    u64::try_from(info.size).map_err(|_| 5)
}

/// The granted descriptor, which the sandbox keeps open, or -1.
pub(super) fn descriptor() -> c_int {
    FILE.with(|file| file.as_ref().map_or(-1, |held| held.fd))
}

fn hold(held: Held) -> bool {
    FILE.with(|file| file.is_none() && file.replace(held).is_none())
}

/// Hold a descriptor the launch resolver opened.
fn bind_opened(fd: c_int) -> bool {
    if fd < 0 {
        return false;
    }
    let Ok(remaining) = regular_length(fd) else {
        close(fd);
        return false;
    };
    let held = Held { fd, remaining, buffer: [0; BUFFER], start: 0, end: 0 };
    hold(held) || {
        close(fd);
        false
    }
}

/// Open and hold the file a pathname names, following no symlink.
fn bind_path(path: Option<&CStr>) -> bool {
    let Some(path) = path else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let fd = super::sys::open(path, 0x2100_0004);
    #[cfg(target_os = "linux")]
    let fd = super::linux_stat::open_no_symlinks(path);
    bind_opened(fd)
}

/// Hold the bytes of a link entry in the locked directory. Passing them
/// through `File<Read>` gives the program no resolution authority.
fn bind_link(directory: c_int, name: &CStr) -> bool {
    const LIMIT: usize = 1024;
    let mut held = Held { fd: -1, remaining: 0, buffer: [0; BUFFER], start: 0, end: 0 };
    let len = loop {
        // SAFETY: the buffer holds more than LIMIT + 1 bytes. The launcher holds a lock on
        // the directory and admitted the name as a single basename.
        let read = unsafe { readlinkat(directory, name.as_ptr(), held.buffer.as_mut_ptr(), LIMIT + 1) };
        if read >= 0 {
            break read as usize;
        }
        match super::errno::get() {
            ENOENT => break 0,
            EINTR => continue,
            _ => return false,
        }
    };
    if len > LIMIT {
        return false;
    }
    held.end = len;
    held.remaining = len as u64;
    hold(held)
}

pub(super) enum Source<'a> {
    File { path: Option<&'a CStr>, fd: c_int },
    LockedLink { directory: c_int, name: &'a CStr },
}

impl Source<'_> {
    fn bind(&self) -> bool {
        match *self {
            Self::File { fd, .. } if fd >= 0 => bind_opened(fd),
            Self::File { path, .. } => bind_path(path),
            Self::LockedLink { directory, name } => bind_link(directory, name),
        }
    }
}

impl Held {
    /// Read ahead when nothing is buffered. False at the end of the file.
    fn fill(&mut self) -> bool {
        if self.start < self.end {
            return true;
        }
        if self.fd < 0 {
            return false;
        }
        loop {
            let count = super::sys::read(self.fd, &mut self.buffer);
            if count < 0 && super::errno::get() == EINTR {
                continue;
            }
            if count < 0 {
                super::sys::write(2, b"witchy: native file read failed; the run is stopped\n");
                exit(2);
            }
            self.start = 0;
            self.end = count as usize;
            return count > 0;
        }
    }

    fn consumed(&mut self, count: usize) {
        self.start += count;
        self.remaining = self.remaining.saturating_sub(count as u64);
    }
}

fn with_held<R>(f: impl FnOnce(&mut Held) -> R) -> R {
    FILE.with(|file| match file.as_mut() {
        Some(held) => f(held),
        None => trap(),
    })
}

#[unsafe(no_mangle)]
extern "C" fn witchy_snapshot_check() {
    with_held(|_| ());
}

#[unsafe(no_mangle)]
extern "C" fn witchy_snapshot_remaining() -> u64 {
    with_held(|held| held.remaining)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_snapshot_byte() -> u64 {
    with_held(|held| {
        if !held.fill() {
            return 256;
        }
        let byte = held.buffer[held.start];
        held.consumed(1);
        u64::from(byte)
    })
}

/// For a nonzero result, the program's output must be writable for that
/// many bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_snapshot_read(out: *mut u8, count: usize) -> u64 {
    if count == 0 {
        return with_held(|_| 0);
    }
    if out.is_null() {
        trap();
    }
    // SAFETY: the caller supplies `count` writable bytes at `out`.
    let out = unsafe { core::slice::from_raw_parts_mut(out, count) };
    with_held(|held| {
        if held.start == held.end && held.fd >= 0 && count >= BUFFER {
            // A large read goes straight to the program's buffer.
            loop {
                let got = super::sys::read(held.fd, out);
                if got < 0 && super::errno::get() == EINTR {
                    continue;
                }
                if got < 0 {
                    super::sys::write(2, b"witchy: native file read failed; the run is stopped\n");
                    exit(2);
                }
                held.remaining = held.remaining.saturating_sub(got as u64);
                return got as u64;
            }
        }
        if !held.fill() {
            return 0;
        }
        let len = count.min(held.end - held.start);
        out[..len].copy_from_slice(&held.buffer[held.start..held.start + len]);
        held.consumed(len);
        len as u64
    })
}

#[unsafe(no_mangle)]
extern "C" fn witchy_snapshot_close() {
    let held = FILE.with(|file| file.take());
    let Some(held) = held else { trap() };
    if held.fd >= 0 {
        close(held.fd);
    }
}

/// Check path-backed grants in launch diagnostic order and bind the direct
/// read grant. `stderr` is the launcher's diagnostic stream.
pub(super) fn witchy_bind_path_grants(required: u64, supplied: u64, file: Source<'_>, stderr: Stream) -> bool {
    const READ_FILE: u64 = 256;
    let error = if required & READ_FILE != 0 && (supplied & READ_FILE == 0 || !file.bind()) {
        if matches!(file, Source::LockedLink { .. }) {
            Some(c"File<Read> requires a symbolic link within the locked directory\n")
        } else {
            Some(c"File<Read> requires a regular file with one link, reached without symlinks, that is no secret's source\n")
        }
    } else {
        let missing = required & !supplied;
        [
            (512, c"Listener requires --listen=IP:PORT\n"),
            (1024, c"Dir<Read> requires --dir=PATH\n"),
            (2048, c"File<Write> requires --write-file=PATH\n"),
            (4096, c"Dir<Write> requires --write-dir=PATH\n"),
        ]
        .into_iter()
        .find_map(|(grant, message)| (missing & grant != 0).then_some(message))
    };
    if let Some(message) = error {
        stderr.put(message);
        return false;
    }
    true
}

#[cfg(test)]
#[test]
fn a_granted_file_refuses_hard_links_and_reads_as_asked() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // Resolve only the test parent. On macOS TMPDIR can start with a
    // symlink, which the grant quite deliberately refuses to traverse.
    let parent = std::env::temp_dir().canonicalize().unwrap();
    let root = parent.join(format!("witchy-file-grant-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("file"), b"ok").unwrap();
    std::fs::hard_link(root.join("file"), root.join("link")).unwrap();
    let path = CString::new(root.join("file").as_os_str().as_bytes()).unwrap();
    let fd = super::sys::open(&path, 0);
    assert!(fd >= 0);
    assert_eq!(regular_length(fd), Err(2));
    close(fd);
    std::fs::remove_file(root.join("link")).unwrap();
    assert!(bind_path(Some(&path)));
    assert_eq!(witchy_snapshot_remaining(), 2);
    assert_eq!(witchy_snapshot_byte(), u64::from(b'o'));
    let mut rest = [0u8; 4];
    assert_eq!(unsafe { witchy_snapshot_read(rest.as_mut_ptr(), rest.len()) }, 1);
    assert_eq!(rest[0], b'k');
    assert_eq!(witchy_snapshot_byte(), 256);
    assert_eq!(witchy_snapshot_remaining(), 0);
    witchy_snapshot_close();
    std::fs::remove_dir_all(root).unwrap();
}
