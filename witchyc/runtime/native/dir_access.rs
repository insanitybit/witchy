//! Descriptor-relative directory traversal.

#[cfg(target_os = "linux")]
use super::linux_stat::{Stat, stat};
#[cfg(target_os = "macos")]
use super::seatbelt::{Stat, stat};
use super::global::{Global, Table};
use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem::MaybeUninit,
};

static PUBLIC_DIRECTORY_OUTPUT: Global<bool> = Global::new(false);
static SYNC_ROOT_OUTPUT: Global<bool> = Global::new(false);
static ROOT_OUTPUT_LINK: Global<bool> = Global::new(false);

pub(super) fn enable_public_directory_output() {
    PUBLIC_DIRECTORY_OUTPUT.set(true);
}

pub(super) fn public_directory_output() -> bool {
    PUBLIC_DIRECTORY_OUTPUT.get()
}

fn publish_mode(fd: c_int, mode: u16) -> bool {
    #[cfg(target_os = "macos")]
    type Mode = u16;
    #[cfg(target_os = "linux")]
    type Mode = u32;
    unsafe extern "C" { safe fn fchmod(fd: c_int, mode: Mode) -> c_int; }
    fchmod(fd, Mode::from(mode)) == 0
}

fn sync_descriptor(fd: c_int) -> bool {
    unsafe extern "C" { safe fn fsync(fd: c_int) -> c_int; }
    while fsync(fd) != 0 {
        if super::errno::get() != 4 {
            return false;
        }
    }
    true
}

pub(super) fn set_root_output_link() {
    ROOT_OUTPUT_LINK.set(true);
}

pub(super) fn root_output_is_link() -> bool {
    ROOT_OUTPUT_LINK.get()
}

pub(super) fn require_root_output_sync() {
    SYNC_ROOT_OUTPUT.set(true);
}

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
    safe fn witchy_exec_guarded() -> bool;
    safe fn witchy_exec_program(device: u64, inode: u64) -> bool;
    safe fn _exit(code: c_int) -> !;
}

#[cfg(target_os = "macos")]
const CLOEXEC: c_int = 0x0100_0000;
#[cfg(target_os = "linux")]
const CLOEXEC: c_int = 0o2000000;
#[cfg(target_os = "macos")]
const NOFOLLOW_ANY: c_int = 0x2000_0000;
#[cfg(target_os = "linux")]
const NOFOLLOW_ANY: c_int = super::sys::linux_abi::O_NOFOLLOW;
#[cfg(target_os = "macos")]
const NONBLOCK: c_int = 4;
#[cfg(target_os = "linux")]
const NONBLOCK: c_int = 0o4000;
const NO_LINK_READ: c_int = CLOEXEC | NOFOLLOW_ANY | NONBLOCK;
#[cfg(target_os = "macos")]
const DIRECTORY: c_int = 0x0010_0000;
#[cfg(target_os = "linux")]
const DIRECTORY: c_int = super::sys::linux_abi::O_DIRECTORY;
#[cfg(target_os = "macos")]
type Device = i32;
#[cfg(target_os = "linux")]
type Device = u64;

fn open_checked(parent: c_int, name: &CStr, flags: c_int) -> c_int {
    #[cfg(target_os = "macos")]
    { super::sys::openat(parent, name, flags) }
    #[cfg(target_os = "linux")]
    { super::linux_stat::openat_no_symlinks(parent, name, flags) }
}

/// Opens a path that is not relative to a descriptor the program holds.
fn open_absolute(path: &CStr, flags: c_int) -> c_int {
    #[cfg(target_os = "macos")]
    { super::sys::open(path, flags) }
    #[cfg(target_os = "linux")]
    { open_checked(-100, path, flags) }
}

/// The text before the first NUL in `bytes`. None when there is no NUL.
fn text(bytes: &[u8]) -> Option<&CStr> {
    CStr::from_bytes_until_nul(bytes).ok()
}
const EXDEV: c_int = 18;
const EINVAL: c_int = 22;

static SECRET_OBJECTS: Table<(u64, u64), 192> = Table::new((0, 0));

/// Startup supplies the secret identities before the sandbox is installed. At most
/// 192 are kept, each device with the inode in the same place.
#[cfg(any(witchy_native_aws_lc, test))]
fn witchy_io_secret_objects(devices: &[u64], inodes: &[u64]) {
    SECRET_OBJECTS.clear();
    for (&device, &inode) in devices.iter().zip(inodes).take(192) {
        SECRET_OBJECTS.push((device, inode));
    }
}

fn secret_identity(info: &Stat) -> bool {
    SECRET_OBJECTS
        .iter()
        .any(|(device, inode)| device == info.device as u64 && inode == info.inode)
}

fn protected_identity(info: &Stat) -> bool {
    secret_identity(info) || witchy_exec_program(info.device as u64, info.inode)
}

/// The caller passes a validated relative path with its NUL; the path ends at
/// the first NUL. This traversal consumes separators in that buffer.
fn witchy_io_open_data_path(root: c_int, path: &mut [u8], directory: bool) -> c_int {
    let Some(base) = stat(root) else {
        return -1;
    };
    let mut parent = root;
    let sync_existing = public_directory_output() && !directory
        && stat(super::launch_lock::descriptor()).is_some_and(|locked| {
            locked.device == base.device && locked.inode == base.inode
        });
    let Some(end) = path.iter().position(|&byte| byte == 0) else {
        super::errno::set(EINVAL);
        return -1;
    };
    // The components still to open, and the NUL that ends the last of them.
    let mut rest = &mut path[..=end];
    loop {
        let slash = rest.iter().position(|&byte| byte == b'/');
        if let Some(offset) = slash {
            rest[offset] = 0;
        }
        let flags = NO_LINK_READ
            | if slash.is_some() || directory {
                DIRECTORY
            } else {
                0
            };
        let fd = match text(rest) {
            Some(name) => open_checked(parent, name, flags),
            None => {
                super::errno::set(EINVAL);
                -1
            }
        };
        let mut error = if fd < 0 { super::errno::get() } else { 0 };
        if fd >= 0 {
            error = match stat(fd) {
                None => super::errno::get(),
                Some(info) if info.device != base.device => EXDEV,
                Some(info) if slash.is_none() && sync_existing && info.mode & 0o170000 == 0o100000 => {
                    // A replay may reference an existing file that was never synced.
                    if sync_descriptor(fd) && sync_descriptor(parent) { 0 } else { super::errno::get() }
                }
                Some(_) => 0,
            };
            if error != 0 {
                close(fd);
            }
        }
        if parent != root {
            close(parent);
        }
        if error != 0 {
            super::errno::set(error);
            return -1;
        }
        let Some(offset) = slash else { return fd };
        parent = fd;
        // The separator is before the NUL that ends `rest`, so the next
        // component and that NUL remain.
        rest = &mut core::mem::take(&mut rest)[offset + 1..];
    }
}

/// Open a validated relative path, passed with its NUL, and classify the result.
/// The path is writable because the data-only traversal consumes separators.
fn witchy_io_open_rooted(
    root: c_int,
    path: &mut [u8],
    kind: &mut u32,
    error: &mut u8,
    data_only: bool,
) -> c_int {
    let fd = if data_only {
        witchy_io_open_data_path(root, path, false)
    } else if let Some(path) = text(path) {
        open_checked(root, path, NO_LINK_READ)
    } else {
        super::errno::set(EINVAL);
        -1
    };
    if fd < 0 {
        let code = match super::errno::get() {
            2 => 1,               // ENOENT
            40 | 62 | EXDEV => 2, // ELOOP
            20 => 4,              // ENOTDIR
            _ => return -1,
        };
        *error = code;
        return -1;
    }
    if let Some(info) = stat(fd) {
        if secret_identity(&info) {
            _exit(3)
        }
        let file_kind = match info.mode & 0o170000 {
            0o100000 => 1,
            0o040000 => 2,
            _ => 0,
        };
        if file_kind == 1 && info.links != 1 {
            *error = 2;
            close(fd);
            return -1;
        }
        *kind = file_kind;
        if file_kind != 0 {
            return fd;
        }
        *error = 4;
    }
    close(fd);
    -1
}

/// Opens the directory that holds the last component of `path` and stores
/// that component in `name`, with its NUL.
fn witchy_io_open_output_parent(
    base: c_int,
    path: &CStr,
    name: &mut [u8; 256],
    data_only: bool,
) -> c_int {
    let path = path.to_bytes();
    let slash = path.iter().rposition(|&byte| byte == b'/');
    let Some(leaf) = path.get(slash.map_or(0, |offset| offset + 1)..) else {
        return -1;
    };
    if leaf.is_empty() || leaf.len() > 255 || leaf == b"." || leaf == b".." {
        return -1;
    }
    // The leaf is at most 255 bytes, so it and its NUL fit.
    name[..leaf.len()].copy_from_slice(leaf);
    name[leaf.len()] = 0;
    let Some(parent_len) = slash else {
        return super::sys::openat(base, c".", CLOEXEC | DIRECTORY);
    };
    if parent_len == 0 {
        return super::sys::open(c"/", CLOEXEC | DIRECTORY);
    }
    let mut parent = [0u8; 1024];
    if parent_len >= parent.len() {
        return -1;
    }
    let Some(prefix) = path.get(..parent_len) else {
        return -1;
    };
    for (out, &byte) in parent.iter_mut().zip(prefix) {
        *out = byte;
    }
    // The prefix is shorter than `parent`, so a NUL follows it.
    if data_only {
        witchy_io_open_data_path(base, &mut parent, true)
    } else if let Some(parent) = text(&parent) {
        open_checked(base, parent, CLOEXEC | NOFOLLOW_ANY | DIRECTORY)
    } else {
        super::errno::set(EINVAL);
        -1
    }
}

