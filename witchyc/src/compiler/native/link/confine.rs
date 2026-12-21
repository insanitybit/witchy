//! Run the C compiler on a package's code without the rest of the machine
//! (docs/c-bindings.md). `#include`, `#embed` and `.incbin` read any path they are given, and
//! a flaw in the compiler could do more. The process reads the system toolchain and the staged
//! source, writes one directory, and has no network. With no way to confine it, it does not run.
use std::{io, path::Path, process::Command};

/// A C compiler that reads `source` and writes in `output`. Name both with these same absolute
/// paths, free of symbolic links: the process may not look up its working directory.
pub(super) fn compiler(source: &Path, output: &Path) -> io::Result<Command> {
    let mut command = confined(source, output)?;
    // Only the variables it needs: CPATH and its like would name other inputs.
    command.env_clear().env("PATH", "/usr/bin:/bin").env("TMPDIR", output).env("LC_ALL", "C");
    Ok(command)
}

#[cfg(target_os = "macos")]
fn confined(source: &Path, output: &Path) -> io::Result<Command> {
    use std::ffi::OsString;
    // `/usr/bin/clang` starts the one in the selected developer directory.
    const PROFILE: &str = r#"(version 1)
(deny default)
(allow process-fork)
(allow sysctl-read)
(allow process-exec* file-read*
    (subpath "/usr/bin") (subpath "/usr/lib") (subpath "/usr/libexec") (subpath "/usr/share")
    (subpath (param "TOOLS")))
(allow file-read*
    (literal "/") (subpath "/System") (subpath "/private/var/db/dyld")
    (literal "/private/var/db/xcode_select_link") (literal "/dev/null") (literal "/dev/urandom")
    (subpath (param "SOURCE")) (subpath (param "OUTPUT")))
(allow file-read-metadata
    (literal "/var") (literal "/private/var/select/developer_dir")
    (path-ancestors (param "TOOLS")) (path-ancestors (param "SOURCE")) (path-ancestors (param "OUTPUT")))
(allow file-write* (literal "/dev/null") (subpath (param "OUTPUT")))
"#;
    let tools = std::fs::read_link("/var/db/xcode_select_link")
        .unwrap_or_else(|_| "/Library/Developer/CommandLineTools".into());
    // Xcode keeps toolchain libraries beside its developer directory.
    let tools = if tools.ends_with("Contents/Developer") { tools.parent().unwrap() } else { &tools };
    let mut command = Command::new("/usr/bin/sandbox-exec");
    for (name, path) in [("TOOLS", tools), ("SOURCE", source), ("OUTPUT", output)] {
        let mut value = OsString::from(format!("{name}="));
        value.push(path);
        command.arg("-D").arg(value);
    }
    command.args(["-p", PROFILE, "/usr/bin/clang"]);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn confined(source: &Path, output: &Path) -> io::Result<Command> {
    use std::os::unix::process::CommandExt;
    let rules = landlock::Rules::new(source, output)?;
    let mut command = Command::new("/usr/bin/cc");
    // SAFETY: between fork and exec it makes system calls on memory made before the fork.
    unsafe { command.pre_exec(move || rules.apply()) };
    Ok(command)
}

#[cfg(target_os = "linux")]
mod landlock {
    use std::{fs::{File, OpenOptions}, io, os::{fd::{AsRawFd, FromRawFd, OwnedFd}, unix::fs::OpenOptionsExt}, path::Path};

    const EXECUTE: u64 = 1;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    /// Every right of ABI 3 (Linux 6.2), the first that also controls truncation.
    const EVERY: u64 = (1 << 15) - 1;
    const TRUNCATE: u64 = 1 << 14;
    const OF_FILES: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE;

    #[repr(C)]
    struct Ruleset { files: u64 }
    #[repr(C, packed)]
    struct PathRule { allowed: u64, parent: i32 }

    pub(super) struct Rules { ruleset: OwnedFd, filter: [libc::sock_filter; 8] }

    impl Rules {
        pub(super) fn new(source: &Path, output: &Path) -> io::Result<Self> {
            let none = std::ptr::null::<Ruleset>();
            // SAFETY: a version query reads no memory.
            let version = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, none, 0usize, 1u32) };
            if version < 3 {
                return Err(io::Error::other("package C code needs Landlock from Linux 6.2 or later to be compiled"));
            }
            let every = Ruleset { files: EVERY };
            // SAFETY: the attribute is live and its size is given.
            let made = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &every, size_of::<Ruleset>(), 0u32) };
            if made < 0 { return Err(io::Error::last_os_error()); }
            // SAFETY: a new descriptor this value owns.
            let ruleset = unsafe { OwnedFd::from_raw_fd(made as i32) };
            let rules = Self { ruleset, filter: no_sockets() };
            let read = EXECUTE | READ_FILE | READ_DIR;
            for path in ["/usr/bin", "/usr/sbin", "/usr/include", "/usr/lib", "/usr/lib32", "/usr/lib64", "/usr/libexec", "/usr/share",
                "/bin", "/lib", "/lib64", "/etc/alternatives", "/etc/ld.so.cache"] {
                match rules.allow(Path::new(path), read) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    result => result?,
                }
            }
            for path in ["/dev/null", "/dev/urandom"] { rules.allow(Path::new(path), READ_FILE | WRITE_FILE)?; }
            rules.allow(source, READ_FILE | READ_DIR)?;
            rules.allow(output, EVERY & !EXECUTE)?;
            Ok(rules)
        }

        fn allow(&self, path: &Path, rights: u64) -> io::Result<()> {
            let place: File = OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(path)?;
            let allowed = if place.metadata()?.is_dir() { rights } else { rights & OF_FILES };
            let rule = PathRule { allowed, parent: place.as_raw_fd() };
            // SAFETY: both descriptors and the rule are live. 1 is a path rule.
            let added = unsafe { libc::syscall(libc::SYS_landlock_add_rule, self.ruleset.as_raw_fd(), 1u32, &rule, 0u32) };
            if added != 0 { return Err(io::Error::last_os_error()); }
            Ok(())
        }

        pub(super) fn apply(&self) -> io::Result<()> {
            let program = libc::sock_fprog { len: self.filter.len() as u16, filter: self.filter.as_ptr().cast_mut() };
            // SAFETY: the filter and ruleset outlive the calls, which allocate nothing.
            let applied = unsafe {
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
                    && libc::syscall(libc::SYS_landlock_restrict_self, self.ruleset.as_raw_fd(), 0u32) == 0
                    && libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) == 0
            };
            if applied { Ok(()) } else { Err(io::Error::last_os_error()) }
        }
    }

    /// Landlock before ABI 4 has no network rules, and none has rules for every kind of socket.
    fn no_sockets() -> [libc::sock_filter; 8] {
        #[cfg(target_arch = "aarch64")]
        const ARCH: u32 = 0xc000_00b7;
        #[cfg(target_arch = "x86_64")]
        const ARCH: u32 = 0xc000_003e;
        const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
        const EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
        const AT_LEAST: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
        const RETURN: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
        let step = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
        [
            step(LOAD, 0, 0, 4), // the architecture
            step(EQUAL, 0, 5, ARCH),
            step(LOAD, 0, 0, 0), // the call
            step(EQUAL, 3, 0, libc::SYS_socket as u32),
            step(EQUAL, 2, 0, libc::SYS_io_uring_setup as u32),
            // x86-64 numbers its x32 calls from here.
            step(AT_LEAST, 1, 0, 0x4000_0000),
            step(RETURN, 0, 0, libc::SECCOMP_RET_ALLOW),
            step(RETURN, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32),
        ]
    }
}
