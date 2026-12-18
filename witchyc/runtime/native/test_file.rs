//! Staged writes and independent readers for a virtual directory. Every
//! publication replaces a whole file. An earlier open keeps its old bytes.
use super::super::super::{file_reader, file_writer, test_status::*};
use super::{BYTES, EXISTS, FILE, Node, ROOTS, Root, TABLE, WRONG_KIND, exit, input, name, output, valid};

// Below the first directory grant, above the launch snapshot (256). Each
// root has a disjoint interval of identities and may recycle storage only.
const FIRST: u64 = 384;
const LIMIT: u64 = 128;
const OPEN: usize = 8;
const _: () = assert!(FIRST + LIMIT * ROOTS as u64 <= super::super::READ_ROOT);

#[derive(Clone, Copy)]
struct File {
    token: u64,
    mode: u64,
    cursor: usize,
    node: Node,
}

impl File {
    const EMPTY: Self = Self { token: 0, mode: 0, cursor: 0, node: Node::EMPTY };

    fn read(&mut self, bytes: &mut [u8]) -> u64 {
        let n = bytes.len().min(self.node.len - self.cursor);
        bytes[..n].copy_from_slice(&self.node.data[self.cursor..self.cursor + n]);
        self.cursor += n;
        n as u64
    }
}

pub(super) struct Files {
    next: u64,
    end: u64,
    slots: [File; OPEN],
}

impl Files {
    pub(super) const EMPTY: Self = Self { next: 0, end: 0, slots: [File::EMPTY; OPEN] };

    pub(super) fn bind(&mut self, root: usize) {
        self.next = FIRST + root as u64 * LIMIT;
        self.end = self.next + LIMIT;
    }

    fn locate(&self, token: u64, read: bool) -> usize {
        let Some(index) = self.slots.iter().position(|f| f.token == token) else { exit(CLOSED_HANDLE) };
        if matches!(self.slots[index].mode, 1 | 16) != read {
            exit(CLOSED_HANDLE);
        }
        index
    }
}

impl Root {
    pub(super) fn open_file(&mut self, op: u64) -> u64 {
        let path = self.staged.path;
        self.staged.path.len = 0;
        if !valid(&path) {
            return super::INVALID;
        }
        let existing = if matches!(op, 1 | 16) {
            let Some(at) = self.find(name(&path)) else { return 1 };
            if self.nodes[at].kind != FILE {
                return WRONG_KIND;
            }
            Some(at)
        } else {
            if !self.parent_exists(name(&path)) {
                return 1;
            }
            None
        };
        let Some(file) = self.files.slots.iter_mut().find(|f| f.token == 0) else { exit(TEST_LIMIT) };
        if self.files.next == self.files.end {
            exit(TEST_LIMIT);
        }
        file.token = self.files.next;
        self.files.next += 1;
        file.mode = op;
        file.cursor = 0;
        if let Some(at) = existing {
            file.node = self.nodes[at];
        } else {
            file.node.path = path;
            file.node.len = 0;
        }
        file.token
    }

    fn finish(&mut self, slot: usize) -> u64 {
        let file = &mut self.files.slots[slot];
        file.token = 0;
        let mode = file.mode;
        let path = file.node.path;
        let bytes = name(&path);
        if !self.parent_exists(bytes) {
            return 1;
        }
        let node = match self.find(bytes) {
            Some(_) if mode == 9 => return EXISTS,
            Some(i) if self.nodes[i].kind != FILE => return WRONG_KIND,
            Some(i) => i,
            None => {
                let Some(i) = self.nodes.iter().position(|n| n.kind == 0) else { exit(TEST_LIMIT) };
                self.nodes[i].kind = FILE;
                self.nodes[i].path = path;
                self.nodes[i].len = 0;
                i
            }
        };
        // Append observes the destination at finish, including a write
        // that finished between this handle's open and its publication.
        let dest = &mut self.nodes[node];
        let start = if mode == 11 { dest.len } else { 0 };
        let src = &self.files.slots[slot].node;
        if start + src.len > BYTES {
            exit(TEST_LIMIT);
        }
        dest.data[start..start + src.len].copy_from_slice(&src.data[..src.len]);
        dest.len = start + src.len;
        0
    }
}

fn root_index(token: u64) -> Option<usize> {
    let at = token.wrapping_sub(FIRST) / LIMIT;
    (at < ROOTS as u64).then_some(at as usize)
}

fn reader(token: u64, f: impl FnOnce(&mut File) -> u64, real: impl FnOnce() -> u64) -> u64 {
    let Some(root) = root_index(token) else { return real() };
    TABLE.with(|roots| {
        let files = &mut roots[root].files;
        let at = files.locate(token, true);
        f(&mut files.slots[at])
    })
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_file_status(token: u64) -> u64 {
    reader(token, |_| 0, || file_reader::witchy_file_status(token))
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_file_close(token: u64) -> u64 {
    reader(
        token,
        |file| {
            file.token = 0;
            0
        },
        || file_reader::witchy_file_close(token),
    )
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_file_snapshot_remaining(token: u64) -> u64 {
    reader(
        token,
        |file| {
            if file.mode != 16 {
                exit(UNSUPPORTED_IO);
            }
            (file.node.len - file.cursor) as u64
        },
        || file_reader::witchy_file_snapshot_remaining(token),
    )
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_file_seek(token: u64, offset: u64) -> u64 {
    reader(
        token,
        |file| {
            if file.mode == 16 || offset > i64::MAX as u64 {
                return 0;
            }
            file.cursor = (offset as usize).min(file.node.len);
            file.node.len as u64 + 1
        },
        || file_reader::witchy_file_seek(token, offset),
    )
}

#[unsafe(no_mangle)]
extern "C" fn witchy_test_io_file_byte(token: u64) -> u64 {
    reader(
        token,
        |file| {
            let mut byte = [0];
            if file.read(&mut byte) == 0 { 256 } else { u64::from(byte[0]) }
        },
        || file_reader::witchy_file_byte(token),
    )
}

// SAFETY: the emitter lends a writable slice only for this call. Exactly
// one of these callbacks runs. Neither keeps the address.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_file_read(token: u64, address: u64, count: u64) -> u64 {
    reader(
        token,
        |file| file.read(unsafe { output(address, count as usize) }),
        || unsafe { file_reader::witchy_file_read(token, address, count) },
    )
}

// SAFETY: a bulk write borrows the input slice for this call only.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_test_io_write_file(op: u64, token: u64, value: u64, count: u64) -> u64 {
    let Some(root) = root_index(token) else {
        return unsafe { file_writer::witchy_write_file(op, token, value, count) };
    };
    TABLE.with(|roots| {
        let root = &mut roots[root];
        let at = root.files.locate(token, false);
        let file = &mut root.files.slots[at];
        match op {
            0 => 0,
            1 | 2 => {
                let byte = [value as u8];
                let bytes = if op == 1 { &byte[..] } else { unsafe { input(value, count as usize) } };
                let start = file.node.len;
                if bytes.len() > BYTES - start {
                    exit(TEST_LIMIT);
                }
                file.node.data[start..start + bytes.len()].copy_from_slice(bytes);
                file.node.len += bytes.len();
                if op == 1 { 0 } else { count }
            }
            3 => root.finish(at),
            4 => {
                file.token = 0;
                0
            }
            _ => exit(UNSUPPORTED_IO),
        }
    })
}
