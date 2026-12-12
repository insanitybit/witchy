//! Fixed SQLite operations for the native Coven staging backup tool.

use crate::files::{check_files, check_parent};
#[cfg(target_os = "macos")]
use std::ffi::c_void;
use std::ffi::{CStr, CString, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, Instant};

use libsqlite3_sys as sql;
use std::ffi::c_char;
use std::ptr::NonNull;

pub(crate) struct Db(pub(crate) NonNull<sql::sqlite3>);
impl Drop for Db {
    fn drop(&mut self) { unsafe { sql::sqlite3_close(self.0.as_ptr()) }; }
}

pub(crate) struct Statement(pub(crate) NonNull<sql::sqlite3_stmt>);
impl Drop for Statement {
    fn drop(&mut self) { unsafe { sql::sqlite3_finalize(self.0.as_ptr()) }; }
}

pub(crate) fn exec(db: &Db, query: &CStr) -> Option<()> {
    (unsafe { sql::sqlite3_exec(db.0.as_ptr(), query.as_ptr(), None, null_mut(), null_mut()) } == sql::SQLITE_OK).then_some(())
}

pub(crate) fn open_connection(path: &CStr, readonly: bool) -> Option<Db> {
    let mode = if readonly { sql::SQLITE_OPEN_READONLY } else { sql::SQLITE_OPEN_READWRITE };
    let mut raw = null_mut();
    let status = unsafe { sql::sqlite3_open_v2(path.as_ptr(), &mut raw,
        mode | sql::SQLITE_OPEN_NOFOLLOW | sql::SQLITE_OPEN_PRIVATECACHE, null_mut()) };
    let db = Db(NonNull::new(raw)?);
    (status == sql::SQLITE_OK).then_some(db)
}

pub(crate) fn prepare(db: &Db, query: &str) -> Option<Statement> {
    let query = CString::new(query).ok()?;
    let mut raw = null_mut();
    let mut tail: *const c_char = std::ptr::null();
    let status = unsafe { sql::sqlite3_prepare_v2(db.0.as_ptr(), query.as_ptr(), -1, &mut raw, &mut tail) };
    let statement = Statement(NonNull::new(raw)?);
    if status != sql::SQLITE_OK || tail.is_null() || !unsafe { CStr::from_ptr(tail) }.to_bytes().iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    Some(statement)
}

mod archive;
pub use archive::{copy_database, publish_directory};

const DEADLINE: Duration = Duration::from_secs(30);
const BUSY_LIMIT: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(20);
const DATABASE_FILES: [&str; 3] = ["-journal", "-wal", "-shm"];

/// Copy the committed database, including data from its active WAL, into a
/// previously absent file in the caller's private, unpublished staging directory.
pub fn snapshot_database(source: &Path, destination: &Path) -> Result<(), &'static str> {
    let source = validate_source(source)?;
    validate_destination(destination)?;
    let opened = create_destination(destination)?;
    let result = snapshot(&source, destination, &opened);
    if result.is_err() {
        drop(opened);
        let _ = fs::remove_file(destination);
    }
    result
}

/// Check an already staged database and its references before it can be published.
pub fn verify_database(path: &Path) -> Result<(), &'static str> {
    let path = validate_source(path)?;
    let db = configured(&path, true, 5000).ok_or("cannot open the staging backup database")?;
    check_integrity(&db)
}

fn create_destination(destination: &Path) -> Result<File, &'static str> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination)
        .map_err(|_| "cannot reserve the staging backup database")
}

fn validate_source(path: &Path) -> Result<CString, &'static str> {
    let refused = "SQLite maintenance requires a private owner-controlled database";
    let parent = path.parent().ok_or(refused)?;
    check_canonical_parent(path, parent).ok_or(refused)?;
    check_files(path, &[]).ok_or(refused)?;
    if !safe_acl(parent, false) || !safe_acl(path, false) {
        return Err(refused);
    }
    for suffix in DATABASE_FILES {
        if !safe_acl(Path::new(&sidecar(path, suffix)), true) {
            return Err(refused);
        }
    }
    CString::new(path.as_os_str().as_bytes()).map_err(|_| refused)
}

fn validate_destination(path: &Path) -> Result<(), &'static str> {
    let refused = "SQLite backup requires a new file in a private owner-controlled directory";
    let parent = path.parent().ok_or(refused)?;
    check_canonical_parent(path, parent).ok_or(refused)?;
    if !safe_acl(parent, false)
        || DATABASE_FILES
            .into_iter()
            .any(|suffix| !absent(Path::new(&sidecar(path, suffix))))
    {
        return Err(refused);
    }
    Ok(())
}

fn check_canonical_parent(path: &Path, parent: &Path) -> Option<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || fs::canonicalize(parent).ok().as_deref() != Some(parent)
    {
        return None;
    }
    check_parent(path)
}

fn sidecar(path: &Path, suffix: &str) -> OsString {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name
}

fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

fn safe_acl(path: &Path, optional: bool) -> bool {
    match open_nofollow(path) {
        Ok(file) => without_access_acl(&file),
        Err(error) => optional && error.kind() == ErrorKind::NotFound,
    }
}

fn open_nofollow(path: &Path) -> std::io::Result<File> {
    // Open without following links, and never wait on a replaced FIFO.
    #[cfg(target_os = "macos")]
    const FLAGS: i32 = 0x0020_0000 | 4;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    const FLAGS: i32 = 0o100000 | 0o4000;
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    const FLAGS: i32 = 0o400000 | 0o4000;
    OpenOptions::new().read(true).custom_flags(FLAGS).open(path)
}

