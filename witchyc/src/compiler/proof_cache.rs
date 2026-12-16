//! Proofs the selected checker has already accepted.
//!
//! An entry says: this exact Lean text (imports, prelude, statement and proof script of one
//! goal) passed the kernel and the axiom audit under this checker binding. The key is the
//! hash of all of that, so a changed statement, script, prelude, helper or SDK record is a
//! miss. A hit skips Lean for that goal. The cache directory is trusted like the compiler:
//! whoever can write it can claim a proof. It is used only when the operator names one.
//!
//! So that "whoever can write it" is the user running the compiler and nobody else, a directory
//! is used only if that user owns it, neither its group nor others can write it, and no part of
//! its path is a symbolic link; and each file read or added to in it (`accepted.v1`,
//! `refused.v1`, an earlier-layout entry, a lock) must be a regular file with the same owner and
//! modes, not a link. On macOS none of them may carry an access control list, and each directory
//! above the cache belongs to root or the user and is writable by nobody else unless sticky.
//! Anything else refuses the build (review 2026-11-21: a writable directory
//! let anyone plant an `accepted.v1` line and have a false lemma accepted). The directory is
//! opened once, one path component at a time without following links, the checks are made on
//! the open handles, and every file is opened relative to the directory's handle and checked
//! on the handle that is then read or written: nothing is checked by name and then used by name.
//!
//! A goal Lean refused, with the message it gave, is kept too (`refused.v1`), and so is what a
//! refused build's explanation found. Using one can only refuse a program, never admit one, so
//! that file is not trusted the way the accepted one is. Only a refusal Lean attributed to a
//! goal is kept: a request that failed without naming one (a crash, a time limit) is not.
//!
//! `grimoire test` has a cache of its own, named by `WITCHY_TEST_PROOF_CACHE`, so that an edit
//! does not prove the whole library again. No artifact a user keeps is built from it: the
//! launcher sets it for a test run only. It works without a ready checker too, and it is never
//! the reason a run fails: one that breaks a rule above is not used, and one that cannot be
//! written only keeps less.
//!
//! Entries are lines of one file, read once per build: opening a file per goal was 40% of a
//! cached build's time. A directory written by an earlier compiler has a file per entry
//! instead; those are still read, and each one found is copied into the one file.
use super::{proof::Goal, proof_digest as digest};
use crate::diagnostic::Diagnostic;
use std::{cell::RefCell, collections::HashMap, fs, io::{Read, Write}, path::Path};
type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: &'static str) -> Diagnostic { Diagnostic::new("W0402", 0..0, message) }
const SCHEMA: &str = "witchy.proof-cache.v1";
/// One line for each accepted goal: its key, a space, `axioms=` and the names the audit found.
const ACCEPTED: &str = "accepted.v1";
pub(super) const AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];
const REFUSED: &str = "refused.v1";
const TESTS: &str = "WITCHY_TEST_PROOF_CACHE";
/// A test run's journals start over from their later half at this size, about 80,000 goals.
const TEST_JOURNAL_LIMIT: usize = 8 * 1024 * 1024;
/// A goal's standing in the cache.
pub(super) enum Found { Refused(String), Accepted(String), Missing }
/// How a file of the cache is opened: to read it, to add whole lines to it (made if missing), or
/// as a lock (made if missing).
#[derive(Clone, Copy)]
enum Access { Read, Append, Lock }
const NOT_FOUND: &str = "WITCHY_PROOF_CACHE must name an existing absolute directory";
const LINKED: &str = "WITCHY_PROOF_CACHE is refused: part of the directory's path is a symbolic link (name the directory by its real path)";
const NOT_OWNED: &str = "WITCHY_PROOF_CACHE is refused: the directory is not owned by the user running the compiler, and whoever can write it can claim a proof";
const WRITABLE: &str = "WITCHY_PROOF_CACHE is refused: the directory is writable by its group or by others, and whoever can write it can claim a proof (`chmod go-w`)";
const FILE_LINKED: &str = "the proof cache is refused: one of its files is a symbolic link or not a regular file";
const FILE_NOT_OWNED: &str = "the proof cache is refused: one of its files is not owned by the user running the compiler";
const FILE_WRITABLE: &str = "the proof cache is refused: one of its files is writable by its group or by others (`chmod go-w`)";
const LISTED: &str = "WITCHY_PROOF_CACHE is refused: the directory carries an access control list, which can let another user write it whatever its modes say (`chmod -N`)";
const FILE_LISTED: &str = "the proof cache is refused: one of its files carries an access control list (`chmod -N`)";
const ABOVE: &str = "WITCHY_PROOF_CACHE is refused: a directory above it belongs to another user, or others can write it and it is not sticky, so the directory could be replaced";
const FILE_UNREADABLE: &str = "the proof cache is refused: one of its files cannot be opened";
/// The cache directory, open. Everything in it is reached through this handle.
struct Directory { handle: fs::File, owner: u32 }
#[cfg(all(unix, any(target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
mod handle {
    use super::*;
    use std::{ffi::{CString, c_char, c_int, c_uint}, os::unix::{ffi::OsStrExt, fs::MetadataExt, io::{AsRawFd, FromRawFd}}, path::Component};
    #[cfg(target_os = "macos")]
    mod flag { pub const WRITE: i32 = 1; pub const READ_WRITE: i32 = 2; pub const NONBLOCK: i32 = 0x4; pub const APPEND: i32 = 0x8; pub const NOFOLLOW: i32 = 0x100; pub const CREATE: i32 = 0x200; pub const DIRECTORY: i32 = 0x10_0000; pub const CLOEXEC: i32 = 0x100_0000; pub const ELOOP: i32 = 62; }
    #[cfg(target_os = "linux")]
    mod flag {
        pub const WRITE: i32 = 1; pub const READ_WRITE: i32 = 2; pub const CREATE: i32 = 0o100; pub const APPEND: i32 = 0o2000; pub const NONBLOCK: i32 = 0o4000; pub const CLOEXEC: i32 = 0o2000000; pub const ELOOP: i32 = 40;
        #[cfg(target_arch = "x86_64")] pub const DIRECTORY: i32 = 0o200000;
        #[cfg(target_arch = "x86_64")] pub const NOFOLLOW: i32 = 0o400000;
        #[cfg(target_arch = "aarch64")] pub const DIRECTORY: i32 = 0o40000;
        #[cfg(target_arch = "aarch64")] pub const NOFOLLOW: i32 = 0o100000;
    }
    #[cfg(target_os = "macos")] type Mode = u16;
    #[cfg(not(target_os = "macos"))] type Mode = u32;
    unsafe extern "C" {
        fn openat(directory: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
        fn mkdirat(directory: c_int, path: *const c_char, mode: Mode) -> c_int;
        fn geteuid() -> u32;
        fn renameat(from: c_int, old: *const c_char, to: c_int, new: *const c_char) -> c_int;
    }
    /// macOS: an extended access control list can grant another user `write`, `add_file` or
    /// `delete_child` without touching the mode bits, so a handle that carries one at all is
    /// refused, and so is one whose list cannot be read. (On Linux a POSIX ACL shows in the group
    /// bits, which hold its mask: no named entry can write when the group bits cannot.)
    #[cfg(target_os = "macos")]
    fn listed(handle: &fs::File) -> bool {
        #[link(name = "System")]
        unsafe extern "C" {
            fn acl_get_fd_np(descriptor: c_int, kind: c_int) -> *mut std::ffi::c_void;
            fn acl_free(object: *mut std::ffi::c_void) -> c_int;
        }
        const EXTENDED: c_int = 0x100; // ACL_TYPE_EXTENDED
        // An open descriptor; the result is null or a list this call owns and frees.
        let list = unsafe { acl_get_fd_np(handle.as_raw_fd(), EXTENDED) };
        if list.is_null() { return std::io::Error::last_os_error().raw_os_error() != Some(2); } // ENOENT: there is none
        unsafe { acl_free(list); }
        true
    }
    #[cfg(not(target_os = "macos"))]
    fn listed(_: &fs::File) -> bool { false }
    /// A directory passed through on the way: whoever can rename entries in it can put another
    /// directory under the next name. It must belong to root or the user, and be writable by
    /// nobody else unless it is sticky (`/private/tmp`), where only an entry's owner renames it.
    /// Its access control list is not read: macOS puts a deny-delete list on every home
    /// directory, and what is entered last is checked in full whatever stands above it.
    fn above(handle: &fs::File, owner: u32) -> std::result::Result<(), &'static str> {
        let found = handle.metadata().map_err(|_| NOT_FOUND)?;
        if (found.uid() != 0 && found.uid() != owner) || (found.mode() & 0o022 != 0 && found.mode() & 0o1000 == 0) { return Err(ABOVE); }
        Ok(())
    }
    pub(super) fn user() -> u32 {
        // Takes nothing, changes nothing, cannot fail.
        unsafe { geteuid() }
    }
    /// `name`, one path component, opened in `directory` without following a link.
    fn open(directory: &fs::File, name: &std::ffi::OsStr, flags: i32) -> std::io::Result<fs::File> {
        if name.is_empty() || name.as_bytes().contains(&b'/') { return Err(std::io::ErrorKind::InvalidInput.into()); }
        let name = CString::new(name.as_bytes())?;
        // `directory` is open and `name` is a NUL-terminated string that lives across the call;
        // the mode is read only when the flags create the file.
        let descriptor = unsafe { openat(directory.as_raw_fd(), name.as_ptr(), flags | flag::NOFOLLOW | flag::CLOEXEC, 0o600 as c_uint) };
        if descriptor < 0 { return Err(std::io::Error::last_os_error()); }
        // A descriptor just returned to this call, owned by nothing else.
        Ok(unsafe { fs::File::from_raw_fd(descriptor) })
    }
    /// What the handle is open on must be the owner's alone to write.
    fn checked(handle: &fs::File, owner: u32, directory: bool) -> std::result::Result<(), &'static str> {
        let Ok(found) = handle.metadata() else { return Err(if directory { NOT_FOUND } else { FILE_UNREADABLE }) };
        if directory != found.is_dir() || !(directory || found.is_file()) { return Err(if directory { NOT_FOUND } else { FILE_LINKED }); }
        if found.uid() != owner { return Err(if directory { NOT_OWNED } else { FILE_NOT_OWNED }); }
        if found.mode() & 0o022 != 0 { return Err(if directory { WRITABLE } else { FILE_WRITABLE }); }
        if listed(handle) { return Err(if directory { LISTED } else { FILE_LISTED }); }
        Ok(())
    }
    impl Directory {
        /// The directory an absolute path names, entered from `/` one component at a time, none
        /// of them a link and each one above it safe to pass through (`above`); `owner` must own it
        /// and be the only one who can write it.
        pub(super) fn open(path: &Path, owner: u32) -> std::result::Result<Self, &'static str> {
            if !path.is_absolute() { return Err(NOT_FOUND); }
            let mut handle = fs::File::open("/").map_err(|_| NOT_FOUND)?;
            let mut walked = std::path::PathBuf::from("/");
            for component in path.components() {
                let name = match component { Component::RootDir | Component::CurDir => continue, Component::Normal(name) => name, _ => return Err(NOT_FOUND) };
                above(&handle, owner)?;
                walked.push(name);
                handle = open(&handle, name, flag::DIRECTORY).map_err(|_| {
                    // Only to say why: the refusal is the failed open above.
                    if fs::symlink_metadata(&walked).is_ok_and(|found| found.file_type().is_symlink()) { LINKED } else { NOT_FOUND }
                })?;
            }
            checked(&handle, owner, true)?;
            Ok(Self { handle, owner })
        }
        /// A file of the directory, checked on the handle returned. A missing one is `None` when read.
        pub(super) fn file(&self, name: &str, access: Access) -> std::result::Result<Option<fs::File>, &'static str> {
            // Not blocking: opening a FIFO planted under the name must not hang the build.
            let flags = flag::NONBLOCK | match access { Access::Read => 0, Access::Append => flag::WRITE | flag::APPEND | flag::CREATE, Access::Lock => flag::READ_WRITE | flag::CREATE };
            let file = match open(&self.handle, name.as_ref(), flags) {
                Ok(file) => file,
                Err(e) if matches!(access, Access::Read) && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                // The name is a link (`O_NOFOLLOW`), or the open failed some other way.
                Err(e) => return Err(if e.raw_os_error() == Some(flag::ELOOP) { FILE_LINKED } else { FILE_UNREADABLE }),
            };
            checked(&file, self.owner, false)?;
            Ok(Some(file))
        }
        /// A file of the directory with this text in place of what it had.
        pub(super) fn replace(&self, name: &str, text: &str) -> std::io::Result<()> {
            let staged = format!("{name}.{}", std::process::id());
            let mut file = self.file(&staged, Access::Append).map_err(std::io::Error::other)?.ok_or(std::io::ErrorKind::NotFound)?;
            file.set_len(0)?;
            file.write_all(text.as_bytes())?;
            let (from, to) = (CString::new(staged)?, CString::new(name)?);
            let directory = self.handle.as_raw_fd();
            // An open directory and two NUL-terminated names in it.
            if unsafe { renameat(directory, from.as_ptr(), directory, to.as_ptr()) } != 0 { return Err(std::io::Error::last_os_error()); }
            Ok(())
        }
        /// A directory inside this one, made for the owner alone if missing, under the same rules.
        pub(super) fn inside(&self, name: &str) -> Option<Self> {
            let text = CString::new(name).ok()?;
            // An open directory and a NUL-terminated name; an existing entry is left as it is.
            unsafe { mkdirat(self.handle.as_raw_fd(), text.as_ptr(), 0o700); }
            let handle = open(&self.handle, name.as_ref(), flag::DIRECTORY).ok()?;
            checked(&handle, self.owner, true).ok()?;
            Some(Self { handle, owner: self.owner })
        }
    }
}
#[cfg(not(all(unix, any(target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))))]
mod handle {
    use super::*;
    const UNSUPPORTED: &str = "WITCHY_PROOF_CACHE is refused: this system has no way here to check who can write the directory";
    pub(super) fn user() -> u32 { 0 }
    impl Directory {
        pub(super) fn open(_: &Path, _: u32) -> std::result::Result<Self, &'static str> { Err(UNSUPPORTED) }
        pub(super) fn file(&self, _: &str, _: Access) -> std::result::Result<Option<fs::File>, &'static str> { Err(UNSUPPORTED) }
        pub(super) fn replace(&self, _: &str, _: &str) -> std::io::Result<()> { Err(std::io::ErrorKind::Unsupported.into()) }
        pub(super) fn inside(&self, _: &str) -> Option<Self> { None }
    }
}
// Pure key derivation only. Each build still opens and reads the current
// proof journals and resolves refusals before accepting any cache hit.
struct MemoizedKey {
    scripted: bool,
    memory_body: bool,
    key: String,
}

