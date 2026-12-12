//! The program's granted sockets and directories, opened at launch.

use super::global::{Global, Table};
use super::sys;
use core::ffi::{CStr, c_char, c_int};

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

use super::socket_primitives::{
    witchy_io_accept_stream, witchy_io_bind_listener, witchy_io_dial,
    witchy_io_endpoint_address,
};

use super::endpoint_resolve::witchy_io_resolve_endpoint;
pub(super) use super::endpoint_resolve::{Address, Endpoint};

static OUTPUT_PARENT: Global<c_int> = Global::new(-1);
static OUTPUT_EXCLUSIVE: Global<bool> = Global::new(false);

#[unsafe(no_mangle)]
extern "C" fn witchy_io_output(parent: c_int, exclusive: bool) {
    OUTPUT_PARENT.set(parent);
    OUTPUT_EXCLUSIVE.set(exclusive);
}

/// The endpoint was initialized by the Rust resolver before launch.
fn witchy_io_dial_endpoint(endpoint: &Endpoint) -> c_int {
    for (address, &len) in endpoint
        .addresses
        .iter()
        .zip(&endpoint.lengths)
        .take(endpoint.count as usize)
    {
        // The resolver stores no length past the end of an address.
        let Some(address) = address.0.get(..len as usize) else {
            continue;
        };
        let stream = witchy_io_dial(address);
        if stream >= 0 {
            return stream;
        }
    }
    -1
}

#[path = "local_service.rs"]
pub(super) mod local_service;

/// Opens the launch's grants before entry and writes the bound port on
/// success. Each pointer argument is null, for a grant that is absent,
/// or valid launcher-owned storage: C strings, `program_count` program names,
/// and one directory identity.
pub(super) unsafe fn witchy_net_start(
    endpoints: &[&CStr],
    listen_endpoint: Option<&CStr>,
    dir_path: *const c_char,
    write_dir: *const c_char,
    root_fd: c_int,
    write_root_fd: c_int,
    output_path: *const c_char,
    directory_id: *const super::file_identity::Identity,
    entries: u64,
    data_only: bool,
    bound_port: &mut u16,
    io: &mut c_int,
) -> c_int {
    let mut outbound = [Endpoint::EMPTY; ENDPOINT_CAPACITY];
    if endpoints.len() > outbound.len() {
        return -1;
    }
    for (endpoint, name) in outbound.iter_mut().zip(endpoints) {
        let Some(resolved) = witchy_io_resolve_endpoint(name) else {
            return -1;
        };
        *endpoint = resolved;
    }
    // The length check above keeps this within the array.
    let outbound = &outbound[..endpoints.len()];
    let mut bind_address = Address([0; 128]);
    let bind_length = match listen_endpoint {
        None => 0,
        Some(listen_endpoint) => {
            let size = witchy_io_endpoint_address(listen_endpoint, &mut bind_address.0, true);
            if size == 0 {
                return -1;
            }
            size
        }
    };

    // As in a Rust program that ignores SIGPIPE: a write to a closed
    // stream returns an error instead of stopping the run.
    if !sys::ignore_signal(13) {
        return -1;
    }
    let mut port = 0;
    let listener = if bind_length == 0 {
        -1
    } else {
        let fd = witchy_io_bind_listener(&mut bind_address.0, bind_length, &mut port);
        if fd < 0 {
            return -1;
        }
        fd
    };
    let output_parent = OUTPUT_PARENT.get();
    // SAFETY: the caller passes each path as null or a live C string.
    let [read_path, write_path, output_name] = [dir_path, write_dir, output_path]
        .map(|path| (!path.is_null()).then(|| unsafe { CStr::from_ptr(path) }));
    let Some(roots) = super::dir_access::open_roots(
        read_path,
        write_path,
        root_fd,
        write_root_fd,
        output_name,
        output_parent,
        // SAFETY: the caller passes null or one readable identity.
        unsafe { directory_id.as_ref() },
        data_only,
    ) else {
        if listener >= 0 {
            close(listener);
        }
        return -1;
    };
    let mode = if !data_only {
        0
    } else if roots.write >= 0 {
        2
    } else {
        1
    };
    let Some(state) = super::io_state::Io::new(
        outbound,
        listener,
        roots.read,
        roots.write,
        !dir_path.is_null() && dir_path == write_dir,
        roots.output,
        // The name `open_roots` wrote, which ends before the last byte.
        CStr::from_bytes_until_nul(&roots.name).ok(),
        OUTPUT_EXCLUSIVE.get(),
        entries,
        mode,
        roots.staging,
    ) else {
        return -1;
    };
    let mut ports = [0u16; PORT_CAPACITY];
    let mut used = 0;
    for endpoint in outbound {
        for address in endpoint.addresses.iter().take(endpoint.count as usize) {
            let Some(place) = ports.get_mut(used) else { return -1 };
            *place = u16::from_be_bytes([address.0[2], address.0[3]]);
            used += 1;
        }
    }
    DIAL_PORTS.set((ports, used));
    let held = super::io_state::start(state);
    for (place, fd) in GRANT_DESCRIPTORS.iter().zip(held) {
        place.set(fd);
    }
    *bound_port = port;
    *io = 0;
    super::io_state::GUEST
}