#[cfg(target_os = "linux")]
fn without_access_acl(file: &File) -> bool {
    unsafe extern "C" {
        fn flistxattr(fd: i32, list: *mut std::ffi::c_char, size: usize) -> isize;
    }
    let mut bytes = [0u8; 65_536];
    // SAFETY: the file owns the descriptor, and the buffer is writable.
    let listed = unsafe { flistxattr(file.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len()) };
    usize::try_from(listed)
        .ok()
        .and_then(|len| bytes.get(..len))
        .is_some_and(|names| {
            !names
                .split(|&byte| byte == 0)
                .any(|name| matches!(name, b"system.posix_acl_access" | b"system.nfs4_acl"))
        })
}

#[cfg(target_os = "macos")]
fn without_access_acl(file: &File) -> bool {
    unsafe extern "C" {
        fn acl_get_fd_np(fd: i32, kind: i32) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> i32;
    }
    // SAFETY: the file owns the descriptor. Darwin returns an owned ACL or null.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), 0x100) };
    if acl.is_null() {
        return std::io::Error::last_os_error().raw_os_error() == Some(2);
    }
    // SAFETY: this is the owned ACL returned by Darwin.
    unsafe { acl_free(acl) };
    false
}

fn configured(path: &CStr, read_only: bool, busy_timeout_ms: i32) -> Option<Db> {
    let db = open_connection(path, read_only)?;
    let raw = db.0.as_ptr();
    // SAFETY: the owned connection stays live throughout these calls.
    unsafe {
        if sql::sqlite3_db_config(
            raw,
            sql::SQLITE_DBCONFIG_DEFENSIVE,
            1_i32,
            null_mut::<i32>(),
        ) != sql::SQLITE_OK
        {
            return None;
        }
        sql::sqlite3_busy_timeout(raw, busy_timeout_ms);
        sql::sqlite3_limit(raw, sql::SQLITE_LIMIT_ATTACHED, 0);
    }
    exec(&db, c"PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY")?;
    Some(db)
}

fn snapshot(source: &CStr, destination: &Path, output: &File) -> Result<(), &'static str> {
    let deadline = Instant::now() + DEADLINE;
    let source = configured(source, true, 0).ok_or("cannot open the staging database")?;
    let destination_name =
        CString::new(destination.as_os_str().as_bytes()).map_err(|_| "invalid backup path")?;
    let destination_db =
        configured(&destination_name, false, 0).ok_or("cannot open the staging backup output")?;
    copy_online(&source, &destination_db, deadline)?;
    check_text_result(&destination_db, "PRAGMA journal_mode=DELETE", c"delete")
        .ok_or("staging backup database could not be made standalone")?;
    check_integrity(&destination_db)?;
    drop(destination_db);
    output
        .sync_all()
        .map_err(|_| "cannot sync the staging backup database")
}

fn copy_online(source: &Db, destination: &Db, deadline: Instant) -> Result<(), &'static str> {
    // SAFETY: both connections outlive the backup, which is finished exactly once.
    let backup = unsafe {
        sql::sqlite3_backup_init(
            destination.0.as_ptr(),
            c"main".as_ptr(),
            source.0.as_ptr(),
            c"main".as_ptr(),
        )
    };
    let backup =
        std::ptr::NonNull::new(backup).ok_or("cannot start the staging database backup")?;
    let copied = copy_pages(backup, deadline);
    // SAFETY: the backup still owns its handle, and both connections are open.
    let status = unsafe { sql::sqlite3_backup_finish(backup.as_ptr()) };
    copied?;
    if status != sql::SQLITE_OK {
        return Err("could not finish the staging database backup");
    }
    Ok(())
}

fn copy_pages(
    backup: std::ptr::NonNull<sql::sqlite3_backup>,
    deadline: Instant,
) -> Result<(), &'static str> {
    let mut last_progress = Instant::now();
    loop {
        // SAFETY: the backup is live throughout this loop.
        let status = unsafe { sql::sqlite3_backup_step(backup.as_ptr(), 256) };
        if Instant::now() >= deadline {
            return Err("staging database backup exceeded its time limit");
        }
        match status {
            sql::SQLITE_DONE => return Ok(()),
            sql::SQLITE_OK => last_progress = Instant::now(),
            sql::SQLITE_BUSY | sql::SQLITE_LOCKED => {
                if last_progress.elapsed() >= BUSY_LIMIT {
                    return Err("staging database was busy during backup");
                }
                thread::sleep(BUSY_RETRY);
            }
            _ => return Err("could not back up the staging database"),
        }
    }
}

fn check_integrity(db: &Db) -> Result<(), &'static str> {
    check_text_result(db, "PRAGMA integrity_check(1)", c"ok")
        .ok_or("invalid Coven staging backup database")?;
    let references =
        prepare(db, "PRAGMA foreign_key_check").ok_or("cannot check staging backup references")?;
    // SAFETY: the prepared statement remains live for this step.
    if unsafe { sql::sqlite3_step(references.0.as_ptr()) } != sql::SQLITE_DONE {
        return Err("broken references in Coven staging backup database");
    }
    Ok(())
}

fn check_text_result(db: &Db, query: &str, expected: &CStr) -> Option<()> {
    let statement = prepare(db, query)?;
    let raw = statement.0.as_ptr();
    // SAFETY: SQLite keeps column text live until the next step or finalization.
    unsafe {
        if sql::sqlite3_step(raw) != sql::SQLITE_ROW {
            return None;
        }
        let text = sql::sqlite3_column_text(raw, 0);
        if text.is_null()
            || CStr::from_ptr(text.cast()) != expected
            || sql::sqlite3_step(raw) != sql::SQLITE_DONE
        {
            return None;
        }
    }
    Some(())
}
