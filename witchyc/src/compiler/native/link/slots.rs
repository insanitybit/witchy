//! Shared by build.rs and the native linker. Larger programs link normally.
//! The zero-fill reservation occupies address space only.
use std::{fs, io, path::Path};

pub const COMPACT: (usize, usize) = (8192, 2048);
pub const STANDARD: (usize, usize) = (32768, 4096);
pub const DIRECTORY: (usize, usize) = (65536, 8192);
pub const ZERO: usize = 16384;
pub fn directory(name: &str) -> bool {
    name.starts_with("_witchy_directory") || name.starts_with("_witchy_exec")
}

pub const OVERRIDES: &[&str] = &[
    "DEVELOPER_DIR",
    "MACOSX_DEPLOYMENT_TARGET",
    "CCC_OVERRIDE_OPTIONS",
    "TOOLCHAINS",
    "LD_LIBRARY_PATH",
    "RC_ARCHS",
];

// These are compatibility checks, not a source of runtime bytes. Fall back
// to the driver on a different macOS build, selected toolchain or SDK.
pub fn host(sdk: &Path) -> io::Result<Vec<u8>> {
    let mut id = fs::read("/System/Library/CoreServices/SystemVersion.plist")?;
    for path in [Path::new("/var/db/xcode_select_link"), sdk] {
        id.push(0);
        id.extend_from_slice(path.canonicalize()?.as_os_str().as_encoded_bytes());
    }
    Ok(id)
}