const PORT_CAPACITY: usize = 128;
/// The TCP ports of the granted endpoints, for the sandbox's network rules.
static DIAL_PORTS: Global<([u16; PORT_CAPACITY], usize)> = Global::new(([0; PORT_CAPACITY], 0));

/// The TCP ports the program may dial.
pub(super) fn dial_ports() -> ([u16; PORT_CAPACITY], usize) {
    DIAL_PORTS.get()
}

/// The descriptors the program's grants hold: the sandbox leaves them open.
static GRANT_DESCRIPTORS: [Global<c_int>; 5] = [const { Global::new(-1) }; 5];

/// The listener, read root, write root, output parent and staging directory
/// the program's grants hold, each -1 when absent.
pub(super) fn grant_descriptors() -> [c_int; 5] {
    GRANT_DESCRIPTORS.each_ref().map(Global::get)
}

/// What a stream operation asks.
pub(super) enum Stream<'a> {
    Connect(usize),
    Accept { wait: bool },
    Close,
    Send { bytes: &'a [u8], wait: bool },
    Receive { bytes: &'a mut [u8], wait: bool },
}

/// Run `operation` on the stream in `slot`: a count, zero, or one of the
/// transport's negative results (-1 failure, -2 refused, -3 timed out, -4
/// would block).
pub(super) fn stream_operation(endpoints: &[Endpoint], listener: c_int, slot: &mut c_int, operation: Stream<'_>) -> c_int {
    const EINTR: c_int = 4;
    #[cfg(target_os = "macos")]
    const EAGAIN: c_int = 35;
    #[cfg(target_os = "linux")]
    const EAGAIN: c_int = 11;
    #[cfg(target_os = "macos")]
    const DONTWAIT: c_int = 0x80;
    #[cfg(target_os = "linux")]
    const DONTWAIT: c_int = 0x40;
    #[cfg(target_os = "macos")]
    const NONBLOCK: c_int = 4;
    const IO_ERROR: c_int = -1;
    const REFUSED: c_int = -2;
    let stream = *slot;
    match operation {
        Stream::Connect(endpoint) => {
            if stream >= 0 || endpoint >= endpoints.len() {
                return IO_ERROR;
            }
            *slot = endpoints.get(endpoint).map_or(-1, witchy_io_dial_endpoint);
            if *slot < 0 { REFUSED } else { 0 }
        }
        Stream::Accept { wait } => {
            if stream >= 0 || listener < 0 {
                return IO_ERROR;
            }
            let mut timed_out = false;
            *slot = witchy_io_accept_stream(listener, if wait { 5000 } else { 0 }, &mut timed_out);
            if *slot >= 0 {
                local_service::accepted_connection();
                0
            } else if timed_out {
                -3
            } else {
                REFUSED
            }
        }
        Stream::Close => {
            let closed = stream < 0 || close(stream) == 0;
            *slot = -1;
            if closed { 0 } else { REFUSED }
        }
        Stream::Send { bytes, wait } if bytes.is_empty() => {
            let _ = wait;
            if stream < 0 { IO_ERROR } else { 0 }
        }
        operation => {
            if stream < 0 {
                return IO_ERROR;
            }
            let wait = match &operation {
                Stream::Send { wait, .. } | Stream::Receive { wait, .. } => *wait,
                _ => true,
            };
            // macOS waits in a `MSG_DONTWAIT` send on a blocking socket when some of the
            // bytes fit and the rest do not, for as long as the send timeout: one
            // connection whose peer stopped reading held every other one up. The
            // descriptor is made non-blocking for the length of a `try` transfer.
            #[cfg(target_os = "macos")]
            let restore = if !wait {
                let flags = sys::status_flags(stream);
                (flags >= 0 && sys::set_status_flags(stream, flags | NONBLOCK) >= 0).then_some(flags)
            } else {
                None
            };
            let mut operation = operation;
            let outcome = loop {
                let (result, count) = match &mut operation {
                    Stream::Send { bytes, .. } => {
                        (sys::send(stream, bytes, if wait { 0 } else { DONTWAIT }), bytes.len())
                    }
                    Stream::Receive { bytes, .. } => {
                        let count = bytes.len();
                        (if wait { sys::read(stream, bytes) } else { sys::recv(stream, bytes, DONTWAIT) }, count)
                    }
                    _ => unreachable!(),
                };
                if result >= 0 && result as usize <= count {
                    break result as c_int;
                }
                let error = super::errno::get();
                if result < 0 && error == EINTR {
                    continue;
                }
                break if result < 0 && !wait && error == EAGAIN { -4 } else { REFUSED };
            };
            #[cfg(target_os = "macos")]
            if let Some(flags) = restore {
                sys::set_status_flags(stream, flags);
            }
            outcome
        }
    }
}

/// Closes the in-process channel and drains what the I/O state still holds.
pub(super) fn witchy_io_stop_checked(
    channel: &mut c_int,
    _io: c_int,
    _interrupted: bool,
) -> bool {
    if *channel == super::io_state::GUEST {
        *channel = -1;
        super::io_state::stop();
    }
    true
}

static LAUNCH_CHANNEL: Global<c_int> = Global::new(-1);
static LAUNCH_STATE: Global<c_int> = Global::new(0);

extern "C" fn stop_launched_io() {
    let mut channel = LAUNCH_CHANNEL.get();
    let stopped = witchy_io_stop_checked(&mut channel, LAUNCH_STATE.get(), false);
    LAUNCH_CHANNEL.set(channel);
    if !stopped {
        unsafe extern "C" {
            fn fflush(stream: *mut core::ffi::c_void) -> c_int;
            safe fn _exit(status: c_int) -> !;
        }
        // SAFETY: a null stream asks for every open output stream to be flushed.
        unsafe { fflush(core::ptr::null_mut()) };
        _exit(2)
    }
}

const ENDPOINT_CAPACITY: usize = 16;
// Each is launcher text that lives as long as the process.
static LAUNCH_ENDPOINTS: Table<&'static CStr, ENDPOINT_CAPACITY> = Table::new(c"");

pub(super) fn launch_endpoint(index: usize) -> Option<&'static CStr> {
    LAUNCH_ENDPOINTS.iter().nth(index)
}

