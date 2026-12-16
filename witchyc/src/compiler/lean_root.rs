//! Where the pinned Lean SDK is: `WITCHY_WASM_LEAN_ROOT`, or what the installer wrote in
//! `lean-root` beside this executable. Whoever can write there can replace the compiler.
use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::{Path, PathBuf}};

pub(crate) fn configured() -> Option<PathBuf> {
    let named = std::env::var_os("WITCHY_WASM_LEAN_ROOT").filter(|root| !root.is_empty());
    named.map(PathBuf::from).or_else(|| beside(&std::fs::canonicalize(std::env::current_exe().ok()?).ok()?))
}

/// The whole file is the path, so one that ends in a line feed stays itself.
fn beside(executable: &Path) -> Option<PathBuf> {
    let written = std::fs::read(executable.with_file_name("lean-root")).ok()?;
    (!written.is_empty()).then(|| PathBuf::from(OsString::from_vec(written)))
}

#[cfg(test)]
#[test]
fn an_installed_compiler_finds_the_sdk_its_installer_chose() {
    let directory = std::env::temp_dir().join(format!("witchy-lean-root-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let compiler = directory.join("witchyc");
    assert_eq!(beside(&compiler), None);
    std::fs::write(directory.join("lean-root"), "/sdk of lean\n").unwrap();
    assert_eq!(beside(&compiler), Some(PathBuf::from("/sdk of lean\n")));
    std::fs::write(directory.join("lean-root"), "").unwrap();
    assert_eq!(beside(&compiler), None);
    std::fs::remove_dir_all(&directory).unwrap();
}