#[derive(Default)]
pub(super) struct KeyMemo {
    binding: String,
    entries: HashMap<String, HashMap<String, MemoizedKey>>,
    bytes: usize,
    count: usize,
}

thread_local! {
    static KEY_MEMO: RefCell<KeyMemo> = RefCell::new(KeyMemo::default());
}

pub(super) struct Cache {
    directory: Directory,
    binding: String,
    known: RefCell<Option<HashMap<String, String>>>,
    refused: RefCell<Option<HashMap<String, String>>>,
    local_keys: RefCell<KeyMemo>,
    /// A test run's own: no failure of it is the run's.
    tests: bool,
}
/// Generated executables need the same ownership and path checks as cached
/// proof admissions before the compiler runs anything from their directory.
pub(super) fn trusted_output_directory(path: &Path) -> bool {
    Directory::open(path, handle::user()).is_ok()
}
/// Whether every name of an `axioms=` list is in the allowlist.
fn allowlisted(axioms: &str) -> bool { axioms.split(',').filter(|name| !name.is_empty()).all(|name| AXIOMS.contains(&name)) }
/// The names of an `axioms=` list as JSON strings, or `None` if one is outside the allowlist.
fn allowed(axioms: &str) -> Option<String> {
    allowlisted(axioms).then(|| axioms.split(',').filter(|name| !name.is_empty()).map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(","))
}
/// A line of the accepted file: exactly a key, one space and an allowlisted `axioms=` list.
/// Checked without building the list, for every line of the file on each build's first lookup.
fn line(text: &str) -> Option<(&str, &str)> {
    let (key, rest) = text.split_once(' ')?;
    let axioms = rest.strip_prefix("axioms=")?;
    (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) && allowlisted(axioms)).then_some((key, axioms))
}
impl Cache {
    /// `WITCHY_PROOF_CACHE` names an existing absolute directory that only the user running the
    /// compiler can write (the module's note). Without it, or without a selected checker binding
    /// to tie entries to, every goal is checked afresh. A directory that fails the rules is an
    /// error, not a silent fresh check: the operator asked for a cache that cannot be trusted.
    pub(super) fn configured(binding: Option<&str>) -> Result<Option<Self>> {
        let Some(binding) = binding else { return Ok(None) };
        match std::env::var_os("WITCHY_PROOF_CACHE") {
            Some(directory) => Self::at(Path::new(&directory), binding, handle::user()).map(Some),
            None => Ok(Self::for_tests(binding)),
        }
    }
    /// A test run's cache when Lean is started for each request, without a ready checker. Its
    /// entries are tied to the installation as it stands on disk.
    pub(super) fn standalone() -> Option<Self> {
        std::env::var_os(TESTS).filter(|named| !named.is_empty())?;
        Self::for_tests(&installation(&crate::compiler::lean_root::configured()?)?)
    }
    fn for_tests(binding: &str) -> Option<Self> {
        let named = std::env::var_os(TESTS).filter(|named| !named.is_empty())?;
        match Self::kept_for_tests(Path::new(&named), binding) {
            Ok(cache) => Some(cache),
            Err(why) => {
                static TOLD: std::sync::Once = std::sync::Once::new();
                let why = why.strip_prefix("WITCHY_PROOF_CACHE is refused: ").unwrap_or(&why).to_owned();
                TOLD.call_once(|| eprintln!("note: proofs are checked again in each test run: {}: {why}", Path::new(&named).display()));
                None
            }
        }
    }
    fn kept_for_tests(named: &Path, binding: &str) -> std::result::Result<Self, String> {
        if !named.is_absolute() { return Err("not an absolute directory".into()); }
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // A home directory may itself be reached through a link: what it leads to is checked.
        let directory = builder.create(named).and_then(|()| named.canonicalize()).map_err(|error| error.to_string())?;
        let mut cache = Self::at(&directory, binding, handle::user()).map_err(|error| error.message.to_string())?;
        for name in [ACCEPTED, REFUSED] {
            let text = cache.text(name).map_err(|error| error.message.to_string())?;
            if text.len() > TEST_JOURNAL_LIMIT { cache.shorten(name, &text); }
        }
        cache.tests = true;
        Ok(cache)
    }
    /// Keep the later half of a journal. A line another run adds meanwhile may be lost, which
    /// costs a check. Lock files are named by their goals, so they pile up with it.
    fn shorten(&self, name: &str, text: &str) {
        let half = text.len() / 2;
        let later = text.as_bytes()[half..].iter().position(|byte| *byte == b'\n').map_or("", |at| &text[half + at + 1..]);
        let _ = self.directory.replace(name, later);
        if let Some(path) = std::env::var_os(TESTS).map(|named| Path::new(&named).join("in-flight")) {
            let hour = std::time::Duration::from_secs(3600);
            for entry in fs::read_dir(path).into_iter().flatten().flatten() {
                let old = entry.metadata().ok().filter(|data| data.is_file()).and_then(|data| data.modified().ok())
                    .and_then(|at| at.elapsed().ok()).is_some_and(|age| age > hour);
                if old && entry.file_name().to_string_lossy().starts_with("set-") { let _ = fs::remove_file(entry.path()); }
            }
        }
    }
    fn at(directory: &Path, binding: &str, owner: u32) -> Result<Self> {
        let directory = Directory::open(directory, owner).map_err(error)?;
        Ok(Self {
            directory,
            binding: binding.into(),
            known: RefCell::new(None),
            refused: RefCell::new(None),
            local_keys: RefCell::default(),
            tests: false,
        })
    }
    /// A file's text, or nothing when there is none; a file that fails the rules is an error.
    fn text(&self, name: &str) -> Result<String> {
        let mut file = match self.directory.file(name, Access::Read) {
            Ok(Some(file)) => file,
            Ok(None) => return Ok(String::new()),
            Err(_) if self.tests => return Ok(String::new()),
            Err(why) => return Err(error(why)),
        };
        let mut text = String::new();
        // Unreadable as text: no entries, as before.
        if file.read_to_string(&mut text).is_err() { text.clear(); }
        Ok(text)
    }
    /// Adds whole lines to a file in one write.
    fn add(&self, name: &str, lines: &str) -> Result<()> {
        let mut file = self.directory.file(name, Access::Append).map_err(error)?.ok_or_else(|| error("proof cache write refused"))?;
        file.write_all(lines.as_bytes()).map_err(|_| error("proof cache write refused"))
    }
    pub(super) fn binding(&self) -> &str { &self.binding }
    /// A publishing session may carry the bounded key derivation map
    /// between requests. Both journals and all trust checks remain local
    /// to this particular open of the cache.
    pub(super) fn exchange_keys(&self, keys: &mut KeyMemo) {
        std::mem::swap(keys, &mut self.local_keys.borrow_mut());
    }