/// `text` is null or a C string that lives as long as the process.
pub(super) unsafe fn append_launch_endpoint(text: *const c_char) -> bool {
    if text.is_null() {
        return false;
    }
    // SAFETY: the caller's promise.
    let text: &'static CStr = unsafe { CStr::from_ptr(text) };
    if text.to_bytes().is_empty() {
        return false;
    }
    LAUNCH_ENDPOINTS.push(text)
}

/// The launcher supplies writable, NUL-terminated argv storage. On success
/// each separator is replaced with a NUL and the table borrows that storage.
pub(super) unsafe fn witchy_bind_endpoints(text: *mut c_char) -> bool {
    let mut starts = [0usize; ENDPOINT_CAPACITY];
    let mut count = 0;
    let mut offset = 0;
    // SAFETY: the launcher's promise. Nothing is written while `bytes` is in use.
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    for part in bytes.split(|&byte| byte == b',') {
        if part.is_empty() {
            return false;
        }
        let Some(start) = starts.get_mut(count) else {
            return false;
        };
        *start = offset;
        offset += part.len() + 1;
        count += 1;
    }
    LAUNCH_ENDPOINTS.clear();
    // Every separator is replaced before any part is read as a C string.
    for start in starts.into_iter().take(count) {
        if start != 0 {
            // SAFETY: `start - 1` is the place of a separator found above.
            unsafe { text.add(start - 1).write(0) };
        }
    }
    for start in starts.into_iter().take(count) {
        // SAFETY: `start` is where a part begins, each part now ends in a NUL, and the
        // launcher's storage lives as long as the process.
        LAUNCH_ENDPOINTS.push(unsafe { CStr::from_ptr(text.add(start)) });
    }
    true
}

