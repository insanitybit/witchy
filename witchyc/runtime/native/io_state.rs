//! The program's file, directory, network and Exec state, used by direct
//! calls on the program's own thread. Each operation borrows the program's
//! buffers: nothing is framed, queued or copied through a channel.

use super::dir_access::{self, Bases, IO_ERROR, Open, Output, RootOutput, Slots, Staged};
use super::net_access::{Endpoint, Stream, stream_operation};
use super::exec_spawn::{witchy_exec_request, witchy_exec_set_cwd};
use super::global::State;
use core::ffi::{CStr, c_int};

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

/// Output and stream slots (`file_writer.rs`, `net_guest.rs`); `SLOTS` names the root output.
const SLOTS: usize = 16;
/// Directory and file slots; this as a source names a root.
const DIRECTORY_SLOTS: usize = dir_access::SLOTS;
const CHUNK: usize = 16384;

/// The program's open grants and handles.
pub(super) struct Io {
    endpoints: [Endpoint; 16],
    endpoint_count: usize,
    listener: c_int,
    root: c_int,
    write_root: c_int,
    combined: bool,
    output: c_int,
    /// The root output's name, ending at a NUL, or empty for none.
    output_name: [u8; 256],
    has_output_name: bool,
    output_exclusive: bool,
    entries: u64,
    mode: u32,
    staging: c_int,
    outputs: [Output; SLOTS],
    root_staged: Staged,
    slots: Slots,
    streams: [c_int; SLOTS],
    scratch: [u8; CHUNK],
}

static IO: State<Option<Io>> = State::new(None);

/// The program's handle on its I/O state, where a descriptor for a channel
/// to another process once was. It lies above any descriptor the process
/// can open.
pub(super) const GUEST: c_int = 0x3fff_fff0;

/// Hold `io` for the rest of the run. The descriptors it holds, for the
/// sandbox to keep open.
pub(super) fn start(io: Io) -> [c_int; 5] {
    let descriptors = io.descriptors();
    IO.with(|held| *held = Some(io));
    descriptors
}

/// Run `f` on the program's I/O state, or `None` when there is none.
pub(super) fn with<R>(f: impl FnOnce(&mut Io) -> R) -> Option<R> {
    IO.with(|io| io.as_mut().map(f))
}

/// Close what the program's I/O state holds.
pub(super) fn stop() {
    IO.with(|io| {
        if let Some(io) = io.as_mut() {
            io.finish();
        }
        *io = None;
    });
}

