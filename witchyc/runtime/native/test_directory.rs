//! Directory operations in native package tests. Each case has its own process.
//! Only the compiler's test adapter names these symbols. Calls hold the runtime
//! lock, just like the corresponding real directory operations.

#[path = "test_file.rs"]
mod files;

use super::super::{case_time, grant_path, test_status::*};
use super::exit;
use super::{IO, PATH_CAPACITY, Path, Paths, State, trap};

// Above error handles and below every native root and issued handle. Never
// reuse an identity, even after close. A stale handle cannot reach the host.
const FIRST: u64 = 64;
const ROOTS: usize = 4;
const NODES: usize = 16;
const BYTES: usize = 4096;
const FILE: u8 = 1;
const DIRECTORY: u8 = 2;
const INVALID: u64 = 2;
const WRONG_KIND: u64 = 4;
const EXISTS: u64 = 6;

fn name(path: &Path) -> &[u8] {
    &path.bytes[1..1 + path.len]
}

fn valid(path: &Path) -> bool {
    path.len < PATH_CAPACITY - 1 && grant_path::relative_path(name(path), 0)
}

#[derive(Clone, Copy)]
struct Node {
    kind: u8,
    path: Path,
    data: [u8; BYTES],
    len: usize,
}

impl Node {
    const EMPTY: Self = Self { kind: 0, path: Path::EMPTY, data: [0; BYTES], len: 0 };
}

struct Root {
    issued: bool,
    open: bool,
    staged: Paths,
    recent: Paths,
    nodes: [Node; NODES],
    files: files::Files,
    attempts: u64,
    fail_at: u64,
    last: u64,
}

impl Root {
    const EMPTY: Self = Self {
        issued: false,
        open: false,
        staged: Paths::EMPTY,
        recent: Paths::EMPTY,
        nodes: [Node::EMPTY; NODES],
        files: files::Files::EMPTY,
        attempts: 0,
        fail_at: 0,
        last: 0,
    };

    fn find(&self, path: &[u8]) -> Option<usize> {
        self.nodes.iter().position(|node| node.kind != 0 && name(&node.path) == path)
    }

    fn add(&mut self, path: &[u8], kind: u8) -> &mut Node {
        let Some(node) = self.nodes.iter_mut().find(|node| node.kind == 0) else { exit(TEST_LIMIT) };
        node.kind = kind;
        node.len = 0;
        node.path.len = path.len();
        node.path.bytes[1..1 + path.len()].copy_from_slice(path);
        node
    }

    fn seed(&mut self, data: &[u8]) {
        let path = self.staged.path;
        self.staged.path.len = 0;
        if data.len() > BYTES {
            exit(TEST_LIMIT);
        }
        if !valid(&path) || self.find(name(&path)).is_some() {
            exit(BAD_SEED)
        }
        let bytes = name(&path);
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == b'/' {
                match self.find(&bytes[..i]) {
                    Some(at) if self.nodes[at].kind == DIRECTORY => (),
                    Some(_) => exit(BAD_SEED),
                    None => {
                        self.add(&bytes[..i], DIRECTORY);
                    }
                }
            }
        }
        let node = self.add(bytes, FILE);
        node.data[..data.len()].copy_from_slice(data);
        node.len = data.len();
    }

    fn parent_exists(&self, path: &[u8]) -> bool {
        let Some(slash) = path.iter().rposition(|&byte| byte == b'/') else { return true };
        self.find(&path[..slash]).is_some_and(|at| self.nodes[at].kind == DIRECTORY)
    }

    fn rename(&mut self, from: &[u8], to: &Path, exclusive: bool) -> u64 {
        if self.attempts == self.fail_at {
            case_time::used_fault();
            self.fail_at = 0;
            return IO;
        }
        let Some(source) = self.find(from) else { return 1 };
        if self.nodes[source].kind != FILE {
            exit(UNSUPPORTED_IO)
        }
        if !self.parent_exists(name(to)) {
            return 1;
        }
        if let Some(dest) = self.find(name(to)) {
            if exclusive {
                return EXISTS;
            }
            if dest == source {
                return 0;
            }
            if self.nodes[dest].kind != FILE {
                return WRONG_KIND;
            }
            self.nodes[dest].kind = 0;
        }
        self.nodes[source].path = *to;
        0
    }

    fn operation(&mut self, op: u64, value: u64) -> u64 {
        match op {
            0 => self.staged.path.push(u8::try_from(value).unwrap_or_else(|_| trap())),
            1 | 8 | 9 | 11 | 16 => return self.open_file(op),
            2 => (),
            3 => {
                if self.fail_at != 0 {
                    exit(UNUSED_FAULT);
                }
                self.open = false;
            }
            12 => {
                self.staged.from = self.staged.path;
                self.staged.path.len = 0;
            }
            13 | 18 => {
                let paths = self.staged;
                self.staged.from.len = 0;
                self.staged.path.len = 0;
                if !valid(&paths.from) || !valid(&paths.path) {
                    return INVALID;
                }
                self.attempts += 1;
                self.recent = paths;
                self.last = self.rename(name(&paths.from), &paths.path, op == 18);
                return self.last;
            }
            23 => {
                if self.fail_at != 0 || value <= self.attempts {
                    exit(BAD_SCRIPT)
                }
                case_time::expect_fault();
                self.fail_at = value;
            }
            24 => return self.attempts,
            25 => return self.last,
            26 => {
                let paths = self.staged;
                self.staged.from.len = 0;
                self.staged.path.len = 0;
                return u64::from(
                    self.attempts != 0
                        && name(&paths.from) == name(&self.recent.from)
                        && name(&paths.path) == name(&self.recent.path),
                );
            }
            4 | 7 | 10 | 17 => {
                let path = self.staged.path;
                self.staged.path.len = 0;
                if !valid(&path) {
                    return if op == 4 { 0 } else { INVALID };
                }
                let bytes = name(&path);
                let at = self.find(bytes);
                if op == 4 {
                    return at.map_or(0, |i| self.nodes[i].kind as u64);
                }
                if op == 7 {
                    if at.is_some() {
                        return EXISTS;
                    }
                    if !self.parent_exists(bytes) {
                        return 1;
                    }
                    self.add(bytes, DIRECTORY);
                    return 0;
                }
                let Some(at) = at else { return 1 };
                if (self.nodes[at].kind == FILE) != (op == 10) {
                    return WRONG_KIND;
                }
                if op == 17
                    && self.nodes.iter().any(|node| {
                        node.kind != 0
                            && name(&node.path)
                                .strip_prefix(bytes)
                                .is_some_and(|suffix| suffix.starts_with(b"/"))
                    })
                {
                    return IO;
                }
                self.nodes[at].kind = 0;
            }
            _ => exit(UNSUPPORTED_IO),
        }
        0
    }

    fn read(&mut self, output: &mut [u8]) -> u64 {
        let path = self.staged.path;
        self.staged.path.len = 0;
        if !valid(&path) {
            return INVALID;
        }
        let Some(at) = self.find(name(&path)) else { return 1 };
        let node = &self.nodes[at];
        if node.kind != FILE {
            return WRONG_KIND;
        }
        if node.len > output.len() {
            return IO;
        }
        output[..node.len].copy_from_slice(&node.data[..node.len]);
        node.len as u64 + 8
    }
}

