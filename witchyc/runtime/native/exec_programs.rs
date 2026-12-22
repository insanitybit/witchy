//! Where `Exec` finds a program. `Exec` is the authority to run arbitrary code as the user, so
//! nothing here restricts which program that is: a name with a `/` is a path, as given or from
//! the current directory, and a plain name is a file in the grant's directory.
use super::global::Global;
use super::sys;
use core::ffi::{CStr, c_int};

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

#[cfg(target_os = "macos")]
const DIRECTORY: c_int = 0x0110_0000;
#[cfg(target_os = "linux")]
const DIRECTORY: c_int = sys::linux_abi::O_DIRECTORY | 0o2000000;

/// The grant's directory, or -1 without a grant. Set at launch, before the program runs.
static GRANTED: Global<c_int> = Global::new(-1);

pub(super) fn configured() -> bool {
    GRANTED.get() >= 0
}

/// Whether the manifest turned the sandbox off (`[launch] sandbox = false`).
static UNCONFINED: Global<bool> = Global::new(false);

pub(super) fn leave_unconfined() {
    UNCONFINED.set(true);
}

/// Whether this launch installs no OS sandbox. A sandbox is inherited by each program started
/// under it, so a program whose children need more than its own grants asks for none.
pub(super) fn unconfined() -> bool {
    configured() && UNCONFINED.get()
}

/// What programs of the system are, and read as they start.
#[cfg(target_os = "linux")]
pub(super) const SYSTEM: [&CStr; 8] = [
    c"/usr", c"/bin", c"/sbin", c"/lib", c"/lib32", c"/lib64", c"/etc", c"/proc",
];

pub(super) fn descriptor() -> c_int {
    GRANTED.get()
}

/// `directory` is owned on success.
pub(super) fn configure(directory: c_int) -> bool {
    if directory < 0 || configured() {
        return false;
    }
    GRANTED.set(directory);
    true
}

/// Open the directory at `path`.
pub(super) fn open_directory(path: &CStr) -> c_int {
    above_streams(sys::open(path, DIRECTORY))
}

fn above_streams(fd: c_int) -> c_int {
    if !(0..=2).contains(&fd) {
        return fd;
    }
    let moved = sys::duplicate_close_on_exec(fd, 3);
    close(fd);
    moved
}

/// Open the directory that holds this executable, where an installation keeps the programs that
/// belong together. A link to the executable leads to the directory of the file itself.
pub(super) fn own_directory() -> c_int {
    let mut path = [0u8; 4097];
    if !executable(&mut path) {
        return -1;
    }
    let end = path.iter().position(|&byte| byte == 0).unwrap_or(0);
    let Some(slash) = path[..end].iter().rposition(|&byte| byte == b'/') else {
        return -1;
    };
    path[slash.max(1)] = 0;
    CStr::from_bytes_until_nul(&path).map_or(-1, open_directory)
}

#[cfg(target_os = "macos")]
fn executable(out: &mut [u8; 4097]) -> bool {
    unsafe extern "C" {
        fn _NSGetExecutablePath(out: *mut core::ffi::c_char, size: *mut u32) -> c_int;
    }
    let mut named = [0u8; 4097];
    let mut size = named.len() as u32;
    // SAFETY: the call writes at most `size` bytes, its NUL included.
    if unsafe { _NSGetExecutablePath(named.as_mut_ptr().cast(), &mut size) } != 0 {
        return false;
    }
    let Ok(named) = CStr::from_bytes_until_nul(&named) else {
        return false;
    };
    // The open follows links, so the descriptor's path is the file's own.
    let fd = sys::open(named, 0x0100_0000);
    let found = sys::descriptor_path(fd, out);
    if fd >= 0 {
        close(fd);
    }
    found
}

#[cfg(target_os = "linux")]
fn executable(out: &mut [u8; 4097]) -> bool {
    unsafe extern "C" {
        fn readlink(path: *const core::ffi::c_char, out: *mut core::ffi::c_char, size: usize) -> isize;
    }
    // SAFETY: the call writes at most the size given, which leaves room for a NUL.
    let length = unsafe {
        readlink(c"/proc/self/exe".as_ptr(), out.as_mut_ptr().cast(), out.len() - 1)
    };
    if length <= 0 || length as usize >= out.len() - 1 {
        return false;
    }
    out[length as usize] = 0;
    true
}

/// Write the path of the program `name` to `out`, NUL included. It is absolute, so a command's
/// own directory never changes which program it runs.
pub(super) fn path(name: &[u8], out: &mut [u8; 8192]) -> bool {
    if name.is_empty() || name.contains(&0) {
        return false;
    }
    let mut base = [0u8; 4097];
    let mut at = 0;
    if name[0] != b'/' {
        let found = if name.contains(&b'/') {
            let here = sys::open(c".", DIRECTORY);
            let found = sys::descriptor_path(here, &mut base);
            if here >= 0 {
                close(here);
            }
            found
        } else {
            sys::descriptor_path(descriptor(), &mut base)
        };
        if !found {
            return false;
        }
        at = base.iter().position(|&byte| byte == 0).unwrap_or(0);
        out[..at].copy_from_slice(&base[..at]);
        out[at] = b'/';
        at += 1;
    }
    let Some(place) = out.get_mut(at..at + name.len() + 1) else {
        return false;
    };
    place[..name.len()].copy_from_slice(name);
    place[name.len()] = 0;
    true
}

#[cfg(test)]
pub(super) fn clear_test_programs() {
    let held = GRANTED.get();
    if held >= 0 {
        assert_eq!(close(held), 0);
    }
    GRANTED.set(-1);
}

#[cfg(test)]
#[test]
fn a_plain_name_is_in_the_grants_directory_and_a_path_is_a_path() {
    let _grants = super::global::test_grants();
    assert!(configure(own_directory()));
    let resolve = |name: &str| {
        let mut out = [0u8; 8192];
        path(name.as_bytes(), &mut out)
            .then(|| CStr::from_bytes_until_nul(&out).unwrap().to_str().unwrap().to_owned())
    };
    let own = std::env::current_exe().unwrap().canonicalize().unwrap();
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    let name = own.file_name().unwrap().to_str().unwrap();
    assert_eq!(resolve(name).as_deref(), own.to_str());
    assert_eq!(resolve("/bin/ls").as_deref(), Some("/bin/ls"));
    assert_eq!(resolve("../tool").as_deref(), here.join("../tool").to_str());
    assert_eq!(resolve(""), None);
    assert_eq!(resolve("a\0b"), None);
    clear_test_programs();
}