fn staged_name(text: &[u8]) -> bool {
    let Some(split) = text.iter().position(|&byte| byte == b'-') else {
        return false;
    };
    let Some((pid, rest)) = text.split_at_checked(split) else {
        return false;
    };
    let Some(serial) = rest.get(1..) else {
        return false;
    };
    [pid, serial]
        .into_iter()
        .all(|part| (1..=20).contains(&part.len()) && part.iter().all(u8::is_ascii_digit))
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// A staged name is digits, one hyphen, digits, with at most twenty on
    /// each side, for every name of up to 43 bytes.
    #[kani::proof]
    #[kani::unwind(45)]
    fn a_staged_name_is_two_numbers() {
        let bytes: [u8; 43] = kani::any();
        let length: usize = kani::any();
        kani::assume(length <= bytes.len());
        let text = &bytes[..length];
        let staged = staged_name(text);
        kani::cover!(staged && length == 41);
        if staged {
            assert!((3..=41).contains(&length));
            let Some(split) = text.iter().position(|&byte| byte == b'-') else {
                panic!("accepted without its separator");
            };
            assert!((1..=20).contains(&split) && (1..=20).contains(&(length - split - 1)));
            let at: usize = kani::any();
            kani::assume(at < length && at != split);
            assert!(text[at].is_ascii_digit());
        }
    }
}

#[repr(C)]
#[cfg(target_os = "macos")]
struct Dirent {
    inode: u64,
    seek: u64,
    record_len: u16,
    name_len: u16,
    kind: u8,
    name: [c_char; 1024],
}

#[cfg(target_os = "linux")]
use super::linux_stat::Dirent;

unsafe extern "C" {
    fn fdopendir(fd: c_int) -> *mut c_void;
    fn readdir(dir: *mut c_void) -> *const Dirent;
    fn closedir(dir: *mut c_void) -> c_int;
    fn fstatat(fd: c_int, name: *const c_char, info: *mut Stat, flags: c_int) -> c_int;
}
#[cfg(target_os = "macos")]
const AT_SYMLINK_NOFOLLOW: c_int = 0x20;
#[cfg(target_os = "linux")]
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;

/// An open directory stream. Dropping it closes it and its descriptor.
struct Entries(core::ptr::NonNull<c_void>);

/// One record of a stream. The stream cannot be read again while it is held.
struct Entry<'a> {
    name: &'a CStr,
    kind: u8,
}

impl Entries {
    /// Takes over `fd`. On failure the descriptor is still the caller's.
    fn open(fd: c_int) -> Option<Self> {
        // SAFETY: the call takes any descriptor value and gives null for one
        // it cannot read as a directory.
        let dir = unsafe { fdopendir(fd) };
        core::ptr::NonNull::new(dir).map(Self)
    }

    /// The next record. `errno` is cleared first, so after `None` it is zero
    /// at the end of the directory and the cause after a failure.
    fn next(&mut self) -> Option<Entry<'_>> {
        super::errno::set(0);
        // SAFETY: the stream is open until `self` is dropped.
        let entry = unsafe { readdir(self.0.as_ptr()) };
        if entry.is_null() {
            return None;
        }
        // SAFETY: readdir gives a live record with a NUL-terminated name. It
        // stays in place until the stream is read again or closed, and the
        // borrow of `self` prevents both. Only the fields are read, since a
        // record may be shorter than the type that describes it.
        Some(unsafe {
            Entry {
                name: CStr::from_ptr((&raw const (*entry).name).cast()),
                kind: (&raw const (*entry).kind).read(),
            }
        })
    }
}

impl Drop for Entries {
    fn drop(&mut self) {
        // SAFETY: the stream is open, and nothing uses it after this.
        unsafe { closedir(self.0.as_ptr()) };
    }
}