    /// Multiple sites can require exactly the same standalone Lean module.
    /// Reuse the derived key, keeping each site's journal lookup, refusal,
    /// selected declaration and proof inventory entry independent.
    fn key(&self, goal: &Goal) -> Result<String> {
        if super::compiler_session::active() {
            KEY_MEMO.with_borrow_mut(|memo| self.memoized_key(goal, memo, 2 * 1024 * 1024, 2048))
        } else {
            // A one-shot compiler drops this memo with the current request.
            self.memoized_key(goal, &mut self.local_keys.borrow_mut(), 512 * 1024, 1024)
        }
    }

    fn memoized_key(&self, goal: &Goal, memo: &mut KeyMemo, bytes: usize, entries: usize) -> Result<String> {
        Self::compute_key(&self.binding, goal, memo, bytes, entries)
    }

    #[cfg(test)]
    fn derive_key(&self, goal: &Goal) -> Result<String> { Self::derive(&self.binding, goal) }

    // A worker only derives keys. The invoking CLI opens and checks the
    // current journal, and owns the proof session until publication.
    #[cfg(witchy_native_host)]
    pub(super) fn worker_key(binding: &str, goal: &Goal, memo: &mut KeyMemo) -> Result<String> {
        Self::compute_key(binding, goal, memo, 512 * 1024, 1024)
    }

