//! Unix IPC setup at the CLI boundary. A user has two fixed slots,
//! independent of the number of projects, inputs or compiler revisions.
//! The worker inherits only a private connection and null output streams.
use super::{State, proof_cache};
use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder, DirBuilderExt, FileTypeExt, MetadataExt, OpenOptions, OpenOptionsExt},
};
use std::{
    env,
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
const TEMP: &str = "/private/tmp";
#[cfg(target_os = "linux")]
const TEMP: &str = "/tmp";
const SLOTS: usize = 2;
const IDLE: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Auto,
    On,
}

thread_local! {
    static MODE: std::cell::Cell<Mode> = const { std::cell::Cell::new(Mode::Off) };
}

/// Called only by the CLI, never by an embedding application.
pub fn enable() {
    if crate::parser::debug_build()
        || env::var_os("WITCHY_STDLIB").is_some_and(|v| v == "off")
        || env::var_os("WITCHY_STDLIB_REPORT").is_some()
        || env::vars_os().any(|(key, _)| {
            let key = key.as_encoded_bytes();
            key.starts_with(b"WITCHY_NATIVE_")
                || key.starts_with(b"WITCHY_DEBUG_")
                || key == b"WITCHY_LOAN_TIMES"
        })
    {
        return;
    }
    MODE.set(match env::var_os("WITCHY_COMPILER_WORKER").as_deref() {
        None => Mode::Auto,
        Some(value) if value == "auto" => Mode::Auto,
        Some(value) if value == "on" => Mode::On,
        _ => Mode::Off,
    });
}

fn uid() -> u32 {
    // SAFETY: no pointer arguments.
    unsafe { libc::geteuid() }
}

fn permission(allowed: bool) -> io::Result<()> {
    if allowed {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

struct Runtime {
    root: PathBuf,
    directory: Dir,
    executable: PathBuf,
    identity: String,
}

impl Runtime {
    fn acquire() -> io::Result<Self> {
        // SAFETY: none of these queries takes a pointer.
        permission(unsafe { libc::getuid() == uid() && libc::getgid() == libc::getegid() })?;
        let executable = env::current_exe()?;
        let parent = executable.parent().ok_or(io::ErrorKind::NotFound)?;
        let bin = Dir::open_ambient_dir(parent, ambient_authority())?;
        let meta = bin.symlink_metadata(executable.file_name().ok_or(io::ErrorKind::NotFound)?)?;
        permission(meta.is_file())?;
        // Bind the handshake to the running image as well as the file
        // observed at startup. Replacing even an identical copy under
        // this path starts a new worker.
        let identity = crate::compiler::proof_digest::bytes(
            format!(
                "worker-v1 {} {} {} {} {} {} {} {}",
                crate::compiler::build_identity::build_identity()?,
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec()
            )
            .as_bytes(),
        )?;
        let tmp = Dir::open_ambient_dir(TEMP, ambient_authority())?;
        let meta = tmp.dir_metadata()?;
        permission(meta.uid() == 0 && meta.mode() & libc::S_ISVTX as u32 != 0)?;
        let name = format!(".witchyc-{}-v1", uid());
        match tmp.create_dir_with(&name, DirBuilder::new().mode(0o700)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let entry = tmp.symlink_metadata(&name)?;
        permission(entry.is_dir() && entry.uid() == uid() && entry.mode() & 0o077 == 0)?;
        let directory = tmp.open_dir(&name)?;
        let opened = directory.dir_metadata()?;
        permission(entry.dev() == opened.dev() && entry.ino() == opened.ino())?;
        let root = Path::new(TEMP).join(name);
        permission(proof_cache::trusted_output_directory(&root))?;
        Ok(Self {
            directory,
            root,
            executable,
            identity,
        })
    }

    fn lock(&self, name: &str) -> io::Result<cap_std::fs::File> {
        let file = self.directory.open_with(
            name,
            OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK),
        )?;
        let meta = file.metadata()?;
        permission(
            meta.is_file() && meta.uid() == uid() && meta.mode() & 0o077 == 0 && meta.nlink() == 1,
        )?;
        let file = file.into_std();
        file.try_lock().map_err(io::Error::from)?;
        Ok(cap_std::fs::File::from_std(file))
    }

    // cap-std 4 has no implementation for bind_unix_listener or
    // connect_unix_stream. Only the CLI constructs these fixed AF_UNIX
    // addresses inside its private directory under the sticky system tmp.
    fn address(&self, slot: usize) -> PathBuf {
        self.root.join(format!("socket-{slot}"))
    }

    fn serve(&self, first: UnixStream) -> io::Result<()> {
        let (slot, _lease) = (0..SLOTS)
            .find_map(|i| self.lock(&format!("lease-{i}")).ok().map(|l| (i, l)))
            .ok_or(io::ErrorKind::WouldBlock)?;
        let name = format!("socket-{slot}");
        if let Ok(old) = self.directory.symlink_metadata(&name) {
            permission(old.file_type().is_socket() && old.uid() == uid())?;
            self.directory.remove_file(&name)?;
        }
        let listener = UnixListener::bind(self.address(slot))?;
        let result = serve(listener, first, self);
        let _ = self.directory.remove_file(name);
        result
    }
}

pub(super) struct Client {
    pub stream: UnixStream,
    pub pid: u32,
    _busy: cap_std::fs::File,
}

pub(super) fn client(rebuilding: bool, bytes: usize) -> Option<Client> {
    // A cold worker adds a second compiler launch. Start one only on
    // evidence of repeated builds. Tiny inputs cost less locally than a
    // round trip in the common case. Explicit 'on' primes the first build.
    match MODE.get() {
        Mode::Off => return None,
        Mode::Auto if !rebuilding || bytes < 1024 => return None,
        _ => {}
    }
    let runtime = Runtime::acquire().ok()?;
    // Never turn independent parallel builds into a queue.
    let busy = runtime.lock("request").ok()?;
    for slot in 0..SLOTS {
        if let Ok(stream) = UnixStream::connect(runtime.address(slot))
            && let Ok(pid) = peer(&stream, &runtime.executable)
            && hello(&stream, &runtime.identity).is_ok()
        {
            return Some(Client {
                stream,
                pid,
                _busy: busy,
            });
        }
    }
    // The lease is acquired in the child under the client's request lock.
    if !(0..SLOTS).any(|i| runtime.lock(&format!("lease-{i}")).is_ok()) {
        return None;
    }
    let (stream, first) = UnixStream::pair().ok()?;
    let mut command = Command::new(&runtime.executable);
    command
        .arg("__native-worker")
        .current_dir("/")
        .env_clear()
        .stdin(Stdio::from(OwnedFd::from(first)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let descriptors = inherited().ok()?;
    // SAFETY: between fork and exec call only async-signal-safe libc
    // functions. Nothing in the caller's descriptor table is changed.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            for &fd in &descriptors {
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::EBADF) {
                        return Err(e);
                    }
                }
            }
            Ok(())
        });
    }
    let child = command.spawn().ok()?;
    drop(command);
    hello(&stream, &runtime.identity).ok()?;
    Some(Client {
        stream,
        pid: child.id(),
        _busy: busy,
    })
}