/// What `name` under `fd` is, without following a link, or the `errno` of the failure.
fn entry_stat(fd: c_int, name: &CStr) -> Result<Stat, c_int> {
    let mut info = MaybeUninit::<Stat>::uninit();
    // SAFETY: `name` is a C string and `info` has room for the one record the
    // call writes.
    if unsafe { fstatat(fd, name.as_ptr(), info.as_mut_ptr(), AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(super::errno::get());
    }
    // SAFETY: the call succeeded, so it filled the record.
    Ok(unsafe { info.assume_init() })
}

/// An absent state file is normal on first use. The caller holds the
/// owner-only directory lock until publication completes.
pub(super) fn owner_controlled_entry(root: c_int, name: &CStr) -> bool {
    unsafe extern "C" { safe fn getuid() -> u32; }
    let fd = open_checked(root, name, NO_LINK_READ);
    if fd < 0 {
        return super::errno::get() == 2;
    }
    let valid = stat(fd).is_some_and(|info| {
        info.uid == getuid() && u32::from(info.mode) & 0o170022 == 0o100000 && info.links == 1
    }) && super::launch_lock::without_access_acl(fd);
    close(fd);
    valid
}

/// Verify the mutable areas of a public repository while holding its root lock.
pub(super) fn check_publication_tree(root: c_int) -> bool {
    let Some(base) = stat(root) else { return false; };
    [(c"metadata", 0), (c"targets", 1)].into_iter().all(|(name, depth)| {
        let fd = open_checked(root, name, DIRECTORY | NO_LINK_READ);
        if fd < 0 {
            return super::errno::get() == 2;
        }
        check_publication_directory(fd, &base, depth)
    })
}

// Consume each directory descriptor as its listing is closed.
fn check_publication_directory(fd: c_int, base: &Stat, depth: u32) -> bool {
    let eligible = |info: &Stat| {
        info.device == base.device && info.uid == base.uid && info.mode & 0o022 == 0
    };
    if !stat(fd).is_some_and(|info| eligible(&info))
        || !super::launch_lock::without_access_acl(fd)
    {
        close(fd);
        return false;
    }
    let Some(mut listing) = Entries::open(fd) else {
        close(fd);
        return false;
    };
    loop {
        let Some(entry) = listing.next() else { return super::errno::get() == 0; };
        if matches!(entry.name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Ok(info) = entry_stat(fd, entry.name) else { return false; };
        match info.mode & 0o170000 {
            0o040000 if depth != 0 => {
                let child = open_checked(fd, entry.name, DIRECTORY | NO_LINK_READ);
                if child < 0 || !check_publication_directory(child, base, depth - 1) {
                    return false;
                }
            }
            0o100000 if eligible(&info) && info.links == 1 => {
                let child = open_checked(fd, entry.name, NO_LINK_READ);
                if child < 0 {
                    return false;
                }
                let safe = stat(child).is_some_and(|opened| eligible(&opened)
                    && opened.mode & 0o170000 == 0o100000 && opened.links == 1)
                    && super::launch_lock::without_access_acl(child);
                close(child);
                if !safe {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

// Fail closed if a moved tree contains a secret or granted executable, or if
// it cannot be scanned. This applies even to non-data-only directory grants.
fn protected_tree_mode(
    parent: c_int,
    name: &CStr,
    depth: u32,
    remaining: &mut u32,
    programs: bool,
) -> u8 {
    if SECRET_OBJECTS.is_empty() && (!programs || !witchy_exec_guarded()) {
        return 0;
    }
    if depth == 0 || *remaining == 0 {
        return 5;
    }
    *remaining -= 1;
    let info = match entry_stat(parent, name) {
        Ok(info) => info,
        Err(error) => return if error == 2 { 0 } else { 5 },
    };
    if secret_identity(&info)
        || (programs && witchy_exec_program(info.device as u64, info.inode))
    {
        return 2;
    }
    if info.mode & 0o170000 != 0o040000 {
        return 0;
    }
    let fd = open_checked(parent, name, DIRECTORY | CLOEXEC | NOFOLLOW_ANY);
    if fd < 0 {
        return 5;
    }
    if !stat(fd).is_some_and(|opened| opened.device == info.device && opened.inode == info.inode) {
        close(fd);
        return 5;
    }
    let Some(mut dir) = Entries::open(fd) else {
        close(fd);
        return 5;
    };
    let result = loop {
        let Some(entry) = dir.next() else {
            break if super::errno::get() == 0 { 0 } else { 5 };
        };
        let child = entry.name;
        if matches!(child.to_bytes(), b"." | b"..") {
            continue;
        }
        let code = protected_tree_mode(fd, child, depth - 1, remaining, programs);
        if code != 0 {
            break code;
        }
    };
    drop(dir);
    result
}

fn protected_tree(parent: c_int, name: &CStr, depth: u32, remaining: &mut u32) -> u8 {
    protected_tree_mode(parent, name, depth, remaining, true)
}

/// Record all secret source identities before confinement, then reject
/// a writable tree that contains one or cannot be completely inspected.
/// `write_dir` is null or a live C string.
pub(super) unsafe fn prepare_secret_protection(write_dir: *const c_char, write_fd: c_int) -> bool {
    #[cfg(witchy_native_aws_lc)]
    {
        let mut devices = [0u64; 192];
        let mut inodes = [0u64; 192];
        let count = super::signer_crypto::witchy_secret_identities(&mut devices, &mut inodes);
        let kept = (count as usize).min(192);
        witchy_io_secret_objects(&devices[..kept], &inodes[..kept]);
        if count != 0 && (!write_dir.is_null() || write_fd >= 0) {
            let fd = if write_fd >= 0 {
                super::sys::duplicate_close_on_exec(write_fd, 3)
            } else {
                // SAFETY: `write_dir` is not null here, so the caller vouches
                // that it is a live C string.
                let write_dir = unsafe { CStr::from_ptr(write_dir) };
                open_absolute(write_dir, DIRECTORY | CLOEXEC | NOFOLLOW_ANY)
            };
            if fd < 0 {
                return false;
            }
            let mut remaining = 65536;
            let code = protected_tree_mode(fd, c".", 64, &mut remaining, false);
            close(fd);
            return code == 0;
        }
    }
    #[cfg(not(witchy_native_aws_lc))]
    let _ = (write_dir, write_fd);
    true
}

fn sweep_staging(fd: c_int) -> bool {
    let scan = super::sys::openat(fd, c".", CLOEXEC | DIRECTORY);
    if scan < 0 {
        return false;
    }
    let Some(mut entries) = Entries::open(scan) else {
        close(scan);
        return false;
    };
    let ok = loop {
        let Some(entry) = entries.next() else {
            break super::errno::get() == 0;
        };
        let name = entry.name;
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if !staged_name(name.to_bytes()) {
            break false;
        }
        let Ok(info) = entry_stat(fd, name) else {
            break false;
        };
        if info.mode & 0o170000 != 0o100000
            || info.links != 1
            || super::sys::unlinkat(fd, name, 0) != 0
        {
            break false;
        }
    };
    drop(entries);
    ok
}

/// Open and lock the staging directory, sweeping under the exclusive lock.
pub(super) fn witchy_io_open_staging(root: c_int) -> c_int {
    unsafe extern "C" {
        safe fn geteuid() -> u32;
        safe fn flock(fd: c_int, operation: c_int) -> c_int;
    }
    const EEXIST: c_int = 17;
    const LOCK_SHARED: c_int = 1;
    const LOCK_EXCLUSIVE_NONBLOCK: c_int = 2 | 4;
    const FLAGS: c_int = DIRECTORY | CLOEXEC | NOFOLLOW_ANY;
    let name = c".witchy-staging";
    if super::sys::mkdirat(root, name, 0o700) != 0 && super::errno::get() != EEXIST {
        return -1;
    }
    let fd = open_checked(root, name, FLAGS);
    if fd < 0 {
        return -1;
    }
    let trusted = stat(root).zip(stat(fd)).is_some_and(|(base, staging)| {
        staging.device == base.device
            && staging.uid == geteuid()
            && staging.mode & 0o77 == 0
    });
    // Match the staging lock protocol used by the Wasmtime host.
    if !trusted
        || (flock(fd, LOCK_EXCLUSIVE_NONBLOCK) == 0 && !sweep_staging(fd))
        || (flock(fd, LOCK_SHARED) != 0)
    {
        close(fd);
        return -1;
    }
    fd
}

fn check_rename_tree(
    parent: c_int,
    name: &CStr,
    device: Device,
    depth: u32,
    remaining: &mut u32,
) -> u8 {
    if depth == 0 || *remaining == 0 {
        return 5;
    }
    *remaining -= 1;
    let Ok(info) = entry_stat(parent, name) else {
        return 5;
    };
    let kind = info.mode & 0o170000;
    if info.device != device || kind == 0o120000 {
        return 2;
    }
    if kind == 0o100000 {
        return 0;
    }
    if kind != 0o040000 {
        return 4;
    }
    let fd = open_checked(parent, name, DIRECTORY | CLOEXEC | NOFOLLOW_ANY);
    if fd < 0 {
        return 5;
    }
    if !stat(fd).is_some_and(|opened| opened.device == device && opened.inode == info.inode) {
        close(fd);
        return 2;
    }
    let Some(mut dir) = Entries::open(fd) else {
        close(fd);
        return 5;
    };
    let code = loop {
        let Some(entry) = dir.next() else {
            break if super::errno::get() == 0 { 0 } else { 5 };
        };
        let child = entry.name;
        if matches!(child.to_bytes(), b"." | b"..") {
            continue;
        }
        if !super::grant_path::permitted_name(child.to_bytes(), 2) {
            break 2;
        }
        let code = check_rename_tree(fd, child, device, depth - 1, remaining);
        if code != 0 {
            break code;
        }
    };
    drop(dir);
    code
}

fn regular_or_directory(info: &Stat) -> bool {
    matches!(info.mode & 0o170000, 0o100000 | 0o040000)
}

fn rename_entries(
    root: c_int,
    from: c_int,
    from_name: &CStr,
    to: c_int,
    to_name: &CStr,
    data_only: bool,
    exclusive: bool,
) -> u8 {
    const ENOENT: c_int = 2;
    const EEXIST: c_int = 17;
    let source = match entry_stat(from, from_name) {
        Ok(info) => info,
        Err(ENOENT) => return 1,
        Err(_) => return 5,
    };
    if !regular_or_directory(&source) {
        return 4;
    }
    if source.mode & 0o170000 == 0o100000 && (source.links != 1 || protected_identity(&source)) {
        return 2;
    }
    let mut guarded = 65536;
    let code = protected_tree(from, from_name, 64, &mut guarded);
    if code != 0 {
        return code;
    }
    if !exclusive {
        let code = protected_tree(to, to_name, 64, &mut guarded);
        if code != 0 {
            return code;
        }
    }
    let mut remaining = 65536;
    let device = if data_only {
        let Some(base) = stat(root) else { return 5 };
        let code = check_rename_tree(from, from_name, base.device, 64, &mut remaining);
        if code != 0 {
            return code;
        }
        Some(base.device)
    } else {
        None
    };
    match entry_stat(to, to_name) {
        Ok(_) if exclusive => return 6,
        Ok(info) => {
            if info.mode & 0o170000 == 0o100000 && (info.links != 1 || protected_identity(&info)) {
                return 2;
            }
            if let Some(device) = device {
                let code = check_rename_tree(to, to_name, device, 64, &mut remaining);
                if code != 0 {
                    return code;
                }
            } else if !regular_or_directory(&info) {
                return 5;
            }
        }
        Err(ENOENT) => {}
        Err(_) => return 5,
    }
    if exclusive {
        return if rename_with(from, from_name, to, to_name, RENAME_EXCLUSIVE) {
            0
        } else if super::errno::get() == EEXIST {
            6
        } else {
            5
        };
    }
    if super::sys::renameat(from, from_name, to, to_name) == 0 {
        0
    } else {
        5
    }
}

/// `bytes` begins with the `count` packet bytes and has one more byte after
/// them for the target path terminator.
pub(super) fn witchy_io_rename_rooted(
    root: c_int,
    bytes: &mut [u8],
    count: usize,
    data_only: u32,
    exclusive: bool,
) -> u8 {
    use super::grant_path::relative_path;
    if !(4..16384).contains(&count) {
        return 2;
    }
    let Some(bytes) = bytes.get_mut(..=count) else {
        return 2;
    };
    let source_len = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
    if source_len == 0 || source_len >= count - 2 {
        return 2;
    }
    // The source path is at 2. The target path follows it and ends at `count`.
    let target = 2 + source_len;
    if !relative_path(&bytes[target..count], data_only) {
        return 2;
    }
    let mut to_name = [0; 256];
    let mut from_name = [0; 256];
    bytes[count] = 0;
    let to = text(&bytes[target..]).map_or(-1, |path| {
        witchy_io_open_output_parent(root, path, &mut to_name, data_only != 0)
    });
    let code = if !relative_path(&bytes[2..target], data_only) {
        2
    } else if to < 0 {
        5
    } else {
        bytes[target] = 0;
        let from = text(&bytes[2..]).map_or(-1, |path| {
            witchy_io_open_output_parent(root, path, &mut from_name, data_only != 0)
        });
        if from < 0 {
            5
        } else {
            // Opening each parent stored its name with a NUL.
            let code = match (text(&from_name), text(&to_name)) {
                (Some(from_name), Some(to_name)) => {
                    rename_entries(root, from, from_name, to, to_name, data_only != 0, exclusive)
                }
                _ => 5,
            };
            close(from);
            code
        }
    };
    if to >= 0 {
        close(to);
    }
    code
}

pub(super) enum DirectoryChange {
    Make,
    RemoveFile,
    RemoveEmptyDir,
}

/// `path` begins with the `len` path bytes and has one more byte after them
/// for the terminator.
pub(super) fn witchy_io_modify_directory(
    root: c_int,
    path: &mut [u8],
    len: usize,
    data_only: u32,
    change: DirectoryChange,
    _entries: &mut u64,
) -> u8 {
    if len >= 16383 {
        return 2;
    }
    let Some(path) = path.get_mut(..=len) else {
        return 2;
    };
    if !super::grant_path::relative_path(&path[..len], data_only) {
        return 2;
    }
    let mut leaf = [0; 256];
    path[len] = 0;
    let parent = text(path).map_or(-1, |path| {
        witchy_io_open_output_parent(root, path, &mut leaf, data_only != 0)
    });
    if parent < 0 {
        return 5;
    }
    // Opening the parent stored the name with a NUL.
    let code = match text(&leaf) {
        Some(leaf) => match change {
            DirectoryChange::Make => create_directory(parent, leaf),
            DirectoryChange::RemoveFile => remove_file(parent, leaf),
            DirectoryChange::RemoveEmptyDir => remove_empty_directory(parent, leaf),
        },
        None => 5,
    };
    close(parent);
    code
}

fn create_directory(parent: c_int, leaf: &CStr) -> u8 {
    const EEXIST: c_int = 17;
    let public = public_directory_output();
    let initial_mode = if public { 0o700 } else { 0o777 };
    if super::sys::mkdirat(parent, leaf, initial_mode) == 0 {
        if !public {
            return 0;
        }
        let fd = super::sys::openat(parent, leaf, DIRECTORY | CLOEXEC | NOFOLLOW_ANY);
        if fd < 0 {
            return 5;
        }
        let ready = publish_mode(fd, 0o755) && sync_descriptor(fd);
        close(fd);
        if ready && sync_descriptor(parent) { 0 } else { 5 }
    } else if super::errno::get() == EEXIST {
        6
    } else {
        5
    }
}

fn remove_empty_directory(parent: c_int, leaf: &CStr) -> u8 {
    #[cfg(target_os = "macos")]
    const AT_REMOVEDIR: c_int = 0x80;
    #[cfg(target_os = "linux")]
    const AT_REMOVEDIR: c_int = 0x200;
    const ENOENT: c_int = 2;
    const ENOTDIR: c_int = 20;
    if super::sys::unlinkat(parent, leaf, AT_REMOVEDIR) == 0 {
        0
    } else {
        match super::errno::get() {
            ENOENT => 1,
            ENOTDIR => 4,
            _ => 5,
        }
    }
}

fn remove_file(parent: c_int, leaf: &CStr) -> u8 {
    const ENOENT: c_int = 2;
    match entry_stat(parent, leaf) {
        Ok(info) if info.mode & 0o170000 != 0o100000 => return 4,
        Ok(info) if secret_identity(&info) => return 2,
        Ok(_) => {}
        Err(ENOENT) => return 1,
        Err(_) => return 5,
    }
    if super::sys::unlinkat(parent, leaf, 0) == 0 {
        0
    } else if super::errno::get() == ENOENT {
        1
    } else {
        5
    }
}

#[cfg(test)]
#[test]
fn protected_tree_finds_secrets_inside_nested_directory() {
    let _grants = super::global::test_grants();
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let root = std::env::temp_dir().join(format!("witchy-protected-tree-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join("nested/secret"), b"key").unwrap();
    let root_name = CString::new(root.as_os_str().as_bytes()).unwrap();
    let root_fd = super::sys::open(&root_name, DIRECTORY | CLOEXEC);
    let secret_fd = super::sys::openat(root_fd, c"nested/secret", CLOEXEC);
    assert!(root_fd >= 0 && secret_fd >= 0);
    let info = stat(secret_fd).unwrap();
    let device = info.device as u64;
    let inode = info.inode;
    witchy_io_secret_objects(&[device], &[inode]);
    let mut remaining = 100;
    assert_eq!(protected_tree(root_fd, c"nested", 64, &mut remaining), 2);
    assert_eq!(
        rename_entries(root_fd, root_fd, c"nested", root_fd, c"moved", false, false),
        2
    );
    let nested_fd = super::sys::openat(root_fd, c"nested", DIRECTORY | CLOEXEC);
    assert!(nested_fd >= 0);
    assert_eq!(remove_file(nested_fd, c"secret"), 2);
    close(nested_fd);
    let mut remaining = 100;
    assert_eq!(protected_tree(root_fd, c"absent", 64, &mut remaining), 0);
    let mut remaining = 0;
    assert_eq!(protected_tree(root_fd, c"nested", 64, &mut remaining), 5);
    witchy_io_secret_objects(&[], &[]);
    close(secret_fd);
    close(root_fd);
    std::fs::remove_dir_all(root).unwrap();
}

/// Appends the staged file to the named one. `scratch` is the copy buffer.
fn append_output(parent: c_int, name: &CStr, staged: c_int, scratch: &mut [u8; 16384]) -> u8 {
    // O_WRONLY | O_APPEND | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC.
    #[cfg(target_os = "macos")]
    const APPEND_FLAGS: c_int = 0x0100_010d;
    #[cfg(target_os = "linux")]
    const APPEND_FLAGS: c_int = CLOEXEC | NOFOLLOW_ANY | NONBLOCK | 0o2001;
    let fd = open_checked(parent, name, APPEND_FLAGS);
    if fd < 0 {
        return 5;
    }
    let code = match stat(fd).zip(stat(parent)) {
        Some((target, _)) if target.mode & 0o170000 != 0o100000 => 4,
        Some((target, _)) if secret_identity(&target) => _exit(3),
        Some((target, dir))
            if target.links != 1 || target.device != dir.device || protected_identity(&target) =>
        {
            2
        }
        Some(_) => append_bytes(fd, staged, scratch),
        None => 5,
    };
    if close(fd) != 0 && code == 0 {
        5
    } else {
        code
    }
}

fn append_bytes(target: c_int, staged: c_int, scratch: &mut [u8; 16384]) -> u8 {
    unsafe extern "C" {
        safe fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
        safe fn fsync(fd: c_int) -> c_int;
    }
    const EINTR: c_int = 4;
    if lseek(staged, 0, 0) < 0 {
        return 5;
    }
    loop {
        let count = super::sys::read(staged, &mut scratch[..]);
        if count == 0 {
            return if fsync(target) == 0 { 0 } else { 5 };
        }
        if count < 0 {
            if super::errno::get() == EINTR {
                continue;
            }
            return 5;
        }
        let count = count as usize;
        let mut offset = 0;
        while offset < count {
            // A read gives no more than the buffer holds.
            let Some(rest) = scratch.get(offset..count) else {
                return 5;
            };
            let written = super::sys::write(target, rest);
            if written < 0 && super::errno::get() == EINTR {
                continue;
            }
            if written <= 0 {
                return 5;
            }
            offset += written as usize;
        }
    }
}

#[cfg(target_os = "macos")]
const RENAME_EXCLUSIVE: u32 = 4;
#[cfg(target_os = "linux")]
const RENAME_EXCLUSIVE: u32 = 1;

/// Moves `source` onto `target` as the kernel's `flags` for the call direct.
fn rename_with(from: c_int, source: &CStr, to: c_int, target: &CStr, flags: u32) -> bool {
    #[cfg(target_os = "macos")]
    { super::sys::renameatx_np(from, source, to, target, flags) == 0 }
    #[cfg(target_os = "linux")]
    { super::sys::renameat2(from, source, to, target, flags) == 0 }
}

/// Publish a staged file and consume its descriptor. `scratch` is the copy
/// buffer for an append.
fn publish(
    staging: c_int,
    temp: &CStr,
    parent: c_int,
    name: &CStr,
    fd: c_int,
    scratch: &mut [u8; 16384],
    mode: u32,
    mut ok: bool,
) -> u8 {
    const EXISTS: c_int = 17;
    const MISSING: c_int = 2;
    let rename = |flags| rename_with(staging, temp, parent, name, flags);
    let info = || entry_stat(parent, name);
    let regular = |info: &Stat| info.mode & 0o170000 == 0o100000;
    let mut append = || append_output(parent, name, fd, scratch);
    let mut code = 5;
    if ok && mode == 2 {
        if rename(RENAME_EXCLUSIVE) {
            close(fd);
            return 0;
        }
        if super::errno::get() == EXISTS {
            code = append();
        }
    }
    ok &= close(fd) == 0;
    if ok && mode == 1 {
        if rename(RENAME_EXCLUSIVE) {
            return 0;
        }
        if super::errno::get() == EXISTS {
            code = 6;
        }
    } else if ok && mode == 0 {
        let admissible = match info() {
            Ok(info) if regular(&info) && (info.links != 1 || protected_identity(&info)) => {
                code = 2;
                false
            }
            Ok(info) => regular(&info),
            Err(error) => error == MISSING,
        };
        if admissible && super::sys::renameat(staging, temp, parent, name) == 0 {
            return 0;
        }
    }
    super::sys::unlinkat(staging, temp, 0);
    code
}

fn temporary_name(separate_directory: bool) -> Option<[u8; 64]> {
    unsafe extern "C" {
        fn snprintf(out: *mut c_char, len: usize, format: *const c_char, ...) -> c_int;
        safe fn getpid() -> c_int;
        #[cfg(target_os = "macos")]
        safe fn arc4random() -> u32;
    }
    #[cfg(target_os = "macos")]
    let random = || arc4random();
    #[cfg(target_os = "linux")]
    let random = || {
        let mut value = [0u8; size_of::<u32>()];
        let count = super::sys::getrandom(&mut value, 0);
        if count != size_of::<u32>() as isize {
            return None;
        }
        Some(u32::from_ne_bytes(value))
    };
    #[cfg(target_os = "macos")]
    let random = || Some(random());
    let (a, b, c) = (random()?, random()?, random()?);
    let mut temp = [0u8; 64];
    // SAFETY: the output has room for the length passed, and each format
    // reads only the integers that follow it.
    let named = unsafe {
        if separate_directory {
            snprintf(
                temp.as_mut_ptr().cast(),
                temp.len(),
                c"%d-%u".as_ptr(),
                getpid(),
                a,
            )
        } else {
            snprintf(
                temp.as_mut_ptr().cast(),
                temp.len(),
                c".witchy-%08x%08x%08x".as_ptr(),
                a,
                b,
                c,
            )
        }
    };
    (named > 0 && (named as usize) < temp.len()).then_some(temp)
}




/// Publish one link to an existing data file within the same private directory.
/// Receive and validate the entire target before creating the staging link.
fn publish_relative_link(
    mut receive: impl FnMut(&mut [u8]) -> bool,
    parent: c_int,
    name: &CStr,
    length: usize,
    scratch: &mut [u8; 16384],
    temp: Option<&CStr>,
) -> u8 {
    const MAX_TARGET: usize = 1023;
    // Consume even an oversized target, so the stream stays in step.
    if length > MAX_TARGET {
        let mut remaining = length;
        while remaining != 0 {
            let chunk = remaining.min(scratch.len());
            if !receive(&mut scratch[..chunk]) {
                return 5;
            }
            remaining -= chunk;
        }
        return 3;
    }
    if !receive(&mut scratch[..length]) {
        return 5;
    }
    scratch[length] = 0;
    let Some(target) = text(&scratch[..=length]).filter(|target| {
        target.to_bytes().len() == length
            && target != &name
            && super::grant_path::relative_path(target.to_bytes(), 2)
    }) else {
        return 2;
    };
    let Some(temp) = temp else { return 5 };
    let mut path = [0; MAX_TARGET + 1];
    path[..=length].copy_from_slice(target.to_bytes_with_nul());
    let mut kind = 0;
    let mut failure = 5;
    let fd = witchy_io_open_rooted(parent, &mut path[..=length], &mut kind, &mut failure, true);
    if fd < 0 {
        return failure;
    }
    let admissible = kind == 1 && stat(fd).is_some_and(|info| !protected_identity(&info));
    close(fd);
    if !admissible {
        return 2;
    }
    let replace = match entry_stat(parent, name) {
        Ok(info) if info.mode & 0o170000 == 0o120000 && info.links == 1 && !protected_identity(&info) => true,
        Ok(_) => return 2,
        Err(2) => false,
        Err(_) => return 5,
    };
    if super::sys::symlinkat(target, parent, temp) != 0 {
        return 5;
    }
    let published = if replace {
        super::sys::renameat(parent, temp, parent, name) == 0
    } else {
        rename_with(parent, temp, parent, name, RENAME_EXCLUSIVE)
    };
    if !published {
        super::sys::unlinkat(parent, temp, 0);
        return 5;
    }
    0
}

/// `bytes` is null, or `length` bytes from `malloc` (one byte when `length`
/// is zero), and `cursor` is at most `length`.
#[repr(C)]
pub(super) struct Listing {
    pub(super) bytes: *mut u8,
    pub(super) length: usize,
    pub(super) cursor: usize,
}

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(address: *mut c_void);
    fn qsort(
        base: *mut c_void,
        count: usize,
        size: usize,
        compare: unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
    );
    fn strcmp(left: *const c_char, right: *const c_char) -> c_int;
}

unsafe extern "C" fn compare_names(left: *const c_void, right: *const c_void) -> c_int {
    unsafe {
        strcmp(
            left.cast::<*const c_char>().read(),
            right.cast::<*const c_char>().read(),
        )
    }
}

/// On success, `listing` is replaced, without being freed, by a malloc-owned
/// listing with cursor zero.
/// `plain` leaves out what is neither a regular file nor a directory: links, devices and
/// the rest (`Dir<Read>.list_plain`).
fn witchy_io_list_directory(base: c_int, listing: &mut Listing, mode: u32, plain: bool) -> bool {
    unsafe extern "C" {
        fn realloc(data: *mut c_void, size: usize) -> *mut c_void;
    }
    let fd = super::sys::openat(base, c".", DIRECTORY | CLOEXEC);
    if fd < 0 {
        return false;
    }
    let Some(mut dir) = Entries::open(fd) else {
        close(fd);
        return false;
    };
    let mut capacity = 256;
    let mut names = unsafe { malloc(capacity * size_of::<*mut u8>()) }.cast::<*mut u8>();
    if names.is_null() {
        drop(dir);
        return false;
    }
    let (mut count, mut length) = (0usize, 0usize);
    let ok = loop {
        let Some(entry) = dir.next() else {
            break super::errno::get() == 0;
        };
        let name = entry.name;
        let bytes = name.to_bytes();
        if matches!(bytes, b"." | b"..") {
            continue;
        }
        if (mode != 0 && !super::grant_path::permitted_name(bytes, mode))
            || bytes.iter().any(|&byte| byte == b'\n')
            || !super::launch_args::valid_utf8(bytes)
        {
            continue;
        }
        let directory = match entry.kind {
            4 => true, // DT_DIR
            8 => false, // DT_REG
            0 => {
                let Ok(info) = entry_stat(fd, name) else {
                    break false;
                };
                match info.mode & 0o170000 {
                    0o040000 => true,
                    0o100000 => false,
                    _ if plain => continue,
                    _ => false,
                }
            }
            _ if plain => continue,
            _ => false,
        };
        let line = bytes.len() + if directory { 2 } else { 1 };
        if count == capacity {
            let Some(grown) = capacity.checked_mul(2 * size_of::<*mut u8>()) else {
                break false;
            };
            // SAFETY: `names` came from malloc or realloc and holds `count`
            // pointers, which realloc keeps.
            let moved = unsafe { realloc(names.cast(), grown) }.cast::<*mut u8>();
            if moved.is_null() {
                break false;
            }
            names = moved;
            capacity *= 2;
        }
        let Some(total) = length.checked_add(line) else {
            break false;
        };
        let copy = unsafe { malloc(line) }.cast::<u8>();
        if copy.is_null() {
            break false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), copy, bytes.len());
            if directory {
                copy.add(bytes.len()).write(b'/');
            }
            copy.add(line - 1).write(0);
            names.add(count).write(copy);
        }
        count += 1;
        length = total;
    };
    drop(dir);
    let bytes = if ok {
        unsafe { malloc(length.max(1)) }.cast::<u8>()
    } else {
        core::ptr::null_mut()
    };
    if !bytes.is_null() {
        unsafe { qsort(names.cast(), count, size_of::<*mut u8>(), compare_names) };
        let mut offset = 0;
        for index in 0..count {
            let name = unsafe { CStr::from_ptr(names.add(index).read().cast()) }.to_bytes();
            unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), bytes.add(offset), name.len()) };
            offset += name.len();
            unsafe { bytes.add(offset).write(b'\n') };
            offset += 1;
        }
        *listing = Listing {
            bytes,
            length,
            cursor: 0,
        };
    }
    for index in 0..count {
        unsafe { free(names.add(index).read().cast()) };
    }
    unsafe { free(names.cast()) };
    !bytes.is_null()
}

#[repr(C)]
pub(super) struct Roots {
    pub(super) read: c_int,
    pub(super) write: c_int,
    pub(super) output: c_int,
    pub(super) staging: c_int,
    /// The root output's name, which ends at a NUL.
    pub(super) name: [u8; 256],
}

/// Called once at launch, before confinement. On failure the launch exits,
/// which closes any descriptors opened before a later check failed. A path or an
/// identity that is `None` is one the launch did not give. `write` is the
/// same directory as `read` when the two are one text at one address.
pub(super) fn open_roots(
    read: Option<&CStr>,
    write: Option<&CStr>,
    read_fd: c_int,
    write_fd: c_int,
    output: Option<&CStr>,
    output_parent: c_int,
    identity: Option<&super::file_identity::Identity>,
    data_only: bool,
) -> Option<Roots> {
    unsafe extern "C" {
        safe fn dup(fd: c_int) -> c_int;
    }
    const FLAGS: c_int = DIRECTORY | CLOEXEC | NOFOLLOW_ANY;
    #[cfg(target_os = "macos")]
    const AT_FDCWD: c_int = -2;
    #[cfg(target_os = "linux")]
    const AT_FDCWD: c_int = -100;
    let mut opened = Roots {
        read: -1,
        write: -1,
        output: -1,
        staging: -1,
        name: [0; 256],
    };
    if let Some(read) = read {
        opened.read = if read_fd >= 0 {
            read_fd
        } else {
            open_absolute(read, FLAGS)
        };
        if opened.read < 0 {
            return None;
        }
    }
    if let Some(write) = write {
        opened.write = if read.is_some_and(|read| read.as_ptr() == write.as_ptr()) {
            dup(opened.read)
        } else if write_fd >= 0 {
            write_fd
        } else {
            open_absolute(write, FLAGS)
        };
        if opened.write < 0 {
            return None;
        }
    }
    if let Some(expected) = identity {
        let selected = if opened.read >= 0 {
            opened.read
        } else {
            opened.write
        };
        if !stat(selected).is_some_and(|info| {
            info.device as u64 == expected.device && info.inode == expected.inode
        }) {
            return None;
        }
    }
    if let Some(output) = output {
        opened.output = if output_parent >= 0 {
            let name = output.to_bytes();
            if name.is_empty()
                || name.len() > 255
                || name.contains(&b'/')
                || name == b"."
                || name == b".."
            {
                return None;
            }
            for (out, byte) in opened.name.iter_mut().zip(name) {
                *out = *byte;
            }
            output_parent
        } else {
            let mut name = [0; 256];
            let fd = witchy_io_open_output_parent(AT_FDCWD, output, &mut name, false);
            opened.name = name;
            fd
        };
        if opened.output < 0 {
            return None;
        }
    }
    if data_only && opened.write >= 0 {
        opened.staging = witchy_io_open_staging(opened.write);
        if opened.staging < 0 {
            return None;
        }
    }
    Some(opened)
}

pub(super) struct Output {
    pub(super) parent: c_int,
    pub(super) mode: u32,
    pub(super) name: [u8; 256],
    pub(super) staged: Staged,
}

impl Output {
    pub(super) const EMPTY: Self = Self { parent: -1, mode: 0, name: [0; 256], staged: Staged::EMPTY };
}

/// An output being written: a file staged beside where it is published,
/// written as the program asks, or the bytes of a link target.
pub(super) struct Staged {
    fd: c_int,
    name: [u8; 64],
    failed: bool,
    link: [u8; 1024],
    length: usize,
}

impl Staged {
    pub(super) const EMPTY: Self = Self { fd: -1, name: [0; 64], failed: false, link: [0; 1024], length: 0 };

    /// Create the staged file in `directory` unless it exists.
    fn create(&mut self, directory: c_int, separate: bool, mode: u32) -> bool {
        // O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW.
        #[cfg(target_os = "macos")]
        const FLAGS: c_int = 0x0100_0b00;
        #[cfg(target_os = "linux")]
        const FLAGS: c_int = CLOEXEC | NOFOLLOW_ANY | 0o300;
        if self.fd >= 0 {
            return true;
        }
        // Append replays the staged bytes. Other writes need no read authority.
        let access = if mode == 2 { 2 } else { 1 }; // O_RDWR or O_WRONLY
        let Some(name) = temporary_name(separate) else {
            return false;
        };
        self.name = name;
        self.fd = text(&self.name).map_or(-1, |temp| super::sys::openat_mode(directory, temp, FLAGS | access, 0o600));
        self.fd >= 0
    }

    /// Whether anything is staged.
    pub(super) fn held(&self) -> bool {
        self.fd >= 0 || self.length != 0
    }

    /// Remove the staged file and forget what was written.
    fn discard(&mut self, directory: c_int) {
        if self.fd >= 0 {
            close(self.fd);
            if let Some(temp) = text(&self.name) {
                super::sys::unlinkat(directory, temp, 0);
            }
        }
        *self = Self::EMPTY;
    }
}

/// A link target longer than a link may name.
pub(super) const TOO_LARGE: c_int = -3;

/// `root_name` names the root output. A commit to it fails when there is none.
/// The transport's results: a count or code is not negative.
pub(super) const IO_ERROR: c_int = -1;
/// Directory and file slots: a program's open directories, files and listings at once, across
/// all its threads. `SLOTS` as a source names a root.
pub(super) const SLOTS: usize = 255;
pub(super) const REFUSED: c_int = -2;

/// Open the parent directory of an output at `path`, a source byte then the
/// relative path, into `slot`. Zero, or a failure code from 1 to 5.
pub(super) fn output_open(
    operation: u8,
    slot: usize,
    path: &[u8],
    scratch: &mut [u8; 16384],
    outputs: &mut [Output; 16],
    write_root: c_int,
    files: &[c_int; SLOTS],
    kinds: &[u32; SLOTS],
    data_only: u32,
) -> c_int {
    let count = path.len();
    let Some(output) = outputs.get_mut(slot) else {
        return IO_ERROR;
    };
    output.staged = Staged::EMPTY;
    if output.parent >= 0 || !(2..16384).contains(&count) {
        return IO_ERROR;
    }
    scratch[..count].copy_from_slice(path);
    let source = usize::from(scratch[0]);
    let base = if source == SLOTS {
        write_root
    } else if kinds.get(source).is_some_and(|kind| kind & 4 != 0) {
        files.get(source).copied().unwrap_or(-1)
    } else {
        -1
    };
    let mut failure = 2;
    if base >= 0 && super::grant_path::relative_path(&scratch[1..count], data_only) {
        scratch[count] = 0;
        output.parent = match text(&scratch[1..]) {
            Some(path) => witchy_io_open_output_parent(base, path, &mut output.name, data_only != 0),
            None => {
                super::errno::set(EINVAL);
                -1
            }
        };
        if output.parent < 0 {
            failure = match super::errno::get() {
                2 => 1,
                20 => 4,
                62 | EXDEV => 2,
                _ => 5,
            };
        }
    }
    output.mode = match operation {
        22 => 2,
        20 => 1,
        _ => 0,
    };
    if output.parent >= 0 { 0 } else { failure }
}

/// The root output's descriptors and the program's staged write to it.
pub(super) struct RootOutput<'a> {
    pub(super) parent: &'a mut c_int,
    pub(super) name: Option<&'a CStr>,
    pub(super) exclusive: bool,
    pub(super) staged: &'a mut Staged,
}

/// Where the output in `slot` (16 for the root output) is published, how,
/// under which name, the directory it is staged in, and what is staged.
fn output_place<'a>(
    slot: usize,
    outputs: &'a mut [Output; 16],
    root: RootOutput<'a>,
    staging: c_int,
) -> Option<(&'a mut c_int, Option<&'a CStr>, u32, c_int, &'a mut Staged)> {
    let (parent, name, mode, staged) = if slot == 16 {
        let mode = if root_output_is_link() { 3 } else { u32::from(root.exclusive) };
        (root.parent, root.name, mode, root.staged)
    } else {
        let output = outputs.get_mut(slot)?;
        // Opening the slot stored its name with a NUL.
        (&mut output.parent, text(&output.name), output.mode, &mut output.staged)
    };
    if *parent < 0 {
        return None;
    }
    let directory = if staging >= 0 && slot < 16 { staging } else { *parent };
    Some((parent, name, mode, directory, staged))
}

/// Write `bytes` to the output in `slot`: the count written, or
/// `IO_ERROR`, or `TOO_LARGE` for a link target past its limit.
pub(super) fn output_write(
    slot: usize,
    bytes: &[u8],
    outputs: &mut [Output; 16],
    root: RootOutput<'_>,
    staging: c_int,
) -> c_int {
    let Some((parent, _, mode, directory, staged)) = output_place(slot, outputs, root, staging) else {
        return IO_ERROR;
    };
    if mode == 3 {
        let Some(room) = staged.link.get_mut(staged.length..staged.length + bytes.len()) else {
            return TOO_LARGE;
        };
        room.copy_from_slice(bytes);
        staged.length += bytes.len();
        return bytes.len() as c_int;
    }
    if staged.failed || !staged.create(directory, directory != *parent, mode) {
        staged.failed = true;
        return IO_ERROR;
    }
    let mut offset = 0;
    while offset < bytes.len() {
        let count = super::sys::write(staged.fd, &bytes[offset..]);
        if count < 0 && super::errno::get() == 4 {
            continue;
        }
        if count <= 0 {
            staged.failed = true;
            return IO_ERROR;
        }
        offset += count as usize;
    }
    bytes.len() as c_int
}

/// Publish what was written to the output in `slot` (16 for the root
/// output), or drop it. A code from 0 to 6, or `IO_ERROR`.
pub(super) fn output_finish(
    slot: usize,
    commit: bool,
    scratch: &mut [u8; 16384],
    outputs: &mut [Output; 16],
    root: RootOutput<'_>,
    staging: c_int,
) -> c_int {
    let Some((parent, name, mode, directory, staged)) = output_place(slot, outputs, root, staging) else {
        return IO_ERROR;
    };
    let mut code = 0;
    if commit {
        let Some(name) = name else {
            return IO_ERROR;
        };
        code = if mode == 3 {
            let temp = temporary_name(false);
            let length = staged.length;
            let link = &staged.link;
            publish_relative_link(
                |chunk| {
                    chunk.copy_from_slice(&link[..chunk.len()]);
                    true
                },
                *parent, name, length, scratch, temp.as_ref().and_then(|temp| text(temp)),
            )
        } else if staged.failed || !staged.create(directory, directory != *parent, mode) {
            staged.discard(directory);
            5
        } else {
            let mut ok = !(slot < 16 && public_directory_output()) || publish_mode(staged.fd, 0o644);
            ok = ok && sync_descriptor(staged.fd);
            let fd = staged.fd;
            let temp = staged.name;
            *staged = Staged::EMPTY;
            match text(&temp) {
                Some(temp) => publish(directory, temp, *parent, name, fd, scratch, mode, ok),
                None => {
                    close(fd);
                    5
                }
            }
        };
        if code == 0 {
            let durable = if slot == 16 { SYNC_ROOT_OUTPUT.get() } else { public_directory_output() };
            if durable && !sync_descriptor(*parent) {
                code = 5;
            }
        }
    }
    staged.discard(directory);
    close(*parent);
    *parent = -1;
    c_int::from(code)
}

// Keep idle cursor space in zero-initialized storage, out of the launcher's
// stack and constant data. A read takes ownership before dropping the lock.
// The slot stays reserved for that stream until its file handle is closed.
static STREAMS: super::global::State<[Option<EntryStream>; SLOTS]> =
    super::global::State::new([const { None }; SLOTS]);

// One incomplete record at most. The stream owns the descriptor via Entries.
// Slot kind 8 grants neither directory access nor regular file operations.
pub(super) struct EntryStream {
    entries: Entries,
    fd: c_int,
    mode: u32,
    pending: [u8; 1026],
    start: usize,
    end: usize,
    done: u8,
}

impl EntryStream {
    pub(super) fn open(base: c_int, mode: u32) -> Result<Self, c_int> {
        if base < 0 {
            return Err(REFUSED);
        }
        super::threads::unlocked(|| {
            let fd = super::sys::openat(base, c".", DIRECTORY | CLOEXEC);
            if fd < 0 {
                return Err(IO_ERROR);
            }
            let Some(entries) = Entries::open(fd) else {
                close(fd);
                return Err(IO_ERROR);
            };
            Ok(Self { entries, fd, mode, pending: [0; 1026], start: 0, end: 0, done: 0 })
        })
    }

    // Return one complete frame in pending. NUL separates names, slash marks
    // a directory, and the otherwise impossible empty name signals an error.
    fn advance(&mut self) -> Result<bool, ()> {
        while let Some(entry) = self.entries.next() {
            let bytes = entry.name.to_bytes();
            if matches!(bytes, b"." | b"..")
                || (self.mode != 0 && !super::grant_path::permitted_name(bytes, self.mode))
            {
                continue;
            }
            let directory = match entry.kind {
                4 => true,
                8 => false,
                0 => match entry_stat(self.fd, entry.name).map_err(|_| ())?.mode & 0o170000 {
                    0o040000 => true,
                    0o100000 => false,
                    _ => continue,
                },
                _ => continue,
            };
            if bytes.is_empty() || bytes.len() > self.pending.len() - 2 || bytes.contains(&b'/') {
                return Err(());
            }
            let n = bytes.len();
            self.pending[..n].copy_from_slice(bytes);
            self.pending[n] = if directory { b'/' } else { 0 };
            self.pending[n + 1] = 0;
            self.start = 0;
            self.end = n + 1 + usize::from(directory);
            return Ok(true);
        }
        if super::errno::get() == 0 { Ok(false) } else { Err(()) }
    }

    pub(super) fn read(&mut self, out: &mut [u8]) -> c_int {
        let mut written = 0;
        let limit = out.len().min(c_int::MAX as usize);
        while written < limit {
            if self.start == self.end {
                if self.done != 0 {
                    break;
                }
                match self.advance() {
                    Ok(true) => {}
                    result => {
                        self.done = 1;
                        if result.is_err() {
                            out[written] = 0;
                            written += 1;
                        }
                        break;
                    }
                }
            }
            let n = (limit - written).min(self.end - self.start);
            out[written..written + n].copy_from_slice(&self.pending[self.start..self.start + n]);
            written += n;
            self.start += n;
        }
        written as c_int
    }
}

/// The descriptors, kinds and listings of the open file and directory slots.
/// A slot of kind 3 holds a listing as `Listing` describes, and no other copy
/// of its pointer is in use.
pub(super) struct Slots {
    pub(super) files: [c_int; SLOTS],
    pub(super) kinds: [u32; SLOTS],
    pub(super) listings: [Listing; SLOTS],
}

/// Where a path names its base: the root, or an open directory slot.
pub(super) struct Bases {
    pub(super) root: c_int,
    pub(super) write_root: c_int,
    pub(super) combined: bool,
    pub(super) mode: u32,
}

/// Open `path` (its source byte first) below `base`: (the descriptor or -1, its kind, a
/// failure code). It reads no runtime state but the launch's read aliases, so it runs without
/// the runtime lock when `base` belongs to the caller.
pub(super) fn open_from(open: Open, base: c_int, path: &[u8], mode: u32, scratch: &mut [u8; 16384]) -> Option<(c_int, u32, u8)> {
    let count = path.len();
    if count == 0 || count >= 16384 || base < 0 {
        return None;
    }
    let source = usize::from(path[0]);
    let write = matches!(open, Open::FullDir | Open::WriteDir);
    scratch[..count].copy_from_slice(path);
    let mut kind = 0;
    let mut code = 5;
    let opened = if super::grant_path::relative_path(&scratch[1..count], mode) {
        scratch[count] = 0;
        let alias = if source == SLOTS && !write {
            super::read_aliases::resolve(&scratch[1..count])
        } else {
            None
        };
        match alias {
            Some((root, skip)) if 1 + skip == count => {
                let fd = open_checked(root, c".", DIRECTORY | NO_LINK_READ);
                if fd >= 0 {
                    kind = 2;
                }
                fd
            }
            alias => {
                let (root, skip) = alias.unwrap_or((base, 0));
                witchy_io_open_rooted(root, &mut scratch[1 + skip..=count], &mut kind, &mut code, mode != 0)
            }
        }
    } else {
        code = 2;
        -1
    };
    Some((opened, kind, code))
}

/// Open the directory at `path` (its source byte first; no more: `base` itself again) below
/// `base`, without the runtime lock: (the descriptor, its slot kind), or a failure code.
pub(super) fn open_directory_at(open: Open, base: c_int, path: &[u8], mode: u32) -> Result<(c_int, u32), c_int> {
    super::threads::unlocked(|| {
        let (opened, kind, code) = if path.len() == 1 {
            if base < 0 {
                return Err(IO_ERROR);
            }
            let fd = open_checked(base, c".", DIRECTORY | NO_LINK_READ);
            (fd, if fd >= 0 { 2 } else { 0 }, 5)
        } else {
            let mut scratch = [0u8; 16384];
            open_from(open, base, path, mode, &mut scratch).ok_or(IO_ERROR)?
        };
        if opened >= 0 && kind == 2 {
            Ok((opened, match open {
                Open::FullDir => 6,
                Open::WriteDir => 4,
                _ => 2,
            }))
        } else if opened >= 0 {
            close(opened);
            Err(4)
        } else {
            Err(c_int::from(code))
        }
    })
}

/// List the directory `base`, without the runtime lock (`plain`: only files and directories).
pub(super) fn list_at(base: c_int, mode: u32, plain: bool) -> Result<Listing, c_int> {
    super::threads::unlocked(|| {
        let mut listing = Listing { bytes: core::ptr::null_mut(), length: 0, cursor: 0 };
        if base >= 0 && witchy_io_list_directory(base, &mut listing, mode, plain) {
            Ok(listing)
        } else {
            Err(REFUSED)
        }
    })
}

/// What `path` names below `base` (0 nothing, 1 a file, 2 a directory), without the lock.
pub(super) fn probe_at(base: c_int, mode: u32, path: &[u8]) -> c_int {
    super::threads::unlocked(|| {
        let mut scratch = [0u8; 16384];
        let Some((opened, kind, _)) = open_from(Open::Probe, base, path, mode, &mut scratch) else {
            return 0;
        };
        if opened >= 0 {
            close(opened);
        }
        kind as c_int
    })
}

/// `Dir<Read>.read_small`: the whole regular file at `path` (its source byte first) below
/// `base` into `buffer`: its length, or a failure code (5 when it does not fit). Every system
/// call runs without the runtime lock: `base` is a root or the caller's own directory, and
/// the descriptor opened here is closed here.
pub(super) fn read_whole(base: c_int, mode: u32, path: &[u8], buffer: &mut [u8]) -> Result<usize, c_int> {
    super::threads::unlocked(|| {
        let mut scratch = [0u8; 16384];
        let Some((fd, kind, code)) = open_from(Open::Snapshot, base, path, mode, &mut scratch) else {
            return Err(IO_ERROR);
        };
        if fd < 0 {
            return Err(c_int::from(code));
        }
        let length = if kind == 1 { super::file_grant::regular_length(fd).map_err(c_int::from) } else { Err(4) };
        let result = length.and_then(|length| {
            if length > buffer.len() as u64 {
                return Err(5);
            }
            let length = length as usize;
            let mut filled = 0;
            while filled < length {
                let got = super::sys::read(fd, &mut buffer[filled..length]);
                if got < 0 && super::errno::get() == 4 {
                    continue;
                }
                if got <= 0 {
                    return Err(5);
                }
                filled += got as usize;
            }
            Ok(filled)
        });
        if close(fd) != 0 {
            return Err(5);
        }
        result
    })
}

/// What an open asks for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Open {
    File,
    ReadDir,
    WriteDir,
    FullDir,
    Probe,
    Snapshot,
}

