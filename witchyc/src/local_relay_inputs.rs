//! Private files explicitly passed to a relay's request worker.

use std::fs::{File, OpenOptions};
use std::io;
use std::ops::RangeInclusive;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Access {
    Private,
    OwnerControlled,
    Regular,
}

pub(crate) struct Input {
    pub(crate) descriptor: RawFd,
    path: PathBuf,
    size: RangeInclusive<u64>,
    identity: Identity,
    access: Access,
}

impl Input {
    pub(crate) fn pin(
        descriptor: RawFd,
        size: RangeInclusive<u64>,
        path: PathBuf,
        access: Access,
    ) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker input path must be absolute",
            ));
        }
        let (_, identity) = checked(&path, &size, access)?;
        Ok(Self {
            descriptor,
            path,
            size,
            identity,
            access,
        })
    }

    fn for_worker(&self) -> io::Result<OwnedFd> {
        let (file, identity) = checked(&self.path, &self.size, self.access)?;
        if identity != self.identity {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "worker input changed since startup",
            ));
        }
        // SAFETY: the source is owned. Keep the copies outside the destination
        // range so binding one child descriptor cannot overwrite another source.
        let duplicate = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
        if duplicate < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fcntl returned a new descriptor owned by this process.
        Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
    }
}

fn checked(
    path: &Path,
    size: &RangeInclusive<u64>,
    access: Access,
) -> io::Result<(File, Identity)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let info = file.metadata()?;
    // SAFETY: getuid takes no arguments and does not have preconditions.
    let uid = unsafe { libc::getuid() };
    if !info.is_file() || !size.contains(&info.len()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worker input must be a bounded regular file",
        ));
    }
    let prohibited = match access {
        Access::Private => 0o077,
        Access::OwnerControlled => 0o022,
        Access::Regular => 0,
    };
    if access != Access::Regular
        && (info.nlink() != 1
            || info.uid() != uid
            || info.mode() & prohibited != 0
            || !without_access_acl(file.as_raw_fd()))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            match access {
                Access::Private => "worker input must be a private owner-only file",
                _ => "worker input must be writable only by its owner",
            },
        ));
    }
    let identity = Identity {
        device: info.dev(),
        inode: info.ino(),
        modified: (info.mtime(), info.mtime_nsec()),
        changed: (info.ctime(), info.ctime_nsec()),
    };
    Ok((file, identity))
}

#[cfg(target_os = "macos")]
fn without_access_acl(fd: RawFd) -> bool {
    unsafe extern "C" {
        fn acl_get_fd_np(fd: RawFd, kind: libc::c_int) -> *mut libc::c_void;
        fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
    }
    // SAFETY: fd belongs to the open file and the constant is ACL_TYPE_EXTENDED.
    let acl = unsafe { acl_get_fd_np(fd, 0x100) };
    if acl.is_null() {
        return io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT);
    }
    // SAFETY: acl_get_fd_np gave this process ownership of the allocation.
    unsafe { acl_free(acl) };
    false
}

#[cfg(target_os = "linux")]
fn without_access_acl(fd: RawFd) -> bool {
    let mut names = [0u8; 65_536];
    // SAFETY: names is writable for its full length and fd is open.
    let length = unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len()) };
    usize::try_from(length)
        .ok()
        .and_then(|length| names.get(..length))
        .is_some_and(|names| {
            !names
                .split(|&byte| byte == 0)
                .any(|name| matches!(name, b"system.posix_acl_access" | b"system.nfs4_acl"))
        })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn without_access_acl(_fd: RawFd) -> bool {
    false
}

pub(crate) fn bind(command: &mut Command, inputs: &[Input]) -> io::Result<()> {
    let files = inputs
        .iter()
        .map(|input| Ok((input.descriptor, input.for_worker()?)))
        .collect::<io::Result<Vec<_>>>()?;
    // SAFETY: the child calls only dup2 before exec. A dup2 destination is
    // never another source, and the source descriptors are closed at exec.
    unsafe {
        command.pre_exec(move || {
            for (destination, source) in &files {
                if libc::dup2(source.as_raw_fd(), *destination) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(())
}