static TABLE: State<[Root; ROOTS]> = State::new([const { Root::EMPTY }; ROOTS]);

fn virtual_root(handle: u64) -> bool {
    (FIRST..FIRST + ROOTS as u64).contains(&handle)
}

fn with_root<T>(handle: u64, operation: impl FnOnce(&mut Root) -> T) -> T {
    TABLE.with(|roots| {
        let Some(root) = roots.get_mut(handle.wrapping_sub(FIRST) as usize) else { trap() };
        if !root.open {
            exit(CLOSED_HANDLE);
        }
        operation(root)
    })
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_directory(op: u64, handle: u64, value: u64) -> u64 {
    if op == 22 {
        if handle != 0 || !case_time::admitted() {
            trap();
        }
        return TABLE.with(|roots| {
            let Some(i) = roots.iter().position(|root| !root.issued) else { exit(TEST_LIMIT) };
            roots[i].issued = true;
            roots[i].open = true;
            roots[i].files.bind(i);
            FIRST + i as u64
        });
    }
    if virtual_root(handle) && op == 27 {
        // `Dir.confine`: a test's directory takes no user paths.
        4
    } else if virtual_root(handle) {
        with_root(handle, |root| root.operation(op, value))
    } else {
        super::witchy_directory(op, handle, value)
    }
}

// SAFETY: callers pass a checked, borrowed slice and do not retain its address.
unsafe fn input<'a>(address: u64, count: usize) -> &'a [u8] {
    if count == 0 {
        return &[];
    }
    if address == 0 || count > isize::MAX as usize {
        trap();
    }
    unsafe { core::slice::from_raw_parts(address as *const u8, count) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_directory_path(handle: u64, address: u64, count: usize) {
    if !virtual_root(handle) {
        return unsafe { super::witchy_directory_path(handle, address, count) };
    }
    let bytes = unsafe { input(address, count) };
    with_root(handle, |root| {
        for &byte in bytes {
            root.staged.path.push(byte);
        }
    });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_seed(handle: u64, address: u64, count: usize) {
    let bytes = unsafe { input(address, count) };
    with_root(handle, |root| root.seed(bytes));
}

// SAFETY: the emitter passes a uniquely borrowed byte slice for this call only.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_directory_read_small(handle: u64, address: u64, count: usize) -> u64 {
    if !virtual_root(handle) {
        return unsafe { super::witchy_directory_read_small(handle, address, count) };
    }
    with_root(handle, |root| root.read(unsafe { output(address, count) }))
}

// SAFETY: callers pass a uniquely borrowed, writable slice for the callback.
unsafe fn output<'a>(address: u64, count: usize) -> &'a mut [u8] {
    if count == 0 {
        &mut [][..]
    } else if address == 0 || count > isize::MAX as usize {
        trap()
    } else {
        unsafe { core::slice::from_raw_parts_mut(address as *mut u8, count) }
    }
}