impl Slots {
    pub(super) const EMPTY: Self = Self {
        files: [-1; SLOTS],
        kinds: [0; SLOTS],
        listings: [const { Listing { bytes: core::ptr::null_mut(), length: 0, cursor: 0 } }; SLOTS],
    };

    /// Open `path`, a source byte then the relative path, as `open` asks.
    /// The opened descriptor, its kind (1 a file, 2 a directory) and, when
    /// none was opened, a failure code.
    fn open_path(&self, open: Open, path: &[u8], bases: &Bases, scratch: &mut [u8; 16384]) -> Option<(c_int, u32, u8)> {
        let base = self.base(open, *path.first()?, bases);
        if path.len() == 1 && matches!(open, Open::ReadDir | Open::WriteDir | Open::FullDir) {
            // No path: the directory itself again (`Dir.try_clone`), a descriptor of its own
            // with the rights `base` already allowed.
            if base < 0 {
                return None;
            }
            let fd = open_checked(base, c".", DIRECTORY | NO_LINK_READ);
            return Some((fd, if fd >= 0 { 2 } else { 0 }, 5));
        }
        open_from(open, base, path, bases.mode, scratch)
    }

    /// The descriptor an open of `open` from `source` (`SLOTS` a root, else a directory slot)
    /// starts at, or -1.
    pub(super) fn base(&self, open: Open, source: u8, bases: &Bases) -> c_int {
        let source = usize::from(source);
        let full = open == Open::FullDir;
        let write = full || open == Open::WriteDir;
        let requested = if write { 4 } else { 2 };
        if source == SLOTS {
            if full && !bases.combined {
                -1
            } else if write {
                bases.write_root
            } else {
                bases.root
            }
        } else if self
            .kinds
            .get(source)
            .is_some_and(|&k| (k == requested || k == 6) && (!full || k == 6))
        {
            self.files[source]
        } else {
            -1
        }
    }