    fn compute_key(
        binding: &str, goal: &Goal, memo: &mut KeyMemo, bytes: usize, entries: usize,
    ) -> Result<String> {
        if memo.binding != binding {
            *memo = KeyMemo { binding: binding.to_owned(), ..Default::default() };
        }
        let script = goal.prover.as_deref().unwrap_or("");
        let scripted = goal.prover.is_some();
        let memory_body = super::proof_module::memory_body(goal);
        if let Some(stored) = memo.entries.get(goal.statement.as_str())
            .and_then(|scripts| scripts.get(script))
            && stored.scripted == scripted && stored.memory_body == memory_body
        {
            return Ok(stored.key.clone());
        }
        let key = Self::derive(binding, goal)?;
        let cost = goal.statement.len() + script.len();
        if entries != 0 && cost <= bytes.min(128 * 1024) {
            if memo.bytes + cost > bytes || memo.count >= entries {
                memo.entries.clear();
                memo.bytes = 0;
                memo.count = 0;
            }
            memo.entries.entry(goal.statement.clone()).or_default()
                .insert(script.to_owned(), MemoizedKey { scripted, memory_body, key: key.clone() });
            memo.bytes += cost;
            memo.count += 1;
        }
        Ok(key)
    }

    fn derive(binding: &str, goal: &Goal) -> Result<String> {
        let module = super::proof_module::emit(super::proof_module::Namespace::Current, &[goal], None)?.audited("WITCHY_PROOF_CACHE_V1")?;
        let key = format!("{SCHEMA}\0{}\0{module}", binding);
        digest::bytes(key.as_bytes()).map_err(|_| error("proof cache key I/O"))
    }
    /// Coalesce builds with the same proof set, while letting partial overlaps
    /// check their distinct goals concurrently. Lock files carry no evidence.
    pub(super) fn reserve(&self, goals: &[Goal], found: &mut [Found]) -> Result<Option<fs::File>> {
        use std::{collections::BTreeSet, fs::TryLockError, time::{Duration, Instant}};
        if !found.iter().any(|status| matches!(status, Found::Missing)) {
            return Ok(None);
        }
        let Some(dir) = self.directory.inside("in-flight") else { return Ok(None) };
        // Include hits so a peer publishing entries cannot change the lock key.
        // Each sorted key has a fixed length and already binds the checker.
        let keys = goals.iter().map(|goal| self.key(goal)).collect::<Result<BTreeSet<_>>>()?;
        let digest = digest::bytes(keys.into_iter().collect::<Vec<_>>().join("").as_bytes())
            .map_err(|_| error("proof cache reservation key I/O"))?;
        let Ok(Some(file)) = dir.file(&format!("set-{digest}"), Access::Lock) else { return Ok(None); };
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(10) =>
                    std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return Ok(None),
            }
        }
        // An owner may finish between our first read and an uncontended lock.
        // Only accepted/refused journal entries can answer the second lookup.
        self.known.replace(None);
        self.refused.replace(None);
        for (goal, status) in goals.iter().zip(found.iter_mut()) {
            if matches!(status, Found::Missing) { *status = self.find(goal)?; }
        }
        Ok(Some(file))
    }
    /// The accepted file, read on first use. A line that is not exactly an entry is skipped.
    fn known(&self) -> Result<std::cell::RefMut<'_, HashMap<String, String>>> {
        let mut known = self.known.borrow_mut();
        if known.is_none() {
            let text = self.text(ACCEPTED)?;
            *known = Some(text.lines().filter_map(line).map(|(key, axioms)| (key.to_owned(), axioms.to_owned())).collect());
        }
        Ok(std::cell::RefMut::map(known, |known| known.as_mut().expect("read above")))
    }
    /// Adds whole lines in one write, so another compiler reading or appending never sees part of one.
    fn append(&self, entries: &[(String, String)]) -> Result<()> {
        let text = entries.iter().map(|(key, axioms)| format!("{key} axioms={axioms}\n")).collect::<String>();
        let added = self.add(ACCEPTED, &text);
        if !self.tests { added?; }
        self.known()?.extend(entries.iter().cloned());
        Ok(())
    }
    /// An entry in the earlier layout: a file named by the key, holding the schema, the key and the axioms.
    fn earlier(&self, key: &str) -> Result<Option<String>> {
        let text = self.text(key)?;
        let mut lines = text.lines();
        if lines.next() != Some(SCHEMA) || lines.next() != Some(key) { return Ok(None); }
        let Some(axioms) = lines.next().and_then(|line| line.strip_prefix("axioms=")) else { return Ok(None) };
        Ok((lines.next().is_none() && allowed(axioms).is_some()).then(|| axioms.to_owned()))
    }
    /// What the cache holds for a goal, from one key (a build asked for the refusal and then the
    /// acceptance, emitting and hashing each goal's Lean module twice: 2026-11-19, 11% of a
    /// warm hello-world build). A refusal is reported first, as before.
    pub(super) fn find(&self, goal: &Goal) -> Result<Found> {
        self.find_key(self.key(goal)?)
    }
    pub(super) fn find_key(&self, key: String) -> Result<Found> {
        // Earlier journals use the key itself as a relative filename.
        if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error("invalid proof key"));
        }
        if let Some(message) = self.refusals()?.get(&key).cloned() { return Ok(Found::Refused(message)); }
        Ok(match self.lookup_key(key)? { Some(axioms) => Found::Accepted(axioms), None => Found::Missing })
    }
    /// The axioms the cached proof depends on, as JSON strings, if this goal was accepted before.
    #[cfg(test)]
    pub(super) fn lookup(&self, goal: &Goal) -> Result<Option<String>> {
        let key = self.key(goal)?;
        self.lookup_key(key)
    }
    /// Export only the exact obligations of a successfully checked library
    /// root. A journal may also contain private or unrelated client goals.
    pub(super) fn export_library(&self, goals: &[Goal], records: &mut std::collections::BTreeMap<String,String>) -> Result<()> {
        let accepted = self.known()?;
        for goal in goals {
            let key = self.key(goal)?;
            if let Some(names) = accepted.get(&key) {
                records.insert(key, names.clone());
            }
        }
        Ok(())
    }
    fn lookup_key(&self, key: String) -> Result<Option<String>> {
        if let Some(axioms) = self.known()?.get(&key) { return Ok(allowed(axioms)); }
        // find_key has already checked for a refusal. Keep the existing
        // opt-in cache and checker binding requirements for the built-in set.
        if !self.tests && let Some(axioms) = super::standard::proof(&key) {
            return Ok(allowed(axioms));
        }
        let Some(axioms) = self.earlier(&key)? else { return Ok(None) };
        // Copied over so the next build finds it without opening this file. Failing to is not an error.
        let _ = self.append(&[(key, axioms.clone())]);
        Ok(allowed(&axioms))
    }
    /// The refused file, read on first use: lines of a key, one space and a one-line text.
    fn refusals(&self) -> Result<std::cell::RefMut<'_, HashMap<String, String>>> {
        let mut refused = self.refused.borrow_mut();
        if refused.is_none() {
            let text = self.text(REFUSED)?;
            *refused = Some(text.lines().filter_map(|line| line.split_once(' ')).filter(|(key, _)| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|(key, text)| (key.to_owned(), text.to_owned())).collect());
        }
        Ok(std::cell::RefMut::map(refused, |refused| refused.as_mut().expect("read above")))
    }
    /// Failing to write, or a file that fails the rules, keeps nothing: a refusal is only a saving.
    fn note(&self, key: String, text: &str) {
        let text = text.replace(['\n', '\r'], " ");
        let line = format!("{key} {text}\n");
        if self.add(REFUSED, &line).is_ok() && let Ok(mut refusals) = self.refusals() { refusals.insert(key, text); }
    }
    /// The message Lean gave when it refused this goal before, if it did.
    #[cfg(test)]
    pub(super) fn refusal(&self, goal: &Goal) -> Result<Option<String>> {
        let key = self.key(goal)?;
        Ok(self.refusals()?.get(&key).cloned())
    }
    /// Records a goal Lean refused, with its message. Failing to write is not an error.
    pub(super) fn store_refusal(&self, goal: &Goal, message: &str) -> Result<()> {
        let key = self.key(goal)?;
        self.note(key, message);
        Ok(())
    }
    fn explanation_key(&self, module: &str) -> Option<String> {
        // Version 2 records results from the binding used to select this key.
        digest::bytes(format!("witchy.proof-explanation.v2\0{}\0{module}", self.binding).as_bytes()).ok()
    }
    /// What an explanation's request found before: the goals in it that failed.
    pub(super) fn explained(&self, module: &str, goal_count: usize) -> Option<Vec<usize>> {
        let key = self.explanation_key(module)?;
        let text = self.refusals().ok()?.get(&key).cloned()?;
        if text == "-" { return Some(Vec::new()); }
        text.split(',').map(|n| n.parse().ok().filter(|&index| index < goal_count)).collect()
    }
    pub(super) fn store_explained(&self, module: &str, failed: &[usize]) {
        let Some(key) = self.explanation_key(module) else { return };
        let text = if failed.is_empty() { "-".to_owned() } else { failed.iter().map(usize::to_string).collect::<Vec<_>>().join(",") };
        self.note(key, &text);
    }
    /// Records goals a request just passed. `dependencies` is the audit of that request, in goal order.
    pub(super) fn store(&self, goals: &[Goal], dependencies: &str) -> Result<()> {
        let audits = dependencies.split("\"axioms\":[").skip(1).map(|rest| rest.split(']').next().unwrap_or("")).collect::<Vec<_>>();
        if audits.len() != goals.len() { return Err(error("proof cache: audit does not cover every goal")); }
        let mut entries = Vec::new();
        for (goal, axioms) in goals.iter().zip(audits) {
            let names = axioms.split(',').map(|name| name.trim_matches('"')).filter(|name| !name.is_empty()).collect::<Vec<_>>();
            if names.iter().any(|name| !AXIOMS.contains(name)) { return Err(error("proof cache: audit names an axiom outside the allowlist")); }
            entries.push((self.key(goal)?, names.join(",")));
        }
        self.append(&entries)
    }
}
/// Which Lean installation this is: where it is, and the file identity, size and times of the
/// directories and the executable that replacing it would change. As with a ready checker, the
/// operator promises that it stays as installed otherwise.
fn installation(root: &Path) -> Option<String> {
    use super::observed::Question;
    let root = root.canonicalize().ok()?;
    let parts = ["", "bin/lean", "lib", "lib/lean"].map(|name| Question::Identity.ask(&root.join(name)));
    if parts.iter().any(|part| part.as_deref().is_none_or(|part| part == "absent")) { return None; }
    digest::bytes(format!("witchy.standalone-lean.v1 {root:?} {parts:?}").as_bytes()).ok()
}
#[cfg(test)]
mod tests;
