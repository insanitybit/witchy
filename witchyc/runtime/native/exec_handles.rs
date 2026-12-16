//! Guest-visible Exec capabilities and run handles. The guest thread makes
//! every call; handles are never recycled in a run.
#[path = "hardware_trap.rs"]
mod hardware_trap;

use super::global::State;
use super::exec_pending::{Buffer, Words};
use super::exec_spawn::{self, Command, FAILED, NOT_FOUND};
use super::{exec_programs, file_reader};
use core::{
    ffi::{CStr, c_int, c_void},
    mem::size_of,
};

/// The error code of a name or setting no program can be given.
const INVALID: u8 = 2;
const EXEC: u64 = 262144;
const HANDLE_BASE: u64 = 1 << 24;
const MAX_HANDLES: usize = 4096;

unsafe extern "C" {
    static witchy_entry_grants: u64;
    fn malloc(size: usize) -> *mut c_void;
    safe fn close(fd: c_int) -> c_int;
    safe fn witchy_directory(op: u64, handle: u64, value: u64) -> u64;
}

/// The most descriptors one command is passed.
const MAX_PASSED: usize = 8;

struct Entry {
    kind: u8,
    /// The program's name, the argument being built, and the variable being built.
    name: Buffer,
    argument: Buffer,
    variable: Buffer,
    value: Buffer,
    arguments: Words,
    environment: Words,
    inherits_environment: bool,
    input: Buffer,
    shares_input: bool,
    shares_output: bool,
    shares_errors: bool,
    deadline: u64,
    output_limit: Option<u64>,
    /// Why the next run cannot start, or 0.
    refused: u8,
    /// A granted directory to run in, or a path to one.
    cwd: u64,
    directory: Buffer,
    passed: [c_int; MAX_PASSED],
    /// What a run left: its exit code and its output.
    code: i64,
    output: Buffer,
    output_at: usize,
    errors: Buffer,
    errors_at: usize,
}

impl Entry {
    const fn new(kind: u8) -> Self {
        Self {
            kind,
            name: Buffer::EMPTY,
            argument: Buffer::EMPTY,
            variable: Buffer::EMPTY,
            value: Buffer::EMPTY,
            arguments: Words::EMPTY,
            environment: Words::EMPTY,
            inherits_environment: false,
            input: Buffer::EMPTY,
            shares_input: false,
            shares_output: false,
            shares_errors: false,
            deadline: 0,
            output_limit: None,
            refused: 0,
            cwd: 0,
            directory: Buffer::EMPTY,
            passed: [-1; MAX_PASSED],
            code: 0,
            output: Buffer::EMPTY,
            output_at: 0,
            errors: Buffer::EMPTY,
            errors_at: 0,
        }
    }
}

/// Every handle's entry. An entry is allocated once and never freed; its place
/// here is empty before it is issued and while `witchy_exec` works on it.
struct Handles {
    entries: [Option<&'static mut Entry>; MAX_HANDLES],
    count: usize,
    rooted: bool,
}

static HANDLES: State<Handles> = State::new(Handles {
    entries: [const { None }; MAX_HANDLES],
    count: 0,
    rooted: false,
});

fn trap() -> ! {
    hardware_trap::trap()
}

fn allocate(kind: u8) -> &'static mut Entry {
    let p = unsafe { malloc(size_of::<Entry>()) }.cast::<Entry>();
    if p.is_null() {
        trap();
    }
    // SAFETY: `p` is a fresh allocation of an `Entry`'s size, aligned for any
    // type, and it is never freed, so the one reference made here may live as
    // long as the process.
    unsafe {
        p.write(Entry::new(kind));
        &mut *p
    }
}

fn issue(entry: &'static mut Entry) -> u64 {
    HANDLES.with(|handles| {
        if handles.count == 0 {
            handles.count = 1;
        }
        if handles.count >= MAX_HANDLES {
            trap();
        }
        handles.entries[handles.count] = Some(entry);
        let result = HANDLE_BASE + handles.count as u64;
        handles.count += 1;
        result
    })
}

fn failed(code: u8) -> u64 {
    let entry = allocate(3);
    entry.code = i64::from(code);
    issue(entry)
}