    /// Open a file or directory into the free `slot`: zero, or a failure code.
    pub(super) fn open(&mut self, slot: usize, open: Open, path: &[u8], bases: &Bases, scratch: &mut [u8; 16384]) -> c_int {
        if self.kinds.get(slot) != Some(&0) || matches!(open, Open::Probe | Open::Snapshot) {
            return IO_ERROR;
        }
        let Some((opened, kind, code)) = self.open_path(open, path, bases, scratch) else {
            return IO_ERROR;
        };
        if opened >= 0 && kind == if open == Open::File { 1 } else { 2 } {
            self.files[slot] = opened;
            self.kinds[slot] = match open {
                Open::FullDir => 6,
                Open::WriteDir => 4,
                _ => kind,
            };
            0
        } else if opened >= 0 {
            close(opened);
            4
        } else {
            c_int::from(code)
        }
    }

    /// Put a directory opened without the lock into the free `slot`.
    pub(super) fn install(&mut self, slot: usize, fd: c_int, kind: u32) -> bool {
        if self.kinds.get(slot) != Some(&0) {
            close(fd);
            return false;
        }
        self.files[slot] = fd;
        self.kinds[slot] = kind;
        true
    }

    pub(super) fn put_stream(&mut self, slot: usize, stream: EntryStream, opening: bool) -> bool {
        let expected = if opening { 0 } else { 8 };
        if self.kinds.get(slot) != Some(&expected) {
            return false;
        }
        STREAMS.with(|streams| {
            if streams[slot].is_some() {
                return false;
            }
            streams[slot] = Some(stream);
            self.kinds[slot] = 8;
            true
        })
    }

