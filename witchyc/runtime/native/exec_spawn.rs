//! Starting a program for `Exec` and waiting for it.
use super::{
    deadline::{SignalAction, SignalSet},
    exec_capture::{self, Capture, Status},
    exec_pending::{Buffer, Words},
    sys,
};
use core::{
    ffi::{CStr, c_char, c_int},
    ptr,
    sync::atomic::{AtomicBool, AtomicI32, Ordering},
};

/// The signals that ask this program to stop: a closed terminal, Ctrl-C and `kill`.
const STOPS: [c_int; 3] = [1, 2, 15];
const PIPE: c_int = 13;

unsafe extern "C" {
    fn sigaction(signal: c_int, action: *const SignalAction, old: *mut SignalAction) -> c_int;
    fn sigemptyset(set: *mut SignalSet) -> c_int;
    safe fn close(fd: c_int) -> c_int;
    safe fn _exit(code: c_int) -> !;
}

/// Start the program at `path` with `input` (or `/dev/null`), `output` and `errors` as its
/// standard streams, no other descriptor than those `passed`, default signal handling, and `cwd` as its directory
/// when given. It leads a session of its own unless it shares the caller's terminal.
/// The process id, or -1.
///
/// # Safety
/// `argv` and `env` are lists of live C strings that end in a null.
unsafe fn spawn(
    path: &CStr,
    argv: *const *const c_char,
    env: *const *const c_char,
    input: c_int,
    output: c_int,
    errors: c_int,
    cwd: c_int,
    passed: &[c_int],
    shares_terminal: bool,
) -> c_int {
    // Opaque storage for either system's spawn types.
    #[repr(C, align(16))]
    struct Opaque([u8; 512]);
    unsafe extern "C" {
        fn posix_spawn_file_actions_init(actions: *mut Opaque) -> c_int;
        fn posix_spawn_file_actions_destroy(actions: *mut Opaque) -> c_int;
        fn posix_spawn_file_actions_adddup2(actions: *mut Opaque, fd: c_int, to: c_int) -> c_int;
        fn posix_spawn_file_actions_addopen(
            actions: *mut Opaque,
            fd: c_int,
            path: *const c_char,
            flags: c_int,
            mode: u32,
        ) -> c_int;
        fn posix_spawn_file_actions_addfchdir_np(actions: *mut Opaque, fd: c_int) -> c_int;
        fn posix_spawnattr_init(attributes: *mut Opaque) -> c_int;
        fn posix_spawnattr_destroy(attributes: *mut Opaque) -> c_int;
        fn posix_spawnattr_setflags(attributes: *mut Opaque, flags: i16) -> c_int;
        fn posix_spawnattr_setsigdefault(attributes: *mut Opaque, set: *const SignalSet) -> c_int;
        fn posix_spawnattr_setsigmask(attributes: *mut Opaque, set: *const SignalSet) -> c_int;
        fn posix_spawn(
            pid: *mut c_int,
            path: *const c_char,
            actions: *const Opaque,
            attributes: *const Opaque,
            argv: *const *const c_char,
            env: *const *const c_char,
        ) -> c_int;
        fn sigaddset(set: *mut SignalSet, signal: c_int) -> c_int;
        #[cfg(target_os = "linux")]
        fn posix_spawn_file_actions_addclosefrom_np(actions: *mut Opaque, from: c_int) -> c_int;
        #[cfg(target_os = "linux")]
        fn posix_spawn_file_actions_addclose(actions: *mut Opaque, fd: c_int) -> c_int;
        #[cfg(target_os = "macos")]
        fn posix_spawn_file_actions_addinherit_np(actions: *mut Opaque, fd: c_int) -> c_int;
    }
    // Linux has no close-on-exec default: every descriptor from 3 up is closed.
    #[cfg(target_os = "macos")]
    let close_rest = |actions: &mut Opaque| {
        // SAFETY: the actions are initialized.
        passed.iter().all(|&fd| unsafe { posix_spawn_file_actions_addinherit_np(actions, fd) == 0 })
    };
    #[cfg(target_os = "linux")]
    let close_rest = |actions: &mut Opaque| {
        let end = passed.iter().fold(3, |end, &fd| end.max(fd + 1));
        // A descriptor duplicated to its own number stays open.
        // SAFETY: the actions are initialized.
        (3..end).all(|fd| unsafe {
            if passed.contains(&fd) {
                posix_spawn_file_actions_adddup2(actions, fd, fd) == 0
            } else {
                posix_spawn_file_actions_addclose(actions, fd) == 0
            }
        }) && unsafe { posix_spawn_file_actions_addclosefrom_np(actions, end) == 0 }
    };
    const SETSIGDEF: i16 = 0x04;
    const SETSIGMASK: i16 = 0x08;
    #[cfg(target_os = "macos")]
    const FLAGS: i16 = SETSIGDEF | SETSIGMASK | 0x4000 /* CLOEXEC_DEFAULT */;
    #[cfg(target_os = "macos")]
    const SETSID: i16 = 0x0400;
    #[cfg(target_os = "linux")]
    const FLAGS: i16 = SETSIGDEF | SETSIGMASK;
    #[cfg(target_os = "linux")]
    const SETSID: i16 = 0x80;
    let flags = if shares_terminal { FLAGS } else { FLAGS | SETSID };
    let mut actions = Opaque([0; 512]);
    let mut attributes = Opaque([0; 512]);
    let mut defaults = super::deadline::empty_signal_set();
    let mut mask = super::deadline::empty_signal_set();
    let mut pid = -1;
    // SAFETY: each call initializes or reads the storage it is given, the
    // strings end in zeros, and `argv` and `env` end in nulls.
    unsafe {
        if posix_spawn_file_actions_init(&mut actions) != 0 {
            return -1;
        }
        if posix_spawnattr_init(&mut attributes) != 0 {
            posix_spawn_file_actions_destroy(&mut actions);
            return -1;
        }
        let ready = sigemptyset(&mut defaults) == 0
            && sigemptyset(&mut mask) == 0
            && sigaddset(&mut defaults, PIPE) == 0
            && STOPS.iter().all(|&stop| sigaddset(&mut defaults, stop) == 0)
            && posix_spawnattr_setsigdefault(&mut attributes, &defaults) == 0
            && posix_spawnattr_setsigmask(&mut attributes, &mask) == 0
            && posix_spawnattr_setflags(&mut attributes, flags) == 0
            && if input >= 0 {
                posix_spawn_file_actions_adddup2(&mut actions, input, 0) == 0
            } else {
                posix_spawn_file_actions_addopen(&mut actions, 0, c"/dev/null".as_ptr(), 0, 0) == 0
            }
            && posix_spawn_file_actions_adddup2(&mut actions, output, 1) == 0
            && posix_spawn_file_actions_adddup2(&mut actions, errors, 2) == 0
            && (cwd < 0 || posix_spawn_file_actions_addfchdir_np(&mut actions, cwd) == 0)
            && close_rest(&mut actions);
        let started = ready
            && posix_spawn(
                &mut pid,
                path.as_ptr(),
                &actions,
                &attributes,
                argv,
                env,
            ) == 0;
        posix_spawnattr_destroy(&mut attributes);
        posix_spawn_file_actions_destroy(&mut actions);
        if started { pid } else { -1 }
    }
}