/// Endpoint and directory arguments are live launcher strings, with null
/// representing an absent grant. The launcher invokes this once before entry.
pub(super) unsafe fn open_launch_grants(
    listener: *const c_char,
    read_dir: *const c_char,
    write_dir: *const c_char,
    root_fd: c_int,
    write_root_fd: c_int,
    output: *const c_char,
    identity: *const super::file_identity::Identity,
    entries: u64,
    data_only: bool,
    stderr: *mut core::ffi::c_void,
) -> c_int {
    unsafe extern "C" {
        fn fputs(text: *const c_char, stream: *mut core::ffi::c_void) -> c_int;
    }
    // SAFETY: the launcher passes null or a C string that lives as long as the process.
    let listener: Option<&'static CStr> =
        (!listener.is_null()).then(|| unsafe { CStr::from_ptr(listener) });
    let mut endpoints = [c""; ENDPOINT_CAPACITY];
    let mut endpoint_count = 0;
    for (slot, name) in endpoints.iter_mut().zip(LAUNCH_ENDPOINTS.iter()) {
        *slot = name;
        endpoint_count += 1;
    }
    let mut port = 0;
    let mut io = 0;
    // SAFETY: the launcher's promise about each pointer is the one `witchy_net_start` asks for.
    let channel = unsafe {
        witchy_net_start(
            &endpoints[..endpoint_count],
            listener,
            read_dir,
            write_dir,
            root_fd,
            write_root_fd,
            output,
            identity,
            entries,
            data_only,
            &mut port,
            &mut io,
        )
    };
    if channel < 0 {
        unsafe {
            fputs(c"native I/O requires valid resolvable endpoint or directory grants\n".as_ptr(), stderr)
        };
        return -1;
    }
    LAUNCH_STATE.set(io);
    LAUNCH_CHANNEL.set(channel);
    if sys::atexit(stop_launched_io) != 0 {
        stop_launched_io();
        return -1;
    }
    super::file_reader::bind_channel(channel);
    // A listener on port 0 has the port the system chose: say which.
    if let Some(text) = listener
        && text.to_bytes().rsplit(|&byte| byte == b':').next()
            .is_some_and(|number| number.iter().all(|&digit| digit == b'0'))
    {
        unsafe extern "C" {
            fn fprintf(stream: *mut core::ffi::c_void, format: *const c_char, ...) -> c_int;
        }
        let mut address = [0; 256];
        if super::net_guest::listener_address(text, port, &mut address[..255]) != 0 {
            unsafe { fprintf(stderr, c"witchy: listening on %s\n".as_ptr(), address.as_ptr()) };
        }
    }
    super::net_guest::configure_network(channel, endpoint_count, listener, port);
    channel
}
