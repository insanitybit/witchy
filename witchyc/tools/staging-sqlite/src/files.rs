//! Ownership and link checks on a database and its sidecar files.

#[cfg(target_os = "macos")]
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs;
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::ptr::null_mut;


pub(crate) fn check_parent(path: &Path) -> Option<()> {
    let root = path.parent()?;
    let owner = effective_user();
    let info = fs::symlink_metadata(root).ok()?;
    if !info.is_dir() || info.uid() != owner || info.mode() & 0o077 != 0 || extended_acl(root) {
        return None;
    }
    for ancestor in root.ancestors().skip(1) {
        let info = fs::symlink_metadata(ancestor).ok()?;
        if !info.is_dir() || info.uid() != 0 && info.uid() != owner
            || info.mode() & 0o022 != 0 && info.mode() & 0o1000 == 0
            || extended_acl(ancestor)
        {
            return None;
        }
    }
    Some(())
}

fn effective_user() -> u32 {
    unsafe extern "C" { safe fn geteuid() -> u32; }
    geteuid()
}

#[cfg(not(target_os = "macos"))]
fn extended_acl(_: &Path) -> bool { false }

#[cfg(target_os = "macos")]
fn extended_acl(path: &Path) -> bool {
    unsafe extern "C" {
        fn acl_get_file(path: *const c_char, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut u32) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return true };
    // In Darwin, ACL_TYPE_EXTENDED is 0x100 and a missing ACL is ENOENT.
    unsafe {
        let acl = acl_get_file(path.as_ptr(), 0x100);
        if acl.is_null() { return std::io::Error::last_os_error().raw_os_error() != Some(2); }
        let mut entry = null_mut();
        let mut index = 0; // ACL_FIRST_ENTRY, then ACL_NEXT_ENTRY.
        let unsafe_acl = loop {
            let status = acl_get_entry(acl, index, &mut entry);
            if status != 0 {
                break std::io::Error::last_os_error().raw_os_error() != Some(22); // end of entries
            }
            let mut tag = 0;
            if acl_get_tag_type(entry, &mut tag) != 0 || tag != 2 { break true; } // ACL_EXTENDED_DENY
            index = -1;
        };
        acl_free(acl);
        unsafe_acl
    }
}

pub(crate) fn check_files(path: &Path, secret_objects: &[(u64, u64)]) -> Option<()> {
    let owner = effective_user();
    let safe = |m: &fs::Metadata| m.is_file() && m.uid() == owner
        && m.nlink() == 1 && m.mode() & 0o022 == 0 && !secret_objects.contains(&(m.dev(), m.ino()));
    if !safe(&fs::symlink_metadata(path).ok()?) { return None; }
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Ok(info) if safe(&info) => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    Some(())
}
