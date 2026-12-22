//! macOS ARM64 Seatbelt startup adapter.

use super::sys::{self, Stream};
use core::ffi::{CStr, c_char, c_int, c_void};
use core::ptr;
use core::sync::atomic::{AtomicU8, Ordering};

const READ_ONLY: c_int = 0;
const WRITE_ONLY: c_int = 1;
const READ_WRITE: c_int = 2;
const ACCESS_MASK: c_int = 3;
const NONBLOCK: c_int = 4;
const NOFOLLOW: c_int = 0x100;
const NOCTTY: c_int = 0x20000;
const CLOEXEC: c_int = 0x1000000;

// Darwin's 64-bit inode stat layout.
#[repr(C)]
pub(super) struct Stat {
    pub(super) device: i32,
    pub(super) mode: u16,
    pub(super) links: u16,
    pub(super) inode: u64,
    pub(super) uid: u32,
    gid: u32,
    special_device: i32,
    times: [[i64; 2]; 4],
    pub(super) size: i64,
    blocks: i64,
    block_size: i32,
    flags: u32,
    generation: u32,
    spare: i32,
    reserved: [i64; 2],
}

impl Stat {
    /// What a call fills in. Every field is an integer, so zero is a value of each.
    const ZERO: Self = Self {
        device: 0,
        mode: 0,
        links: 0,
        inode: 0,
        uid: 0,
        gid: 0,
        special_device: 0,
        times: [[0; 2]; 4],
        size: 0,
        blocks: 0,
        block_size: 0,
        flags: 0,
        generation: 0,
        spare: 0,
        reserved: [0; 2],
    };
}

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
    safe fn dup2(from: c_int, to: c_int) -> c_int;
    fn fstat(fd: c_int, stat: *mut Stat) -> c_int;
    fn fstatat(fd: c_int, name: *const c_char, info: *mut Stat, flags: c_int) -> c_int;
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
    fn fprintf(stream: *mut c_void, format: *const c_char, ...) -> c_int;
}

pub(super) fn stat(fd: c_int) -> Option<Stat> {
    let mut value = Stat::ZERO;
    // SAFETY: the call writes one `Stat`, and `value` is one.
    if unsafe { fstat(fd, &mut value) } != 0 {
        return None;
    }
    Some(value)
}

/// The object `name` names under the directory `fd`, looked up as `flags` say.
pub(super) fn stat_at(fd: c_int, name: &CStr, flags: c_int) -> Option<Stat> {
    let mut value = Stat::ZERO;
    // SAFETY: `name` is a C string, and the call writes one `Stat`.
    if unsafe { fstatat(fd, name.as_ptr(), &mut value, flags) } != 0 {
        return None;
    }
    Some(value)
}

fn restrict_stream(stream: c_int, mode: c_int) -> bool {
    let flags = sys::status_flags(stream);
    if flags < 0 {
        return false;
    }
    match flags & ACCESS_MASK {
        access if access == mode => return true,
        READ_WRITE => {}
        _ => return false,
    }

    // Keep only the requested direction. Reopen an interactive terminal
    // and confirm its identity before replacing the inherited descriptor.
    let mut path = [0u8; 1024];
    if sys::ttyname_r(stream, &mut path) != 0 {
        return false;
    }
    let Some(original) = stat(stream) else {
        return false;
    };
    // The call succeeded, so it wrote a name and the NUL after it.
    let Ok(path) = CStr::from_bytes_until_nul(&path) else {
        return false;
    };
    let fd = sys::open(
        path,
        mode | NOFOLLOW | NOCTTY | CLOEXEC | (flags & NONBLOCK),
    );
    if fd < 0 {
        return false;
    }
    let ok = stat(fd).is_some_and(|reopened| {
        reopened.mode & 0o170000 == 0o020000
            && original.device == reopened.device
            && original.inode == reopened.inode
            && original.special_device == reopened.special_device
            && dup2(fd, stream) == stream
    });
    close(fd) == 0 && ok
}

