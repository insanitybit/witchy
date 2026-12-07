//! Filesystem operations used to prepare and publish a private recovery tree.

use super::{
    create_destination, open_nofollow, validate_destination, validate_source, without_access_acl,
};
use std::ffi::{CStr, CString, c_char};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const DATABASE: &str = "coven-staging.sqlite3";
const REFUSED_TREE: &str = "invalid private staging archive";

/// Capture the exact database bytes from the independently pinned archive
/// into a file that SQLite can validate and then modify during recovery.
pub fn copy_database(source: &Path, destination: &Path) -> Result<(), &'static str> {
    validate_source(source)?;
    validate_destination(destination)?;
    let mut input = private_file(source).ok_or(REFUSED_TREE)?;
    let mut output = create_destination(destination)?;
    let copied = std::io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
    if copied.is_err() {
        drop(output);
        let _ = fs::remove_file(destination);
        return Err("cannot copy the staging backup database");
    }
    Ok(())
}

/// Sync a completed private tree before exposing it at a new name and sync its
/// parent after publication. The rename never replaces an existing object.
pub fn publish_directory(source: &Path, destination: &Path) -> Result<(), &'static str> {
    let from = source.parent().ok_or(REFUSED_TREE)?;
    let to = destination.parent().ok_or(REFUSED_TREE)?;
    if !source.is_absolute()
        || !destination.is_absolute()
        || from.parent() != Some(to)
        || fs::canonicalize(from).ok().as_deref() != Some(from)
    {
        return Err(REFUSED_TREE);
    }
    let source_name = name(source).ok_or(REFUSED_TREE)?;
    let target_name = name(destination).ok_or(REFUSED_TREE)?;
    let from_fd = private_directory(from).ok_or(REFUSED_TREE)?;
    let to_fd = open_nofollow(to).map_err(|_| "cannot open the archive parent")?;
    if !to_fd.metadata().is_ok_and(|metadata| metadata.is_dir()) {
        return Err("cannot open the archive parent");
    }
    sync_tree(source)?;
    if exclusive_rename(&from_fd, &source_name, &to_fd, &target_name) != 0 {
        if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
            return Err("backup or recovery destination already exists");
        }
        return Err("cannot publish the staging archive");
    }
    to_fd
        .sync_all()
        .map_err(|_| "cannot sync the archive parent")
}

fn name(path: &Path) -> Option<CString> {
    CString::new(path.file_name()?.as_bytes()).ok()
}

fn sync_tree(path: &Path) -> Result<(), &'static str> {
    let root = private_directory(path).ok_or(REFUSED_TREE)?;
    let mut has_database = false;
    let mut has_manifest = false;
    let mut has_history = false;
    let mut restored = false;
    for child in fs::read_dir(path).map_err(|_| REFUSED_TREE)? {
        let child = child.map_err(|_| REFUSED_TREE)?;
        let filename = child.file_name();
        match filename.to_str() {
            Some(DATABASE) => {
                has_database = true;
                sync_file(&child.path())?;
            }
            Some("manifest.json") => {
                has_manifest = true;
                sync_file(&child.path())?;
            }
            Some("history") => {
                has_history = true;
                sync_file(&child.path())?;
            }
            Some(".review-baseline") => {
                restored = true;
                sync_history(&child.path())?;
            }
            _ => return Err(REFUSED_TREE),
        }
    }
    if !has_database || (has_manifest || has_history) && restored || has_history && !has_manifest {
        return Err(REFUSED_TREE);
    }
    root.sync_all()
        .map_err(|_| "cannot sync the private staging archive")
}

fn sync_history(path: &Path) -> Result<(), &'static str> {
    let directory = private_directory(path).ok_or(REFUSED_TREE)?;
    let mut entries = fs::read_dir(path).map_err(|_| REFUSED_TREE)?;
    let history = entries
        .next()
        .transpose()
        .map_err(|_| REFUSED_TREE)?
        .ok_or(REFUSED_TREE)?;
    if history.file_name() != "history" || entries.next().is_some() {
        return Err(REFUSED_TREE);
    }
    sync_file(&history.path())?;
    directory
        .sync_all()
        .map_err(|_| "cannot sync the review history directory")
}

fn sync_file(path: &Path) -> Result<(), &'static str> {
    private_file(path)
        .ok_or(REFUSED_TREE)?
        .sync_all()
        .map_err(|_| "cannot sync the staging archive file")
}

fn private_file(path: &Path) -> Option<File> {
    let file = open_nofollow(path).ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_file()
        && metadata.uid() == user()
        && metadata.nlink() == 1
        && metadata.mode() & 0o022 == 0
        && without_access_acl(&file))
    .then_some(file)
}

fn private_directory(path: &Path) -> Option<File> {
    let file = open_nofollow(path).ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_dir()
        && metadata.uid() == user()
        && metadata.mode() & 0o077 == 0
        && without_access_acl(&file))
    .then_some(file)
}

fn user() -> u32 {
    unsafe extern "C" {
        safe fn geteuid() -> u32;
    }
    geteuid()
}

fn exclusive_rename(from: &File, name: &CStr, to: &File, target: &CStr) -> i32 {
    type Fd = i32;
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        #[link_name = "renameatx_np"]
        fn rename(from: Fd, name: *const c_char, to: Fd, target: *const c_char, flags: u32) -> i32;
    }
    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        #[link_name = "renameat2"]
        fn rename(from: Fd, name: *const c_char, to: Fd, target: *const c_char, flags: u32) -> i32;
    }
    #[cfg(target_os = "macos")]
    const EXCLUSIVE: u32 = 4;
    #[cfg(target_os = "linux")]
    const EXCLUSIVE: u32 = 1;
    // SAFETY: both directory descriptors are owned and both names are NUL terminated.
    unsafe {
        rename(
            from.as_raw_fd(),
            name.as_ptr(),
            to.as_raw_fd(),
            target.as_ptr(),
            EXCLUSIVE,
        )
    }
}