/// The signal that asked this program to stop and has not been answered yet, or 0.
static STOPPED: AtomicI32 = AtomicI32::new(0);
/// Whether the program answers such a signal itself (`Exec.catch_stop`).
static CAUGHT: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(signal: c_int) {
    STOPPED.store(signal, Ordering::Relaxed);
}

fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed) != 0
}

fn install(signal: c_int, handler: usize) -> Option<SignalAction> {
    let mut action = SignalAction::new(handler);
    let mut previous = SignalAction::new(0);
    // SAFETY: both actions are live, and `request_stop` only stores a number.
    (unsafe { sigemptyset(&mut action.mask) == 0 && sigaction(signal, &action, &mut previous) == 0 })
        .then_some(previous)
}

/// From here on a signal that asks the program to stop no longer ends it: the current command,
/// or the next one, is stopped and answers with the signal.
pub(super) fn catch_stop() -> bool {
    let handler = request_stop as *const () as usize;
    CAUGHT.store(true, Ordering::Relaxed);
    STOPS.iter().all(|&signal| {
        install(signal, handler).is_some_and(|previous| {
            // A signal the caller ignores stays ignored, as `nohup` asks.
            previous.handler != 1 || install(signal, 1).is_some()
        })
    })
}

/// What commands create from here on is for this user alone, unless they choose otherwise.
pub(super) fn private_files() {
    unsafe extern "C" {
        safe fn umask(mask: core::ffi::c_uint) -> core::ffi::c_uint;
    }
    umask(0o077);
}