impl Io {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        endpoints: &[Endpoint],
        listener: c_int,
        root: c_int,
        write_root: c_int,
        combined: bool,
        output: c_int,
        output_name: Option<&CStr>,
        output_exclusive: bool,
        entries: u64,
        mode: u32,
        staging: c_int,
    ) -> Option<Self> {
        let mut stored = [Endpoint::EMPTY; 16];
        stored.get_mut(..endpoints.len())?.copy_from_slice(endpoints);
        let mut name = [0u8; 256];
        if let Some(text) = output_name {
            name.get_mut(..text.to_bytes().len())?.copy_from_slice(text.to_bytes());
        }
        Some(Self {
            endpoints: stored,
            endpoint_count: endpoints.len(),
            listener,
            root,
            write_root,
            combined,
            output,
            output_name: name,
            has_output_name: output_name.is_some(),
            output_exclusive,
            entries,
            mode,
            staging,
            outputs: [const { Output::EMPTY }; SLOTS],
            root_staged: Staged::EMPTY,
            slots: Slots::EMPTY,
            streams: [-1; SLOTS],
            scratch: [0; CHUNK],
        })
    }

    /// The descriptors the state holds, for the sandbox to keep open.
    pub(super) fn descriptors(&self) -> [c_int; 5] {
        [self.listener, self.root, self.write_root, self.output, self.staging]
    }

    fn bases(&self) -> Bases {
        Bases { root: self.root, write_root: self.write_root, combined: self.combined, mode: self.mode }
    }

    // Copy only the requested endpoint and descriptor. A blocking operation
    // cannot retain a reference into IO after releasing the runtime lock.
    pub(super) fn stream_fd(&self, slot: u32) -> Option<c_int> {
        self.streams.get(slot as usize).copied()
    }

    pub(super) fn endpoint(&self, index: u32) -> Option<Endpoint> {
        self.endpoints[..self.endpoint_count].get(index as usize).copied()
    }

    pub(super) fn sockets(&self) -> (c_int, [c_int; SLOTS]) {
        (self.listener, self.streams)
    }

    pub(super) fn install_stream(&mut self, slot: u32, fd: c_int) {
        let saved = &mut self.streams[slot as usize];
        assert!(*saved < 0 && fd >= 0);
        *saved = fd;
    }

    /// A stream operation on `slot`; see `stream_operation`.
    pub(super) fn stream(&mut self, slot: u32, operation: Stream<'_>) -> c_int {
        let Some(stream) = self.streams.get_mut(slot as usize) else {
            return IO_ERROR;
        };
        stream_operation(&self.endpoints[..self.endpoint_count], self.listener, stream, operation)
    }

    /// Which streams and the listener are ready; see `witchy_io_readiness`.
    pub(super) fn poll(&mut self, entries: &mut [u8; 17], timeout: u32) -> c_int {
        if timeout > 5000
            || !super::socket_primitives::witchy_io_readiness(self.listener, &self.streams, entries, timeout as i32)
        {
            return IO_ERROR;
        }
        0
    }

    /// Open a file or directory at `path` into `slot`.
    pub(super) fn open(&mut self, slot: u32, open: Open, path: &[u8]) -> c_int {
        let bases = self.bases();
        self.slots.open(slot as usize, open, path, &bases, &mut self.scratch)
    }

    /// What `path` names: 0 nothing, 1 a file, 2 a directory.
    pub(super) fn probe(&mut self, path: &[u8]) -> c_int {
        let bases = self.bases();
        self.slots.probe(path, &bases, &mut self.scratch)
    }

    /// Read the whole file at `path` into `slot`.
    pub(super) fn snapshot(&mut self, slot: u32, path: &[u8]) -> Result<u64, c_int> {
        let bases = self.bases();
        self.slots.snapshot(slot as usize, path, &bases, &mut self.scratch)
    }

    /// The descriptor of the regular file open in `slot`, if that is what it holds.
    pub(super) fn file_descriptor(&self, slot: u32) -> Option<c_int> {
        self.slots.file_descriptor(slot as usize)
    }

    /// Where an open of `open` from `source` starts, and the launch's name mode.
    pub(super) fn base_for(&self, open: Open, source: u8) -> (c_int, u32) {
        (self.slots.base(open, source, &self.bases()), self.mode)
    }

    pub(super) fn put_stream(&mut self, slot: usize, stream: dir_access::EntryStream, opening: bool) -> bool {
        self.slots.put_stream(slot, stream, opening)
    }

    pub(super) fn take_stream(&self, slot: usize) -> Option<dir_access::EntryStream> {
        self.slots.take_stream(slot)
    }

    /// Install a directory or listing made without the lock into the free `slot`.
    pub(super) fn install(&mut self, slot: u32, made: Result<(c_int, u32), dir_access::Listing>) -> bool {
        match made {
            Ok((fd, kind)) => self.slots.install(slot as usize, fd, kind),
            Err(listing) => self.slots.install_listing(slot as usize, listing),
        }
    }

    /// Where an open of a file to read from `source` starts, and the launch's name mode.
    pub(super) fn read_base(&self, source: u8) -> (c_int, u32) {
        (self.slots.base(super::dir_access::Open::Snapshot, source, &self.bases()), self.mode)
    }

    /// Position the file in `slot` (`File<Read>.raw_seek`): its size, or None.
    pub(super) fn seek(&mut self, slot: u32, offset: u64) -> Option<u64> {
        self.slots.seek(slot as usize, offset)
    }

    /// List the directory `source` into `slot`.
    pub(super) fn list(&mut self, slot: u32, source: u8, plain: bool) -> c_int {
        self.slots.list(slot as usize, usize::from(source), self.root, self.mode, plain)
    }

    pub(super) fn read(&mut self, slot: u32, out: &mut [u8]) -> c_int {
        self.slots.read(slot as usize, out)
    }

    pub(super) fn close_slot(&mut self, slot: u32) -> c_int {
        self.slots.close(slot as usize)
    }

    /// The directory a path's source byte names, for a change: the write
    /// root or a writable directory slot.
    fn writable(&self, source: u32) -> c_int {
        let slot = source as usize;
        if slot == DIRECTORY_SLOTS {
            self.write_root
        } else if self.slots.kinds.get(slot).is_some_and(|kind| kind & 4 != 0) {
            self.slots.files.get(slot).copied().unwrap_or(-1)
        } else {
            -1
        }
    }

    /// Make a directory, remove a file or remove an empty directory at
    /// `path` under `source`: a code from 0 to 6.
    pub(super) fn change(&mut self, source: u32, path: &[u8], change: dir_access::DirectoryChange) -> c_int {
        let writable = self.writable(source);
        let count = path.len();
        if writable < 0 || count == 0 || count >= CHUNK {
            return 5;
        }
        self.scratch[..count].copy_from_slice(path);
        c_int::from(dir_access::witchy_io_modify_directory(
            writable,
            &mut self.scratch,
            count,
            self.mode,
            change,
            &mut self.entries,
        ))
    }

    /// Rename `from` to `to` under `source`: a code from 0 to 6.
    pub(super) fn rename(&mut self, source: u32, from: &[u8], to: &[u8], exclusive: bool) -> c_int {
        let writable = self.writable(source);
        let total = from.len() + to.len() + 2;
        if writable < 0 {
            return 5;
        }
        if from.is_empty() || to.is_empty() || total >= CHUNK {
            return 2;
        }
        self.scratch[..2].copy_from_slice(&(from.len() as u16).to_be_bytes());
        self.scratch[2..2 + from.len()].copy_from_slice(from);
        self.scratch[2 + from.len()..total].copy_from_slice(to);
        c_int::from(dir_access::witchy_io_rename_rooted(
            writable,
            &mut self.scratch,
            total,
            self.mode,
            exclusive,
        ))
    }

    /// Open the parent of an output at `path` into `slot`.
    pub(super) fn output_open(&mut self, slot: u32, path: &[u8], exclusive: bool, append: bool) -> c_int {
        let operation = if append {
            22
        } else if exclusive {
            20
        } else {
            18
        };
        dir_access::output_open(
            operation,
            slot as usize,
            path,
            &mut self.scratch,
            &mut self.outputs,
            self.write_root,
            &self.slots.files,
            &self.slots.kinds,
            self.mode,
        )
    }

    fn root_output(&mut self) -> (RootOutput<'_>, &mut [Output; SLOTS], &mut [u8; CHUNK]) {
        let name = if self.has_output_name {
            CStr::from_bytes_until_nul(&self.output_name).ok()
        } else {
            None
        };
        let root = RootOutput {
            parent: &mut self.output,
            name,
            exclusive: self.output_exclusive,
            staged: &mut self.root_staged,
        };
        (root, &mut self.outputs, &mut self.scratch)
    }

    /// Write `bytes` to the output in `slot` (16 the root output).
    pub(super) fn output_write(&mut self, slot: u32, bytes: &[u8]) -> c_int {
        let staging = self.staging;
        let (root, outputs, _) = self.root_output();
        dir_access::output_write(slot as usize, bytes, outputs, root, staging)
    }

    /// Publish what was written to the output in `slot` (16 the root
    /// output), or drop it.
    pub(super) fn output_finish(&mut self, slot: u32, commit: bool) -> c_int {
        let staging = self.staging;
        let (root, outputs, scratch) = self.root_output();
        dir_access::output_finish(slot as usize, commit, scratch, outputs, root, staging)
    }

    /// Close the read root, or the write root when `writable`.
    pub(super) fn close_root(&mut self, writable: bool) -> c_int {
        let directory = if writable { &mut self.write_root } else { &mut self.root };
        if *directory < 0 {
            return IO_ERROR;
        }
        let result = close(*directory);
        *directory = -1;
        if result == 0 { 0 } else { -2 }
    }

    /// A new descriptor of a directory the program holds, the root or a directory slot, or -1.
    pub(super) fn directory(&self, source: u32, writable: bool) -> c_int {
        let slot = source as usize;
        let base = if slot == DIRECTORY_SLOTS {
            if writable { self.write_root } else { self.root }
        } else if self.slots.kinds.get(slot).is_some_and(|kind| matches!(kind, 2 | 4 | 6)) {
            self.slots.files.get(slot).copied().unwrap_or(-1)
        } else {
            -1
        };
        if base >= 0 {
            super::sys::duplicate_close_on_exec(base, 3)
        } else {
            -1
        }
    }

    /// Set the next Exec command's directory: the root, or a directory slot.
    pub(super) fn exec_cwd(&mut self, source: u32, writable: bool) -> c_int {
        let taken = self.directory(source, writable);
        if taken < 0 || !witchy_exec_set_cwd(taken) {
            return IO_ERROR;
        }
        0
    }

    /// Add `bytes` to the next Exec command's arguments (27), input (30) or
    /// environment (31).
    pub(super) fn exec_append(&mut self, operation: u8, bytes: &[u8]) -> c_int {
        let Some(place) = self.scratch.get_mut(..bytes.len()) else {
            return IO_ERROR;
        };
        place.copy_from_slice(bytes);
        match witchy_exec_request(-1, operation, &mut self.scratch, bytes.len()) {
            Some(_) => 0,
            None => IO_ERROR,
        }
    }

    /// Run the Exec command described by the 11-byte `request`, and write
    /// the 11-byte answer over it.
    pub(super) fn exec_run(&mut self, request: &mut [u8; 11]) -> bool {
        self.scratch[..11].copy_from_slice(request);
        if witchy_exec_request(-1, 28, &mut self.scratch, 11) != Some(11) {
            return false;
        }
        request.copy_from_slice(&self.scratch[..11]);
        true
    }

    /// Close what the state holds.
    fn finish(&mut self) {
        for slot in 0..SLOTS {
            if self.outputs[slot].parent >= 0 {
                self.output_finish(slot as u32, false);
            }
        }
        if self.output >= 0 && self.root_staged.held() {
            self.output_finish(SLOTS as u32, false);
        }
        self.slots.close_all();
        for fd in self
            .streams
            .iter_mut()
            .chain([&mut self.root, &mut self.write_root, &mut self.output, &mut self.listener])
        {
            if *fd >= 0 {
                close(*fd);
                *fd = -1;
            }
        }
    }
}

/// Fill `out` from the last Exec command's captured output.
pub(super) fn exec_output(out: &mut [u8]) -> c_int {
    match witchy_exec_request(-1, 29, out, 0) {
        Some(count) => count as c_int,
        None => IO_ERROR,
    }
}