/// Takes the entry `handle` names out of its place, so that the one reference
/// to it is the caller's until `put` returns it. Nothing `witchy_exec` calls
/// yields to another task or calls back into guest code, so no second call
/// meets the empty place; one that did would trap as for a handle never issued.
fn take(handle: u64) -> (usize, &'static mut Entry) {
    let index = if handle == EXEC {
        if unsafe { witchy_entry_grants & EXEC == 0 } || file_reader::channel() < 0 {
            trap();
        }
        if !HANDLES.with(|handles| handles.rooted) {
            let root = allocate(1);
            HANDLES.with(|handles| {
                handles.entries[0] = Some(root);
                handles.rooted = true;
                if handles.count == 0 {
                    handles.count = 1;
                }
            });
        }
        0
    } else {
        let Some(index) = handle
            .checked_sub(HANDLE_BASE)
            .and_then(|i| usize::try_from(i).ok())
        else {
            trap();
        };
        if index == 0 || index >= HANDLES.with(|handles| handles.count) {
            trap();
        }
        index
    };
    match HANDLES.with(|handles| handles.entries[index].take()) {
        Some(entry) => (index, entry),
        None => trap(),
    }
}

fn put(index: usize, entry: &'static mut Entry) {
    HANDLES.with(|handles| handles.entries[index] = Some(entry));
}

fn close_cwd(entry: &mut Entry) {
    if entry.cwd != 0 {
        witchy_directory(3, entry.cwd, 0);
        entry.cwd = 0;
    }
}

fn reset(entry: &mut Entry) {
    for buffer in [&mut entry.name, &mut entry.argument, &mut entry.variable, &mut entry.value, &mut entry.input, &mut entry.directory] {
        buffer.clear();
    }
    entry.arguments.clear();
    entry.environment.clear();
    close_cwd(entry);
    entry.inherits_environment = false;
    entry.shares_input = false;
    entry.shares_output = false;
    entry.shares_errors = false;
    entry.passed = [-1; MAX_PASSED];
    entry.deadline = 0;
    entry.output_limit = None;
    entry.refused = 0;
}

fn start(entry: &mut Entry) -> Result<u64, u8> {
    if entry.refused != 0 {
        return Err(entry.refused);
    }
    let mut path = [0u8; 8192];
    if entry.name.bytes().is_empty() || entry.name.bytes().contains(&0) {
        return Err(INVALID);
    }
    if !exec_programs::path(entry.name.bytes(), &mut path) {
        return Err(NOT_FOUND);
    }
    let Ok(path) = CStr::from_bytes_until_nul(&path) else {
        return Err(INVALID);
    };
    let mut cwd = -1;
    if entry.cwd != 0 {
        let slots = super::dir_access::SLOTS as u64;
        let source = if matches!(entry.cwd, 1024 | 4096 | 8192) {
            slots as u32
        } else {
            (entry.cwd % slots) as u32
        };
        let writable = entry.cwd == 4096;
        cwd = super::io_state::with(|io| io.directory(source, writable)).unwrap_or(-1);
        close_cwd(entry);
        if cwd < 0 {
            return Err(FAILED);
        }
    }
    if !entry.directory.bytes().is_empty() {
        if entry.directory.bytes().contains(&0) || !entry.directory.append(&[0]) {
            return Err(INVALID);
        }
        cwd = CStr::from_bytes_until_nul(entry.directory.bytes()).map_or(-1, exec_programs::open_directory);
        if cwd < 0 {
            return Err(NOT_FOUND);
        }
    }
    let passed = entry.passed.iter().position(|&fd| fd < 0).unwrap_or(MAX_PASSED);
    let ran = exec_spawn::run(&Command {
        path,
        arguments: &entry.arguments,
        environment: &entry.environment,
        inherits_environment: entry.inherits_environment,
        input: entry.input.bytes(),
        shares_input: entry.shares_input,
        shares_output: entry.shares_output,
        shares_errors: entry.shares_errors,
        cwd,
        passed: &entry.passed[..passed],
        deadline_ms: super::exec_deadline::command_ms(entry.deadline),
        output_limit: entry.output_limit.unwrap_or(u64::MAX),
    });
    if cwd >= 0 {
        close(cwd);
    }
    let capture = ran?;
    let run = allocate(2);
    run.code = capture.code;
    run.output = capture.output;
    run.errors = capture.errors;
    Ok(issue(run))
}

fn path_of_programs(path: &mut [u8; 4097]) -> &[u8] {
    if !super::sys::descriptor_path(exec_programs::descriptor(), path) {
        return &[];
    }
    CStr::from_bytes_until_nul(path).map_or(&[], CStr::to_bytes)
}

fn push(buffer: &mut Buffer, value: u64) {
    if value > 255 || !buffer.append(&[value as u8]) {
        trap();
    }
}

#[unsafe(no_mangle)]
extern "C" fn witchy_exec(op: u64, handle: u64, value: u64) -> u64 {
    let (index, entry) = take(handle);
    let result = operate(op, entry, value);
    put(index, entry);
    result
}