#[unsafe(no_mangle)]
extern "C" fn witchy_confine(
    output: bool,
    _allocator: bool,
    input: bool,
    channel: c_int,
) -> bool {
    // Every launch confines itself in process: the channel is the in-process
    // one, or -1 for a launch whose grants opened nothing.
    if channel != super::io_state::GUEST && channel != -1 {
        return false;
    }
    if output && !restrict_stream(1, WRITE_ONLY) {
        Stream::stderr().put(c"native sandbox requires write-only stdout or a terminal\n");
        return false;
    }
    if sys::stderr_enabled() && !restrict_stream(2, WRITE_ONLY) {
        return false;
    }
    if input && !restrict_stream(0, READ_ONLY) {
        Stream::stderr().put(c"native sandbox requires read-only stdin or a terminal\n");
        return false;
    }

    // After the checks above, which report on the caller's stderr.
    if !sys::reserve_standard_streams(output, input, super::exec_programs::configured()) {
        Stream::stderr().put(c"native sandbox could not reserve the standard streams\n");
        return false;
    }
    if wants_profile() && !install_profile() {
        return false;
    }
    let mut kept = [-1; KEPT];
    let held = held_descriptors(&mut kept);
    // It keeps the descriptors it was started with, to pass to them.
    if !super::exec_programs::configured()
        && !super::seatbelt_fds::witchy_close_inherited_keeping(output, input, &kept[..held]) {
        Stream::stderr().put(c"native sandbox descriptor cleanup failed\n");
        return false;
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn witchy_install_sandbox(output: bool, allocator: bool) -> bool {
    witchy_confine(output, allocator, false, -1)
}

/// What the launch manifest says of the profile: 0 nothing, 1 off, 2 on.
static CHOICE: AtomicU8 = AtomicU8::new(0);

/// Record the manifest's `seatbelt` entry, before confinement reads it.
pub(super) fn choose(install: bool) {
    CHOICE.store(1 + u8::from(install), Ordering::Relaxed);
}

/// Whether this launch installs a profile. Checked Witchy code reaches only
/// what its capabilities name, so by default the profile, which costs
/// milliseconds, is for a program with C code or one that starts others, which
/// inherit it. The manifest can say otherwise.
///
/// macOS refuses a second profile, so a Witchy program that installs its own
/// cannot start under one: its parent's manifest says `sandbox = false`.
fn wants_profile() -> bool {
    !super::exec_programs::unconfined()
        && match CHOICE.load(Ordering::Relaxed) {
            0 => super::foreign_code() || super::exec_programs::configured(),
            choice => choice == 2,
        }
}

const PATH_MAX: usize = 1024;
const PARAMETERS: usize = 24;
const PARAMETER_NAMES: [&CStr; PARAMETERS] = [
    c"P0", c"P1", c"P2", c"P3", c"P4", c"P5", c"P6", c"P7", c"P8", c"P9", c"P10", c"P11",
    c"P12", c"P13", c"P14", c"P15", c"P16", c"P17", c"P18", c"P19", c"P20", c"P21", c"P22",
    c"P23",
];
const KEPT: usize = 13 + super::read_aliases::CAPACITY + 1;

/// The descriptors the program keeps through confinement: what the
/// I/O state holds, the launch lock, the service, the granted file, read
/// aliases and the directory of the programs it may name.
fn held_descriptors(out: &mut [c_int; KEPT]) -> usize {
    let io = super::net_access::grant_descriptors();
    out[..5].copy_from_slice(&io);
    out[5] = super::launch_lock::descriptor();
    out[6] = super::net_access::local_service::descriptor();
    out[7] = super::file_grant::descriptor();
    let aliases = super::read_aliases::descriptors();
    out[8..8 + aliases.len()].copy_from_slice(&aliases);
    out[8 + aliases.len()] = super::exec_programs::descriptor();
    9 + aliases.len()
}

/// Build the profile of the launch's grants and apply it to this process.
fn install_profile() -> bool {
    let mut profile = Profile::new();
    if !profile.allow_grants() {
        Stream::stderr().put(c"native sandbox could not describe its grants\n");
        return false;
    }
    let mut parameters = [ptr::null(); 2 * PARAMETERS + 1];
    for (index, value) in profile.values[..profile.count].iter().enumerate() {
        parameters[2 * index] = PARAMETER_NAMES[index].as_ptr();
        parameters[2 * index + 1] = value.as_ptr().cast();
    }
    let mut error = ptr::null_mut();
    // SAFETY: the profile is a C string, and `parameters` holds name and
    // value pairs of C strings that outlive the call, then a null.
    let installed = unsafe {
        sandbox_init_with_parameters(profile.text.as_ptr().cast(), 0, parameters.as_ptr(), &mut error)
    };
    if installed != 0 {
        let message = if error.is_null() {
            c"failed".as_ptr()
        } else {
            error
        };
        // SAFETY: the format takes one string, and `message` is the error the
        // call gave or a literal.
        unsafe {
            fprintf(
                Stream::stderr().as_ptr(),
                c"native sandbox Seatbelt installation: %s\n".as_ptr(),
                message,
            )
        };
    }
    unsafe { sandbox_free_error(error) };
    installed == 0
}

/// A Seatbelt profile that allows what the launch granted, and nothing else.
/// Paths travel as parameters, so no path text is ever parsed as profile.
struct Profile {
    text: [u8; 8192],
    length: usize,
    values: [[u8; PATH_MAX + 1]; PARAMETERS],
    count: usize,
}

impl Profile {
    fn new() -> Self {
        let mut profile = Self {
            text: [0; 8192],
            length: 0,
            values: [[0; PATH_MAX + 1]; PARAMETERS],
            count: 0,
        };
        profile.push(b"(version 1)\n(deny default)\n");
        profile
    }

    fn push(&mut self, bytes: &[u8]) -> bool {
        // Keep a NUL after the text.
        let Some(place) = self.text.get_mut(self.length..self.length + bytes.len() + 1) else {
            return false;
        };
        place[..bytes.len()].copy_from_slice(bytes);
        place[bytes.len()] = 0;
        self.length += bytes.len();
        true
    }

    /// A new parameter holding the path `fd` was opened at.
    fn path_of(&mut self, fd: c_int) -> Option<&'static [u8]> {
        const F_GETPATH: c_int = 50;
        let index = self.count;
        let value = self.values.get_mut(index)?;
        // SAFETY: F_GETPATH writes at most PATH_MAX bytes and a NUL.
        if fd < 0 || unsafe { fcntl(fd, F_GETPATH, value.as_mut_ptr()) } != 0 {
            return None;
        }
        self.count += 1;
        PARAMETER_NAMES[index].to_bytes().into()
    }

    fn allow_path(&mut self, operations: &[u8], fd: c_int, subpath: bool) -> bool {
        let Some(name) = self.path_of(fd) else {
            return false;
        };
        let filter: &[u8] = if subpath { b"subpath" } else { b"literal" };
        self.push(b"(allow ")
            && self.push(operations)
            && self.push(b" (")
            && self.push(filter)
            && self.push(b" (param \"")
            && self.push(name)
            && self.push(b"\")))\n")
    }

    fn allow_grants(&mut self) -> bool {
        let [listener, read, write, output, staging] = super::net_access::grant_descriptors();
        const READ: &[u8] = b"file-read*";
        const BOTH: &[u8] = b"file-read* file-write*";
        // A root that takes the user's paths reads anywhere the user can.
        (if super::dir_access::user_paths_granted() { self.push(b"(allow file-read*)\n") } else { read < 0 || self.allow_path(READ, read, true) })
            && (write < 0 || self.allow_path(BOTH, write, true))
            && (output < 0 || self.allow_path(BOTH, output, true))
            && (staging < 0 || self.allow_path(BOTH, staging, true))
            && super::read_aliases::descriptors().into_iter()
                .all(|alias| alias < 0 || self.allow_path(READ, alias, true))
            && (listener < 0 || self.push(b"(allow network-inbound network-bind (local ip))\n"))
            && (super::net_access::dial_ports().1 == 0
                || self.push(b"(allow network-outbound (remote ip))\n"))
            && (!super::exec_programs::configured() || self.allow_programs())
    }

    /// Start the system's programs and those of the grant's directory. They
    /// inherit this profile, so this is also what they need to run at all.
    fn allow_programs(&mut self) -> bool {
        const RUN: &[u8] = b"process-exec* file-read* file-map-executable";
        self.push(
            b"(allow process-fork sysctl-read)\n\
            (allow signal process-info* (target same-sandbox))\n\
            (allow process-exec* file-read* file-map-executable (subpath \"/usr\") (subpath \"/bin\") (subpath \"/sbin\") (subpath \"/System\") (subpath \"/Library/Apple\") (subpath \"/Library/Developer\"))\n\
            (allow file-read* (literal \"/\") (subpath \"/private/etc\") (subpath \"/private/var/db/dyld\") (subpath \"/private/var/db/timezone\") (subpath \"/private/var/select\") (literal \"/private/var/db/xcode_select_link\") (subpath \"/dev/fd\") (literal \"/dev/random\") (literal \"/dev/urandom\"))\n\
            (allow file-read* file-write-data file-ioctl (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))\n\
            (allow file-read-metadata (literal \"/etc\") (literal \"/var\") (literal \"/tmp\") (literal \"/dev\"))\n",
        ) && self.allow_path(RUN, super::exec_programs::descriptor(), true)
            && self.allow_startup_directory()
            && self.allow_ancestors()
    }
    /// List, but read nothing in, the directory this program was started in:
    /// each program it starts begins there, and macOS opens the directory to
    /// find its path (`getcwd`), as every shell does.
    fn allow_startup_directory(&mut self) -> bool {
        let here = sys::open(c".", READ_ONLY | CLOEXEC);
        // One that cannot be opened is left out: no program can list it either.
        let ok = here < 0 || self.allow_path(b"file-read*", here, false);
        if here >= 0 {
            close(here);
        }
        ok
    }

    /// Look up, but not read, the directories above each granted path: a
    /// program resolves its own path and its working directory.
    fn allow_ancestors(&mut self) -> bool {
        (0..self.count).all(|index| {
            self.push(b"(allow file-read-metadata (path-ancestors (param \"")
                && self.push(PARAMETER_NAMES[index].to_bytes())
                && self.push(b"\")))\n")
        })
    }
}
