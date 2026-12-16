//! Running explicitly granted programs, in the program's own process.
use super::{
    deadline::{SignalAction, SignalSet},
    exec_arguments,
    exec_capture::{self, Capture, Status},
    exec_environment,
    exec_pending::{Kind, Pending},
    exec_programs,
    global::State,
    sys,
};
use core::{
    ffi::{c_char, c_int},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

unsafe extern "C" {
    fn sigaction(signal: c_int, action: *const SignalAction, old: *mut SignalAction) -> c_int;
    fn sigemptyset(set: *mut SignalSet) -> c_int;
    safe fn close(fd: c_int) -> c_int;
    safe fn _exit(code: c_int) -> !;
}

/// Start the program at `path` in a session of its own, with `input` (or
/// `/dev/null`), `output` and `errors` as its standard streams, no other
/// descriptor, default signal handling, and `cwd` as its directory when given.
/// The process id, or -1.
fn spawn(
    path: &[u8],
    argv: &[*const c_char],
    env: &[*const c_char],
    input: c_int,
    output: c_int,
    errors: c_int,
    cwd: c_int,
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
    }
    // Linux has no close-on-exec default: every descriptor from 3 up is closed.
    #[cfg(target_os = "macos")]
    let close_rest = |_: &mut Opaque| true;
    #[cfg(target_os = "linux")]
    let close_rest = |actions: &mut Opaque| unsafe { posix_spawn_file_actions_addclosefrom_np(actions, 3) == 0 };
    const SETSIGDEF: i16 = 0x04;
    const SETSIGMASK: i16 = 0x08;
    #[cfg(target_os = "macos")]
    const FLAGS: i16 = SETSIGDEF | SETSIGMASK | 0x0400 /* SETSID */ | 0x4000 /* CLOEXEC_DEFAULT */;
    #[cfg(target_os = "linux")]
    const FLAGS: i16 = SETSIGDEF | SETSIGMASK | 0x80 /* SETSID */;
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
            && sigaddset(&mut defaults, 13) == 0
            && sigaddset(&mut defaults, 15) == 0
            && posix_spawnattr_setsigdefault(&mut attributes, &defaults) == 0
            && posix_spawnattr_setsigmask(&mut attributes, &mask) == 0
            && posix_spawnattr_setflags(&mut attributes, FLAGS) == 0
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
                path.as_ptr().cast(),
                &actions,
                &attributes,
                argv.as_ptr(),
                env.as_ptr(),
            ) == 0;
        posix_spawnattr_destroy(&mut attributes);
        posix_spawn_file_actions_destroy(&mut actions);
        if started { pid } else { -1 }
    }
}

struct Spawner {
    pending: Pending,
    cwd: c_int,
    capture: Option<Capture>,
    output_at: usize,
}
impl Spawner {
    const EMPTY: Self = Self {
        pending: Pending::EMPTY,
        cwd: -1,
        capture: None,
        output_at: 0,
    };
}
static SPAWNER: State<Spawner> = State::new(Spawner::EMPTY);
static STOPPED: AtomicBool = AtomicBool::new(false);
extern "C" fn request_stop(_: c_int) {
    STOPPED.store(true, Ordering::Relaxed);
}
fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

struct Signals {
    term: SignalAction,
    pipe: SignalAction,
}
impl Signals {
    fn install() -> Option<Self> {
        let mut stop = SignalAction::new(request_stop as *const () as usize);
        let mut ignore = SignalAction::new(1);
        let mut previous = SignalAction::new(0);
        let mut piped = SignalAction::new(0);
        if unsafe {
            sigemptyset(&mut stop.mask) != 0
                || sigemptyset(&mut ignore.mask) != 0
                || sigaction(15, &stop, &mut previous) != 0
        } {
            return None;
        }
        if unsafe { sigaction(13, &ignore, &mut piped) } != 0 {
            unsafe {
                sigaction(15, &previous, ptr::null_mut());
            }
            return None;
        }
        Some(Self {
            term: previous,
            pipe: piped,
        })
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            sigaction(15, &self.term, ptr::null_mut());
            sigaction(13, &self.pipe, ptr::null_mut());
        }
    }
}