fn operate(op: u64, entry: &mut Entry, value: u64) -> u64 {
    // What each kind of handle answers: 1 an `Exec`, 2 a finished run, 3 a failure.
    if op != 5 && entry.kind != if matches!(op, 6 | 7 | 11) { 2 } else { 1 } {
        trap();
    }
    match op {
        0 => push(&mut entry.name, value),
        1 => {
            // A command of its own, so two being configured at once do not mix.
            entry.name.clear();
            return issue(allocate(1));
        }
        2 => push(&mut entry.argument, value),
        3 => {
            if entry.argument.bytes().contains(&0) {
                entry.refused = INVALID;
            } else if !entry.arguments.push(&[entry.argument.bytes()]) {
                trap();
            }
            entry.argument.clear();
        }
        4 => {
            let result = start(entry);
            reset(entry);
            return result.unwrap_or_else(failed);
        }
        5 => return if entry.kind == 3 { entry.code as u64 } else { 0 },
        6 | 11 => {
            let (buffer, at) = if op == 6 {
                (&entry.output, &mut entry.output_at)
            } else {
                (&entry.errors, &mut entry.errors_at)
            };
            return match buffer.bytes().get(*at) {
                Some(&byte) => {
                    *at += 1;
                    u64::from(byte)
                }
                None => 256,
            };
        }
        7 => return entry.code as u64,
        8 => push(&mut entry.input, value),
        9 if value == 0 => entry.refused = INVALID,
        9 => entry.deadline = value,
        10 => entry.output_limit = Some(value),
        12 => {
            if (1..=5).contains(&value) {
                entry.refused = INVALID;
                return 0;
            }
            witchy_directory(2, value, 0);
            close_cwd(entry);
            entry.cwd = value;
        }
        13 => push(&mut entry.variable, value),
        14 => push(&mut entry.value, value),
        15 => {
            let (name, value) = (entry.variable.bytes(), entry.value.bytes());
            if name.is_empty() || name.contains(&b'=') || name.contains(&0) || value.contains(&0) || entry.environment.sets(name) {
                entry.refused = INVALID;
            } else if !entry.environment.push(&[name, b"=", value]) {
                trap();
            }
            entry.variable.clear();
            entry.value.clear();
        }
        16 => match value {
            1 => entry.shares_input = true,
            2 => (entry.shares_output, entry.shares_errors) = (true, true),
            5 => entry.shares_errors = true,
            3 => entry.inherits_environment = true,
            6 => exec_spawn::private_files(),
            4 if exec_spawn::catch_stop() => {}
            _ => trap(),
        },
        17 => push(&mut entry.directory, value),
        // The directory a plain name is a program of, a byte at a time, then 256.
        19 => {
            let mut path = [0u8; 4097];
            return match path_of_programs(&mut path).get(value as usize) {
                Some(&byte) => u64::from(byte),
                None => 256,
            };
        }
        18 => {
            let number = c_int::try_from(value).unwrap_or(-1);
            match entry.passed.iter_mut().find(|fd| **fd < 0 || **fd == number) {
                Some(place) if (3..1024).contains(&number) && super::sys::descriptor_flags(number) >= 0 => *place = number,
                _ => entry.refused = INVALID,
            }
        }
        _ => trap(),
    }
    0
}

#[cfg(test)]
#[test]
fn guest_handles_run_a_program_by_name() {
    let _grants = super::global::test_grants();
    let executable = std::env::current_exe().unwrap();
    let name = executable.file_name().unwrap().as_encoded_bytes().to_vec();
    assert!(exec_programs::configure(exec_programs::own_directory()));
    let state = super::io_state::Io::new(&[], -1, -1, -1, false, -1, None, false, u64::MAX, 0, -1).unwrap();
    super::io_state::start(state);
    file_reader::bind_channel(super::io_state::GUEST);
    let send = |op, text: &[u8]| {
        for byte in text {
            witchy_exec(op, EXEC, u64::from(*byte));
        }
    };
    send(0, b"not-a-program-here");
    let missing = witchy_exec(4, EXEC, 0);
    assert_eq!(witchy_exec(5, missing, 0), u64::from(NOT_FOUND));
    for arg in [
        b"--exact".as_slice(),
        b"exec_spawn::subprocess_helper",
        b"--nocapture",
    ] {
        send(2, arg);
        witchy_exec(3, EXEC, 0);
    }
    send(0, &name);
    let run = witchy_exec(4, EXEC, 0);
    assert_eq!(witchy_exec(5, run, 0), 0);
    assert_eq!(witchy_exec(7, run, 0), 0);
    let mut output = Vec::new();
    loop {
        let byte = witchy_exec(6, run, 0);
        if byte == 256 {
            break;
        }
        output.push(byte as u8);
    }
    assert!(
        output
            .windows(b"witchy-exec-hello".len())
            .any(|part| part == b"witchy-exec-hello")
    );
    super::io_state::stop();
    exec_programs::clear_test_programs();
}
