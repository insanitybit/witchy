use std::path::Path;

#[cfg(target_os = "linux")]
pub(super) fn confine(path: &Path) -> bool {
    use std::{fs::File, os::fd::AsRawFd};

    path.parent()
        .and_then(|directory| File::open(directory).ok())
        .is_some_and(|directory| super::linux_sandbox::confine_sqlite(directory.as_raw_fd()))
}

#[cfg(target_os = "macos")]
pub(super) fn confine(path: &Path) -> bool {
    use core::{
        ffi::{c_char, c_int},
        ptr::null,
    };
    use std::{
        ffi::{CString, OsString},
        os::unix::ffi::OsStrExt,
    };

    unsafe extern "C" {
        fn sandbox_init_with_parameters(
            profile: *const c_char,
            flags: u64,
            parameters: *const *const c_char,
            error: *mut *mut c_char,
        ) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }
    // SQLite opens its directory for syncing and reads metadata along the
    // path. Data operations are limited to the named database and sidecars.
    let profile = c"(version 1)
(deny default)
(allow file-read-metadata)
(allow file-read-data (literal (param \"directory\")))
(allow file-read-data file-write*
    (literal (param \"database\"))
    (literal (param \"journal\"))
    (literal (param \"wal\"))
    (literal (param \"shm\")))";
    let Some(parent) = path.parent() else {
        return false;
    };
    let Ok(parent) = CString::new(parent.as_os_str().as_bytes()) else {
        return false;
    };
    let mut parameters = [null(); 11];
    parameters[0] = c"directory".as_ptr();
    parameters[1] = parent.as_ptr();
    let names = [
        (c"database", ""),
        (c"journal", "-journal"),
        (c"wal", "-wal"),
        (c"shm", "-shm"),
    ];
    let paths = names.map(|(_, suffix)| {
        let mut file = OsString::from(path.as_os_str());
        file.push(suffix);
        CString::new(file.as_bytes())
    });
    for (index, ((name, _), filename)) in names.iter().zip(&paths).enumerate() {
        let Ok(filename) = filename else {
            return false;
        };
        parameters[2 + index * 2] = name.as_ptr();
        parameters[3 + index * 2] = filename.as_ptr();
    }
    let mut error = core::ptr::null_mut();
    // The names, values and profile remain live for the call. The parameter
    // list ends in null. The API owns an error string only when it returns one.
    unsafe {
        let result =
            sandbox_init_with_parameters(profile.as_ptr(), 0, parameters.as_ptr(), &mut error);
        if !error.is_null() {
            sandbox_free_error(error);
        }
        result == 0
    }
}