    pub(super) fn take_stream(&self, slot: usize) -> Option<EntryStream> {
        if self.kinds.get(slot) != Some(&8) {
            return None;
        }
        STREAMS.with(|streams| streams[slot].take())
    }

    /// Put a listing made without the lock into the free `slot`.
    pub(super) fn install_listing(&mut self, slot: usize, listing: Listing) -> bool {
        if self.kinds.get(slot) != Some(&0) {
            // SAFETY: the listing is malloc-owned and nothing else refers to it.
            unsafe { free(listing.bytes.cast()) };
            return false;
        }
        self.listings[slot] = listing;
        self.kinds[slot] = 3;
        true
    }

    /// What `path` names: 0 nothing, 1 a file, 2 a directory.
    pub(super) fn probe(&self, path: &[u8], bases: &Bases, scratch: &mut [u8; 16384]) -> c_int {
        let Some((opened, kind, _)) = self.open_path(Open::Probe, path, bases, scratch) else {
            return 0;
        };
        if opened >= 0 {
            close(opened);
        }
        kind as c_int
    }

    /// Open the file at `path` into the free `slot`: its length, or a
    /// failure code. The program reads exactly that many bytes from it.
    pub(super) fn snapshot(&mut self, slot: usize, path: &[u8], bases: &Bases, scratch: &mut [u8; 16384]) -> Result<u64, c_int> {
        if self.kinds.get(slot) != Some(&0) {
            return Err(IO_ERROR);
        }
        let Some((opened, kind, code)) = self.open_path(Open::Snapshot, path, bases, scratch) else {
            return Err(IO_ERROR);
        };
        if opened < 0 {
            return Err(c_int::from(code));
        }
        if kind != 1 {
            close(opened);
            return Err(4);
        }
        match super::file_grant::regular_length(opened) {
            Ok(length) => {
                self.files[slot] = opened;
                self.kinds[slot] = 1;
                Ok(length)
            }
            Err(code) => {
                close(opened);
                Err(c_int::from(code))
            }
        }
    }