struct Pipes {
    out: [c_int; 2],
    err: [c_int; 2],
    input: [c_int; 2],
}
impl Pipes {
    fn new(with_input: bool) -> Option<Self> {
        let mut result = Self {
            out: [-1; 2],
            err: [-1; 2],
            input: [-1; 2],
        };
        if sys::pipe(&mut result.out) != 0
            || sys::pipe(&mut result.err) != 0
            || (with_input && sys::pipe(&mut result.input) != 0)
        {
            return None;
        }
        sys::set_close_on_exec(result.out[0]);
        sys::set_close_on_exec(result.err[0]);
        if with_input {
            sys::set_close_on_exec(result.input[1]);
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

fn run_program(
    spawner: &mut Spawner,
    channel: c_int,
    index: usize,
    timeout: u32,
    asked: u32,
    argc: usize,
) -> (u8, i64) {
    spawner.capture = None;
    spawner.output_at = 0;
    let mut offsets = [0; 64];
    if !exec_arguments::offsets(spawner.pending.arguments(), argc, &mut offsets)
        || !exec_environment::valid_values(spawner.pending.environment())
    {
        return (2, 0);
    }
    let Some(program) = exec_programs::program(index) else {
        return (4, 0);
    };
    // The program runs from the file opened at launch, by the path that file has now.
    let mut executable = [0u8; 1025];
    if !super::sys::descriptor_path(program.fd, &mut executable) {
        return (5, 0);
    }

    let args = spawner.pending.arguments();
    let mut argv = [ptr::null::<c_char>(); 66];
    argv[0] = program.name.as_ptr().cast();
    for i in 0..argc {
        // `exec_arguments::offsets` put every offset inside `args`.
        argv[i + 1] = args[offsets[i]..].as_ptr().cast();
    }
    let environment = spawner.pending.environment();
    let mut env = [ptr::null::<c_char>(); 17];
    let (mut at, mut count) = (0, 0);
    while at < environment.len() {
        env[count] = environment[at..].as_ptr().cast();
        let Some(end) = environment[at..].iter().position(|&byte| byte == 0) else {
            return (2, 0);
        };
        at += end + 1;
        count += 1;
    }
    let input = spawner.pending.input();
    let Some(mut pipes) = Pipes::new(!input.is_empty()) else {
        return (5, 0);
    };
    let child = spawn(
        &executable,
        &argv,
        &env,
        if input.is_empty() { -1 } else { pipes.input[0] },
        pipes.out[1],
        pipes.err[1],
        spawner.cwd,
    );
    Pipes::close_at(&mut pipes.out, 1);
    Pipes::close_at(&mut pipes.err, 1);
    if !input.is_empty() {
        Pipes::close_at(&mut pipes.input, 0);
    }
    if child < 0 {
        return (5, 0);
    }
    #[cfg(target_os = "macos")]
    const NONBLOCK: c_int = 4;
    #[cfg(target_os = "linux")]
    const NONBLOCK: c_int = 0o4000;
    sys::set_status_flags(pipes.out[0], NONBLOCK);
    sys::set_status_flags(pipes.err[0], NONBLOCK);
    if pipes.input[1] >= 0 {
        sys::set_status_flags(pipes.input[1], NONBLOCK);
    }
    let allowed = u64::from(asked);
    let capture = exec_capture::collect(
        channel,
        child,
        pipes.out[0],
        pipes.err[0],
        &mut pipes.input[1],
        input,
        allowed,
        timeout,
        stopped,
    );
    let status = match capture.status {
        Status::Success => 0,
        Status::TooLarge => 3,
        Status::TimedOut => 6,
        Status::Failed => 5,
        Status::Gone => {
            drop(pipes);
            _exit(2)
        }
    };
    let code = capture.code;
    if status == 0 {
        spawner.capture = Some(capture);
    }
    (status, code)
}

fn run(
    spawner: &mut Spawner,
    channel: c_int,
    index: usize,
    timeout: u32,
    asked: u32,
    argc: usize,
) -> (u8, i64) {
    let Some(signals) = Signals::install() else {
        return (5, 0);
    };
    let result = run_program(spawner, channel, index, timeout, asked, argc);
    drop(signals);
    if stopped() {
        _exit(2)
    }
    result
}

pub(super) fn set_cwd_here(fd: c_int) -> bool {
    SPAWNER.with(|spawner| {
        if spawner.cwd >= 0 {
            close(spawner.cwd);
        }
        spawner.cwd = fd;
    });
    true
}

pub(super) fn witchy_exec_set_cwd(fd: c_int) -> bool {
    set_cwd_here(fd)
}

/// Serve one Exec request in this process. The first `count` bytes of
/// `buffer` are the request; the answer replaces the front of `buffer` and
/// its length is returned. `None` refuses the request.
pub(super) fn request_here(
    channel: c_int,
    operation: u8,
    buffer: &mut [u8],
    count: usize,
) -> Option<usize> {
    if !exec_programs::configured() {
        return None;
    }
    // A run forks, and neither the fork nor the program it starts may find the
    // state marked in use. So the state is moved out, served from here, and
    // moved back; nothing `serve` calls comes back to this function.
    let mut spawner = SPAWNER.with(|held| core::mem::replace(held, Spawner::EMPTY));
    let answer = serve(&mut spawner, channel, operation, buffer, count);
    // The value left behind owns nothing, so it is forgotten, not dropped.
    SPAWNER.with(|held| core::mem::forget(core::mem::replace(held, spawner)));
    answer
}

fn serve(
    spawner: &mut Spawner,
    channel: c_int,
    operation: u8,
    buffer: &mut [u8],
    count: usize,
) -> Option<usize> {
    match operation {
        27 | 30 | 31 => spawner
            .pending
            .append(
                match operation {
                    27 => Kind::Arguments,
                    30 => Kind::Input,
                    _ => Kind::Environment,
                },
                buffer.get(..count)?,
            )
            .then_some(0),
        28 => {
            if count != 11 {
                return None;
            }
            let packet = buffer.get_mut(..11)?;
            if packet[10] != 0 {
                return None;
            }
            let index = packet[0] as usize;
            let timeout = u32::from_be_bytes([packet[1], packet[2], packet[3], packet[4]]);
            let asked = u32::from_be_bytes([packet[5], packet[6], packet[7], packet[8]]);
            let argc = packet[9] as usize;
            let (status, code) = run(spawner, channel, index, timeout, asked, argc);
            spawner.pending.clear();
            if spawner.cwd >= 0 {
                close(spawner.cwd);
                spawner.cwd = -1;
            }
            let (out, err) = if status == 0 {
                spawner.capture.as_ref().map_or((0, 0), |capture| {
                    (
                        capture.output.bytes().len() as u32,
                        capture.errors.bytes().len() as u32,
                    )
                })
            } else {
                (0, 0)
            };
            packet[0] = status;
            packet[1..3].copy_from_slice(&(code as u16).to_be_bytes());
            packet[3..7].copy_from_slice(&out.to_be_bytes());
            packet[7..11].copy_from_slice(&err.to_be_bytes());
            Some(11)
        }
        29 => {
            let Some(capture) = spawner.capture.as_ref() else {
                return Some(0);
            };
            let out = capture.output.bytes();
            let err = capture.errors.bytes();
            let total = out.len() + err.len();
            if spawner.output_at > total {
                return None;
            }
            let amount = (total - spawner.output_at).min(buffer.len());
            let mut copied = 0;
            if spawner.output_at < out.len() {
                let first = (out.len() - spawner.output_at).min(amount);
                buffer[..first].copy_from_slice(&out[spawner.output_at..spawner.output_at + first]);
                copied = first;
            }
            if copied < amount {
                let start = spawner.output_at.saturating_sub(out.len());
                buffer[copied..amount].copy_from_slice(&err[start..start + amount - copied]);
            }
            spawner.output_at += amount;
            Some(amount)
        }
        _ => None,
    }
}

/// See `request_here`.
pub(super) fn witchy_exec_request(
    channel: c_int,
    operation: u8,
    buffer: &mut [u8],
    count: usize,
) -> Option<usize> {
    request_here(channel, operation, buffer, count)
}

/// The decoder fuzz driver's entry: `tests/fixtures/native-sandbox/exec-fuzz.rs`
/// links the archive by this symbol. `bytes` has `capacity` writable bytes
/// whose first `count` are the request, and `reply` is writable.
#[unsafe(export_name = "witchy_exec_request")]
unsafe extern "C" fn request_from_raw(
    channel: c_int,
    operation: u8,
    bytes: *mut u8,
    count: usize,
    capacity: usize,
    reply: *mut usize,
) -> bool {
    if reply.is_null() || (bytes.is_null() && (count != 0 || capacity != 0)) {
        return false;
    }
    let buffer = if capacity == 0 {
        &mut [][..]
    } else {
        // SAFETY: the caller supplies `capacity` writable bytes at `bytes`.
        unsafe { core::slice::from_raw_parts_mut(bytes, capacity) }
    };
    let answer = witchy_exec_request(channel, operation, buffer, count);
    // SAFETY: the caller supplies a writable `reply`.
    unsafe {
        *reply = answer.unwrap_or(0);
    }
    answer.is_some()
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
fn executes_granted_program_and_enforces_timeout() {
    let _grants = super::global::test_grants();
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let executable = std::env::current_exe().unwrap();
    let parent = CString::new(executable.parent().unwrap().as_os_str().as_bytes()).unwrap();
    let name = CString::new(executable.file_name().unwrap().as_bytes()).unwrap();
    let directory = sys::open(&parent, 0x0110_0000);
    assert!(directory >= 0);
    assert!(exec_programs::witchy_exec_setup(directory, &[name.as_c_str()]));
    assert!(exec_environment::witchy_exec_env_names(c"TERM"));
    let mut channel = [-1; 2];
    assert_eq!(sys::socketpair(1, 1, 0, &mut channel), 0);
    let mut argument = *b"--exact\0exec_spawn::subprocess_helper\0--nocapture\0";
    let count = argument.len();
    assert!(witchy_exec_request(channel[0], 27, &mut argument, count).is_some());
    let mut environment = *b"TERM=xterm\0";
    let count = environment.len();
    assert!(witchy_exec_request(channel[0], 31, &mut environment, count).is_some());
    let mut packet = [0u8; 11];
    packet[1..5].copy_from_slice(&1000u32.to_be_bytes());
    packet[5..9].copy_from_slice(&1024u32.to_be_bytes());
    packet[9] = 3;
    let count = packet.len();
    assert_eq!(witchy_exec_request(channel[0], 28, &mut packet, count), Some(11));
    assert_eq!(packet[0], 0, "run failed with status {}", packet[0]);
    assert_eq!(
        u16::from_be_bytes([packet[1], packet[2]]),
        0,
        "packet {packet:?}"
    );
    let mut output = [0u8; 1024];
    let reply = witchy_exec_request(channel[0], 29, &mut output, 0).unwrap();
    assert!(
        output[..reply]
            .windows(b"witchy-exec-hello".len())
            .any(|window| window == b"witchy-exec-hello")
    );
    let mut sleep = *b"--exact\0exec_spawn::subprocess_helper\0--nocapture\0";
    let count = sleep.len();
    assert!(witchy_exec_request(channel[0], 27, &mut sleep, count).is_some());
    let mut environment = *b"TERM=slow\0";
    let count = environment.len();
    assert!(witchy_exec_request(channel[0], 31, &mut environment, count).is_some());
    packet = [0; 11];
    packet[1..5].copy_from_slice(&50u32.to_be_bytes());
    packet[5..9].copy_from_slice(&1024u32.to_be_bytes());
    packet[9] = 3;
    let count = packet.len();
    assert!(witchy_exec_request(channel[0], 28, &mut packet, count).is_some());
    assert_eq!(packet[0], 6);
    close(channel[0]);
    close(channel[1]);
    let state = super::io_state::Io::new(&[], -1, -1, -1, false, -1, None, false, u64::MAX, 0, -1).unwrap();
    super::io_state::start(state);
    let channel = [super::io_state::GUEST];
    let arguments = b"--exact\0exec_spawn::subprocess_helper\0--nocapture\0";
    assert_eq!(
        super::io_calls::witchy_io_exec_args(channel[0], arguments),
        0
    );
    let (mut code, mut out_len, mut err_len) = (0, 0, 0);
    assert_eq!(
        super::io_calls::witchy_io_exec_run(
            channel[0],
            0,
            1000,
            1024,
            3,
            &mut code,
            &mut out_len,
            &mut err_len,
        ),
        0
    );
    assert_eq!(code, 0);
    let mut output = [0; 1024];
    let count = super::io_calls::witchy_io_exec_out(channel[0], &mut output);
    assert_eq!(count as u32, out_len + err_len);
    assert!(
        output[..count as usize]
            .windows(b"witchy-exec-hello".len())
            .any(|window| window == b"witchy-exec-hello")
    );
    super::io_state::stop();
    super::exec_programs::clear_test_programs();
}