/// The handlers of one command: a stop reaches the command first, and a command that closes its
/// input early does not end this program.
struct Signals {
    previous: [Option<SignalAction>; 4],
}
impl Signals {
    fn install() -> Option<Self> {
        let mut held = Self { previous: [const { None }; 4] };
        held.previous[3] = Some(install(PIPE, 1)?);
        if !CAUGHT.load(Ordering::Relaxed) {
            for (slot, &signal) in held.previous.iter_mut().zip(&STOPS) {
                let previous = install(signal, request_stop as *const () as usize)?;
                if previous.handler == 1 {
                    install(signal, 1)?;
                }
                *slot = Some(previous);
            }
        }
        Some(held)
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        for (previous, signal) in self.previous.iter().zip([STOPS[0], STOPS[1], STOPS[2], PIPE]) {
            if let Some(previous) = previous {
                // SAFETY: the action is the one this signal had before.
                unsafe { sigaction(signal, previous, ptr::null_mut()) };
            }
        }
    }
}

struct Pipes {
    out: [c_int; 2],
    err: [c_int; 2],
    input: [c_int; 2],
}
impl Pipes {
    fn new(output: bool, errors: bool, with_input: bool) -> Option<Self> {
        let mut result = Self {
            out: [-1; 2],
            err: [-1; 2],
            input: [-1; 2],
        };
        if (output && sys::pipe(&mut result.out) != 0)
            || (errors && sys::pipe(&mut result.err) != 0)
            || (with_input && sys::pipe(&mut result.input) != 0)
        {
            return None;
        }
        for fd in [result.out[0], result.err[0], result.input[1]] {
            if fd >= 0 {
                sys::set_close_on_exec(fd);
            }
        }
        Some(result)
    }
    fn close_at(pair: &mut [c_int; 2], index: usize) {
        if pair[index] >= 0 {
            close(pair[index]);
            pair[index] = -1;
        }
    }
}
impl Drop for Pipes {
    fn drop(&mut self) {
        for index in 0..2 {
            Self::close_at(&mut self.out, index);
            Self::close_at(&mut self.err, index);
            Self::close_at(&mut self.input, index);
        }
    }
}

/// One command, as the program configured it.
pub(super) struct Command<'a> {
    pub(super) path: &'a CStr,
    pub(super) arguments: &'a Words,
    pub(super) environment: &'a Words,
    /// Add this program's own variables that `environment` does not set.
    pub(super) inherits_environment: bool,
    pub(super) input: &'a [u8],
    pub(super) shares_input: bool,
    pub(super) shares_output: bool,
    pub(super) shares_errors: bool,
    /// A directory to start in, or -1 for this program's own.
    pub(super) cwd: c_int,
    /// Descriptors this program was started with that the command has as well.
    pub(super) passed: &'a [c_int],
    pub(super) deadline_ms: u32,
    pub(super) output_limit: u64,
}

/// What a command that could not be run, or did not finish, answers: a code of
/// library/wasm-exec.wy, or 128 and the signal that stopped it.
pub(super) const TOO_LARGE: u8 = 3;
pub(super) const NOT_FOUND: u8 = 4;
pub(super) const FAILED: u8 = 5;
pub(super) const TIMED_OUT: u8 = 6;

fn own_environment() -> *const *const c_char {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            safe fn _NSGetEnviron() -> *const *const *const c_char;
        }
        // SAFETY: the C runtime's variable, set before `main`.
        unsafe { *_NSGetEnviron() }
    }
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            static environ: *const *const c_char;
        }
        // SAFETY: as above.
        unsafe { environ }
    }
}

/// The list of variables `command` starts with.
fn environment(command: &Command<'_>) -> Option<Buffer> {
    let mut list = Buffer::EMPTY;
    let mut own = own_environment();
    while command.inherits_environment && !own.is_null() {
        // SAFETY: the list ends in a null, and each entry before it is a C string.
        let entry = unsafe {
            let entry = *own;
            own = own.add(1);
            if entry.is_null() {
                break;
            }
            CStr::from_ptr(entry)
        };
        let text = entry.to_bytes();
        let name = &text[..text.iter().position(|&byte| byte == b'=').unwrap_or(text.len())];
        if !command.environment.sets(name) {
            list.append(&entry.as_ptr().addr().to_ne_bytes()).then_some(())?;
        }
    }
    list.append(command.environment.pointers(None)?.bytes()).then_some(list)
}