fn inherited() -> io::Result<Vec<i32>> {
    let dir = Dir::open_ambient_dir("/dev/fd", ambient_authority())?;
    let mut fds = Vec::new();
    for entry in dir.entries()? {
        if let Ok(fd) = entry?.file_name().to_string_lossy().parse::<i32>()
            && fd > 2
        {
            fds.push(fd);
        }
    }
    Ok(fds)
}

fn hello(mut stream: &UnixStream, identity: &str) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut response = [0; 64];
    stream.read_exact(&mut response)?;
    permission(response == identity.as_bytes())
}

#[cfg(target_os = "macos")]
fn peer(stream: &UnixStream, exe: &Path) -> io::Result<u32> {
    use std::os::unix::ffi::OsStrExt;
    let fd = stream.as_raw_fd();
    let (mut user, mut group, mut pid) = (0, 0, 0i32);
    let mut size = size_of_val(&pid) as libc::socklen_t;
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: all outputs have their ABI types and the supplied bounds.
    unsafe {
        permission(libc::getpeereid(fd, &mut user, &mut group) == 0 && user == uid())?;
        permission(
            libc::getsockopt(
                fd,
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut size,
            ) == 0
                && pid > 0,
        )?;
        let n = libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as _);
        permission(n > 0 && path.get(..n as usize) == Some(exe.as_os_str().as_bytes()))?;
    }
    Ok(pid as u32)
}

#[cfg(target_os = "linux")]
fn peer(stream: &UnixStream, exe: &Path) -> io::Result<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of_val(&peer) as libc::socklen_t;
    // SAFETY: the kernel fills at most one ucred.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    permission(status == 0 && peer.uid == uid() && peer.pid > 0)?;
    let proc = Dir::open_ambient_dir("/proc", ambient_authority())?;
    permission(proc.read_link_contents(format!("{}/exe", peer.pid))? == exe)?;
    Ok(peer.pid as u32)
}

fn below_memory_limit() -> bool {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage initializes its output on success.
    let peak = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return false;
        }
        usage.assume_init().ru_maxrss
    };
    let units = if cfg!(target_os = "linux") { 1024 } else { 1 };
    peak < 160 * 1024 * 1024 / units
}

fn serve(listener: UnixListener, mut stream: UnixStream, runtime: &Runtime) -> io::Result<()> {
    let mut state = State::default();
    let mut last = Instant::now();
    loop {
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        if peer(&stream, &runtime.executable).is_ok()
            && stream.write_all(runtime.identity.as_bytes()).is_ok()
            && state.build(&stream).is_ok()
        {
            last = Instant::now();
        }
        // The first stream has an additional descriptor at stdin. A
        // rejected first request must also signal EOF immediately.
        let _ = stream.shutdown(Shutdown::Both);
        drop(stream);
        state.prepare();
        let Some(left) = IDLE.checked_sub(last.elapsed()) else {
            return Ok(());
        };
        if !below_memory_limit() {
            return Ok(());
        }
        let mut event = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live descriptor and one pollfd.
        if unsafe { libc::poll(&raw mut event, 1, left.as_millis() as i32) } <= 0 {
            return Ok(());
        }
        stream = listener.accept()?.0;
    }
}

/// Internal mode. A CLI-created local stream is the only startup input.
pub fn run() -> io::Result<()> {
    // The CLI starts a clean worker. Never expose an endpoint from a
    // process configured for experimental compiler modes.
    permission(!env::vars_os().any(|(key, _)| key.as_encoded_bytes().starts_with(b"WITCHY_")))?;
    let first = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let runtime = Runtime::acquire()?;
    peer(&first, &runtime.executable)?;
    runtime.serve(first)
}
