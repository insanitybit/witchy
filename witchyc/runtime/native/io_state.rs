//! The program's file, directory, network and Exec state, used by direct
//! calls on the program's own thread. Each operation borrows the program's
//! buffers: nothing is framed, queued or copied through a channel.

use super::dir_access::{self, Bases, IO_ERROR, Open, Output, Slots, Staged};
use super::net_access::Endpoint;
use super::exec_spawn::{witchy_exec_request, witchy_exec_set_cwd};
use super::global::State;
use core::ffi::{CStr, c_int};

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

/// Output slots (`file_writer.rs`); `SLOTS` names the root output.
pub(super) const SLOTS: usize = 16;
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
    mode: u32,
    staging: c_int,
    outputs: [Output; SLOTS + 1],
    slots: Slots,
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
        _entries: u64,
        mode: u32,
        staging: c_int,
    ) -> Option<Self> {
        let mut stored = [Endpoint::EMPTY; 16];
        stored.get_mut(..endpoints.len())?.copy_from_slice(endpoints);
        let mut name = [0u8; 256];
        if let Some(text) = output_name {
            name.get_mut(..text.to_bytes().len())?.copy_from_slice(text.to_bytes());
        }
        let mut outputs = [const { Output::EMPTY }; SLOTS + 1];
        outputs[SLOTS] = Output {
            parent: output,
            name,
            mode: if dir_access::root_output_is_link() { 3 } else { u32::from(output_exclusive) },
            staged: Staged::EMPTY,
        };
        Some(Self {
            endpoints: stored,
            endpoint_count: endpoints.len(),
            listener,
            root,
            write_root,
            combined,
            mode,
            staging,
            outputs,
            slots: Slots::EMPTY,
            scratch: [0; CHUNK],
        })
    }

    /// The descriptors the state holds, for the sandbox to keep open.
    pub(super) fn descriptors(&self) -> [c_int; 5] {
        [self.listener, self.root, self.write_root, self.outputs[SLOTS].parent, self.staging]
    }

    fn bases(&self) -> Bases {
        Bases { root: self.root, write_root: self.write_root, combined: self.combined }
    }

    // Copy only the requested endpoint and descriptor. A blocking operation
    // cannot retain a reference into IO after releasing the runtime lock.
    pub(super) fn listener(&self) -> c_int {
        self.listener
    }

    pub(super) fn endpoint(&self, index: u32) -> Option<Endpoint> {
        self.endpoints[..self.endpoint_count].get(index as usize).copied()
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

    /// Install a file, directory or listing made without the lock into the free `slot`.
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

    pub(super) fn write_base(&self, source: u32) -> (c_int, u32) {
        (self.writable(source), self.mode)
    }

    /// File handles are affine. Move the staged state, leaving the guest slot reserved.
    pub(super) fn take_output(&mut self, slot: usize) -> Option<(Output, c_int)> {
        let output = self.outputs.get_mut(slot)?;
        let staging = if slot == SLOTS { -1 } else { self.staging };
        Some((core::mem::replace(output, Output::EMPTY), staging))
    }

    pub(super) fn put_output(&mut self, slot: usize, output: Output) {
        self.outputs[slot] = output;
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
        for (slot, output) in self.outputs.iter_mut().enumerate() {
            let root = slot == SLOTS;
            if output.parent >= 0 {
                dir_access::output_finish(output, false, root, if root { -1 } else { self.staging });
            }
        }
        self.slots.close_all();
        for fd in [&mut self.root, &mut self.write_root, &mut self.listener] {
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