    /// The descriptor of the regular file open in `slot`, if that is what it holds.
    pub(super) fn file_descriptor(&self, slot: usize) -> Option<c_int> {
        let fd = *self.files.get(slot)?;
        (self.kinds.get(slot) == Some(&1) && fd >= 0).then_some(fd)
    }

    /// Position the regular file in `slot` at `offset`: its size, or None.
    pub(super) fn seek(&mut self, slot: usize, offset: u64) -> Option<u64> {
        unsafe extern "C" {
            safe fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
        }
        let fd = *self.files.get(slot)?;
        if self.kinds.get(slot) != Some(&1) || fd < 0 {
            return None;
        }
        let size = super::file_grant::regular_length(fd).ok()?;
        (lseek(fd, i64::try_from(offset).ok()?, 0) >= 0).then_some(size)
    }

    /// List the directory `source` (`SLOTS` the read root) into the free `slot`.
    pub(super) fn list(&mut self, slot: usize, source: usize, root: c_int, mode: u32, plain: bool) -> c_int {
        if self.kinds.get(slot) != Some(&0) {
            return IO_ERROR;
        }
        let base = if source == SLOTS {
            root
        } else if self.kinds.get(source).is_some_and(|k| matches!(k, 2 | 6)) {
            self.files[source]
        } else {
            -1
        };
        if base >= 0 && witchy_io_list_directory(base, &mut self.listings[slot], mode, plain) {
            self.kinds[slot] = 3;
            0
        } else {
            REFUSED
        }
    }