fn run_program(command: &Command<'_>) -> Result<Capture, u8> {
    let argv = command.arguments.pointers(Some(command.path)).ok_or(FAILED)?;
    let env = environment(command).ok_or(FAILED)?;
    if sys::access_executable(command.path) != 0 {
        return Err(NOT_FOUND);
    }
    let sends = !command.input.is_empty() && !command.shares_input;
    let mut pipes = Pipes::new(!command.shares_output, !command.shares_errors, sends).ok_or(FAILED)?;
    if command.shares_output && !super::console::flush() {
        return Err(FAILED);
    }
    // SAFETY: both lists end in a null, and their strings are borrowed by `command`.
    let child = unsafe {
        spawn(
            command.path,
            argv.bytes().as_ptr().cast(),
            env.bytes().as_ptr().cast(),
            if command.shares_input { 0 } else { pipes.input[0] },
            if command.shares_output { 1 } else { pipes.out[1] },
            if command.shares_errors { 2 } else { pipes.err[1] },
            command.cwd,
            command.passed,
            command.shares_input,
        )
    };
    Pipes::close_at(&mut pipes.out, 1);
    Pipes::close_at(&mut pipes.err, 1);
    Pipes::close_at(&mut pipes.input, 0);
    if child < 0 {
        return Err(FAILED);
    }
    #[cfg(target_os = "macos")]
    const NONBLOCK: c_int = 4;
    #[cfg(target_os = "linux")]
    const NONBLOCK: c_int = 0o4000;
    for fd in [pipes.out[0], pipes.err[0], pipes.input[1]] {
        if fd >= 0 {
            sys::set_status_flags(fd, NONBLOCK);
        }
    }
    let capture = exec_capture::collect(
        child,
        !command.shares_input,
        pipes.out[0],
        pipes.err[0],
        &mut pipes.input[1],
        command.input,
        command.output_limit,
        command.deadline_ms,
        stopped,
    );
    match capture.status {
        Status::Success => Ok(capture),
        Status::TooLarge => Err(TOO_LARGE),
        Status::TimedOut => Err(TIMED_OUT),
        // `run` names the signal.
        Status::Failed | Status::Stopped => Err(FAILED),
    }
}

/// Run `command` to its end. A signal that asks this program to stop stops the command first;
/// then it ends this program as well, unless the program catches it.
pub(super) fn run(command: &Command<'_>) -> Result<Capture, u8> {
    let signals = Signals::install().ok_or(FAILED)?;
    let result = if stopped() { Err(FAILED) } else { run_program(command) };
    drop(signals);
    match STOPPED.swap(0, Ordering::Relaxed) {
        0 => result,
        signal if CAUGHT.load(Ordering::Relaxed) => Err(128 + signal as u8),
        signal => {
            super::console::flush();
            _exit(128 + signal)
        }
    }
}

#[cfg(test)]
#[test]
fn subprocess_helper() {
    if std::env::var_os("TERM").is_some_and(|value| value == "slow") {
        std::thread::sleep(std::time::Duration::from_secs(2));
    } else {
        println!("witchy-exec-hello");
    }
}

#[cfg(test)]
#[test]
fn runs_a_program_by_path_and_enforces_its_deadline() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let own = CString::new(std::env::current_exe().unwrap().as_os_str().as_bytes()).unwrap();
    let mut arguments = Words::EMPTY;
    for word in [b"--exact".as_slice(), b"exec_spawn::subprocess_helper", b"--nocapture"] {
        assert!(arguments.push(&[word]));
    }
    let start = |path: &CStr, term: &[u8], deadline_ms| {
        let mut environment = Words::EMPTY;
        assert!(environment.push(&[b"TERM=", term]));
        run(&Command {
            path,
            arguments: &arguments,
            environment: &environment,
            inherits_environment: false,
            input: b"",
            shares_input: false,
            shares_output: false,
            shares_errors: false,
            cwd: -1,
            passed: &[],
            deadline_ms,
            output_limit: 1024,
        })
    };
    let ran = start(&own, b"xterm", 10_000).ok().unwrap();
    assert_eq!(ran.code, 0);
    assert!(ran.output.bytes().windows(17).any(|part| part == b"witchy-exec-hello"));
    assert_eq!(start(&own, b"slow", 50).err(), Some(TIMED_OUT));
    assert_eq!(start(c"/nonexistent/program", b"xterm", 50).err(), Some(NOT_FOUND));
}
