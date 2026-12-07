//! Hold the existing whole-directory state lock in the launch broker.

use super::{deadline, errno, global::Global, sys};
#[cfg(target_os = "linux")]
use super::linux_stat::stat;
#[cfg(target_os = "macos")]
use super::seatbelt::stat;
use core::ffi::c_int;

unsafe extern "C" { safe fn close(fd: c_int) -> c_int; }

static LOCK: Global<c_int> = Global::new(-1);

pub(super) const MAX_WAIT_MS: u64 = 30_000;

pub(super) fn descriptor() -> c_int {
    LOCK.get()
}

pub(super) fn release_launcher_copy() {
    let fd = LOCK.get();
    if fd >= 0 {
        LOCK.set(-1);
        close(fd);
    }
}

#[cfg(target_os = "macos")]
pub(super) fn without_access_acl(fd: c_int) -> bool {
    use core::ffi::c_void;
    unsafe extern "C" {
        safe fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    let acl = acl_get_fd_np(fd, 0x100); // ACL_TYPE_EXTENDED
    if acl.is_null() {
        return errno::get() == 2; // ENOENT, no ACL
    }
    // SAFETY: this pointer was returned by acl_get_fd_np and is still owned here.
    unsafe { acl_free(acl) };
    false
}

#[cfg(target_os = "linux")]
#[inline(never)]
pub(super) fn without_access_acl(fd: c_int) -> bool {
    use core::ffi::c_char;
    unsafe extern "C" {
        fn flistxattr(fd: c_int, list: *mut c_char, size: usize) -> isize;
    }
    // Linux limits the list of extended-attribute names to 64 KiB.
    let mut list = [0u8; 65_536];
    // SAFETY: list is writable for its length and is not retained.
    let length = unsafe { flistxattr(fd, list.as_mut_ptr().cast(), list.len()) };
    usize::try_from(length).ok().and_then(|length| list.get(..length)).is_some_and(|names| {
        !names.split(|&byte| byte == 0).any(|name| {
            matches!(name, b"system.posix_acl_access" | b"system.nfs4_acl")
        })
    })
}

pub(super) fn owner_only(fd: c_int) -> bool {
    owner_controlled(fd, false)
}

fn owner_controlled(fd: c_int, public: bool) -> bool {
    unsafe extern "C" {
        safe fn getuid() -> u32;
    }
    let prohibited = if public { 0o022 } else { 0o077 };
    stat(fd).is_some_and(|info| {
        info.uid == getuid() && u32::from(info.mode) & (0o170000 | prohibited) == 0o040000
    }) && without_access_acl(fd)
}

#[cfg(witchy_native_aws_lc)]
pub(super) fn private_file(fd: c_int, sizes: core::ops::RangeInclusive<i64>) -> bool {
    unsafe extern "C" {
        safe fn getuid() -> u32;
    }
    stat(fd).is_some_and(|info| {
        info.uid == getuid() && u32::from(info.mode) & 0o170077 == 0o100000
            && info.links == 1 && sizes.contains(&info.size)
    }) && without_access_acl(fd)
}

fn acquire(fd: c_int, wait_ms: u64) -> bool {
    unsafe extern "C" {
        safe fn flock(fd: c_int, operation: c_int) -> c_int;
    }
    #[cfg(target_os = "macos")]
    const WOULD_BLOCK: c_int = 35;
    #[cfg(target_os = "linux")]
    const WOULD_BLOCK: c_int = 11;
    let Some(start) = deadline::monotonic_ms() else { return false };
    loop {
        if flock(fd, 2 | 4) == 0 { // LOCK_EX | LOCK_NB
            return true;
        }
        if !matches!(errno::get(), WOULD_BLOCK | 4) { // EINTR
            return false;
        }
        let Some(now) = deadline::monotonic_ms() else { return false };
        let left = wait_ms.saturating_sub(now.saturating_sub(start));
        if left == 0 {
            return false;
        }
        sys::nanosleep(&sys::Timespec { seconds: 0, nanos: (left.min(50) * 1_000_000) as i64 });
    }
}

/// Keep a distinct open description of the admitted directory. Closing the
/// guest's directory capability does not release this lock.
pub(super) fn bind(root: c_int, wait_ms: u64, public: bool) -> bool {
    if descriptor() >= 0 || wait_ms > MAX_WAIT_MS {
        return false;
    }
    #[cfg(target_os = "macos")]
    const FLAGS: c_int = 0x0010_0000 | 0x0100_0000;
    #[cfg(target_os = "linux")]
    const FLAGS: c_int = crate::sys::linux_abi::O_DIRECTORY | 0o2000000;
    let mut fd = sys::openat(root, c".", FLAGS);
    if (0..=2).contains(&fd) {
        let moved = sys::duplicate_close_on_exec(fd, 3);
        close(fd);
        fd = moved;
    }
    if fd < 0 {
        return false;
    }
    if !owner_controlled(fd, public) || !acquire(fd, wait_ms) || !owner_controlled(fd, public) {
        close(fd);
        return false;
    }
    LOCK.set(fd);
    true
}