    /// Read into `out` from the file or listing in `slot`: the count, or `IO_ERROR`.
    pub(super) fn read(&mut self, slot: usize, out: &mut [u8]) -> c_int {
        match self.kinds.get(slot) {
            Some(3) => {
                let listing = &mut self.listings[slot];
                let payload = out.len().min(listing.length - listing.cursor);
                if payload != 0 {
                    // SAFETY: the slot holds a listing, readable for `length`
                    // bytes; `payload` is no more than follow the cursor.
                    unsafe {
                        core::ptr::copy_nonoverlapping(listing.bytes.add(listing.cursor), out.as_mut_ptr(), payload)
                    };
                }
                listing.cursor += payload;
                payload as c_int
            }
            Some(1) if self.files[slot] >= 0 => loop {
                let got = super::sys::read(self.files[slot], out);
                if got < 0 && super::errno::get() == 4 {
                    continue;
                }
                break if got >= 0 { got as c_int } else { IO_ERROR };
            },
            _ => IO_ERROR,
        }
    }

    /// Close what `slot` holds.
    pub(super) fn close(&mut self, slot: usize) -> c_int {
        let Some(&kind) = self.kinds.get(slot) else {
            return IO_ERROR;
        };
        if kind == 8 {
            STREAMS.with(|streams| streams[slot] = None);
            self.kinds[slot] = 0;
            return 0;
        }
        if kind == 3 {
            // SAFETY: the slot holds a listing, whose bytes came from `malloc`
            // and are forgotten below.
            unsafe { free(self.listings[slot].bytes.cast()) };
            self.listings[slot] = Listing { bytes: core::ptr::null_mut(), length: 0, cursor: 0 };
            self.kinds[slot] = 0;
            return 0;
        }
        let fd = self.files[slot];
        if fd < 0 {
            return IO_ERROR;
        }
        self.files[slot] = -1;
        self.kinds[slot] = 0;
        if close(fd) == 0 { 0 } else { REFUSED }
    }

    /// Close every slot.
    pub(super) fn close_all(&mut self) {
        for slot in 0..SLOTS {
            if self.kinds[slot] != 0 {
                self.close(slot);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn staged_publication_replaces_file_and_refuses_hard_links() {
    let _grants = super::global::test_grants();
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let root = std::env::temp_dir().join(format!("witchy-publish-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = CString::new(root.as_os_str().as_bytes()).unwrap();
    let root_fd = super::sys::open(&path, DIRECTORY | CLOEXEC);
    assert!(root_fd >= 0);
    let staging = witchy_io_open_staging(root_fd);
    assert!(staging >= 0);
    let mut scratch = [0u8; 16384];
    let mut entries = u64::MAX;
    let run = |temporary: &CStr, target: &CStr, entries: &mut u64, scratch: &mut [u8; 16384]| {
        #[cfg(target_os = "macos")]
        const NEW: c_int = 0x0100_0b02;
        #[cfg(target_os = "linux")]
        const NEW: c_int = CLOEXEC | NOFOLLOW_ANY | 0o302;
        let fd = super::sys::openat_mode(staging, temporary, NEW, 0o600);
        assert!(fd >= 0);
        assert_eq!(super::sys::write(fd, b"new"), 3);
        let _ = entries;
        publish(staging, temporary, root_fd, target, fd, scratch, 0, true)
    };
    std::fs::write(root.join("target"), b"old").unwrap();
    assert_eq!(run(c"1-1", c"target", &mut entries, &mut scratch), 0);
    assert_eq!(std::fs::read(root.join("target")).unwrap(), b"new");
    std::fs::hard_link(root.join("target"), root.join("alias")).unwrap();
    assert_eq!(run(c"1-2", c"target", &mut entries, &mut scratch), 2);
    assert_eq!(std::fs::read(root.join("alias")).unwrap(), b"new");
    close(staging);
    close(root_fd);
    std::fs::remove_dir_all(root).unwrap();
}
