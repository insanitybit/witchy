//! Bind the database before dropping guest authority, then hand it to the
//! one-shot broker. The guest gets only the other end of the private socket.

use super::{
    broker_socket::close_inherited,
    deadline,
    launch_plan::{Launch, Record, opening::{witchy_launch_open, witchy_launch_open_parent}},
    sqlite_broker::ReservedPublish,
    sqlite_guest,
    sys::Stream,
    witchy_run_guest,
};
use core::ffi::{CStr, c_char, c_int};
use std::{
    borrow::ToOwned,
    ffi::CString,
    fs::File,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd, IntoRawFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    time::{Duration, Instant},
    vec::Vec,
};
use witchy_sqlite_scope::{Grant, MAX_REPLY_BYTES, Rights};

const MAX_ARTIFACT_BYTES: usize = 2 << 20;

pub(super) struct Publication {
    pub(super) parent: File,
    pub(super) name: CString,
    stage: CString,
    receipt: Vec<u8>,
    artifact: usize,
}

impl Publication {
    pub(super) fn read(source: File, parent: File, name: CString) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        unsafe extern "C" { safe fn geteuid() -> u32; }

        const HEADER: usize = size_of::<u32>();
        const LIMIT: usize = HEADER + MAX_REPLY_BYTES - 1 + MAX_ARTIFACT_BYTES;
        let info = source.metadata().ok()?;
        if !info.is_file() || info.nlink() != 1 || info.uid() != geteuid() || info.mode() & 0o077 != 0
            || !super::broker_socket::directory_lock::without_access_acl(source.as_raw_fd()) {
            return None;
        }
        let mut receipt = Vec::new();
        source.take((LIMIT + 1) as u64).read_to_end(&mut receipt).ok()?;
        if receipt.len() > LIMIT { return None; }
        let snapshot = u32::from_be_bytes(receipt.get(..HEADER)?.try_into().ok()?) as usize;
        if !(1..MAX_REPLY_BYTES).contains(&snapshot) { return None; }
        let artifact = HEADER + snapshot;
        let bytes = receipt.get(artifact..)?.len();
        if !(1..=MAX_ARTIFACT_BYTES).contains(&bytes) { return None; }
        let stage = super::broker_directory::reserved_file_stage()?;
        Some(Self { parent, name, stage, receipt, artifact })
    }

    fn expected(&self) -> &[u8] { &self.receipt[size_of::<u32>()..self.artifact] }

    fn commit(&self, deadline: Instant, live: &dyn Fn() -> bool) -> bool {
        super::broker_directory::commit_reserved_file(
            self.parent.as_raw_fd(), &self.name, &self.stage, &self.receipt[self.artifact..], deadline, live,
        )
    }
}

#[cfg(target_os = "linux")]
pub(super) fn path(file: &File) -> Option<PathBuf> {
    std::fs::read_link(std::format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

fn reserve_stdio() -> bool {
    unsafe extern "C" {
        safe fn dup2(source: c_int, destination: c_int) -> c_int;
        safe fn close(fd: c_int) -> c_int;
    }
    // SQLite refuses to use a file descriptor below 3 for a database file.
    // Give those numbers to a read-only null device before applying the
    // filesystem sandbox, without retaining any of the caller's streams.
    let Ok(null) = File::open("/dev/null") else {
        return false;
    };
    let fd = null.into_raw_fd();
    let ready = (0..=2).all(|standard| dup2(fd, standard) == standard);
    if fd > 2 {
        close(fd);
    }
    ready
}

#[cfg(target_os = "macos")]
pub(super) fn path(file: &File) -> Option<PathBuf> {
    use core::ffi::c_char;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    }
    const F_GETPATH: c_int = 50;
    let mut bytes = [0u8; 1024];
    // fcntl returns the descriptor's path in this PATH_MAX byte buffer.
    if unsafe {
        fcntl(
            file.as_raw_fd(),
            F_GETPATH,
            bytes.as_mut_ptr().cast::<c_char>(),
        )
    } < 0
    {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&bytes).ok()?;
    Some(PathBuf::from(OsStr::from_bytes(name.to_bytes())))
}

pub(super) fn bind(launch: &mut Launch, record: &Record) -> Option<Grant> {
    let (kind, value) = (record.field(1)?, record.field(2)?);
    if kind == c"fd" || kind == c"arg" && launch.flag(value.to_bytes())?.descriptor {
        return None;
    }
    let mut rights = Rights::default();
    for (index, role) in ["read", "insert", "delete", "create"]
        .into_iter()
        .enumerate()
    {
        let tables = record.field(index + 3)?.to_str().ok()?;
        if tables != "-" {
            rights.add(role, tables).ok()?;
        }
    }
    let reply_bytes =
        usize::try_from(super::budget::parse_limit(record.field(7)?.to_bytes())?).ok()?;
    let fd = witchy_launch_open(launch, 1, kind, value, c"-", c"-");
    if fd < 0 {
        return None;
    }
    // The resolver returned its own open descriptor. File closes it on all paths.
    let opened = unsafe { File::from_raw_fd(fd) };
    let path = path(&opened)?;
    #[cfg(witchy_native_aws_lc)]
    let secrets = {
        let mut devices = [0; 128];
        let mut inodes = [0; 128];
        let count =
            super::signer_crypto::witchy_secret_identities(&mut devices, &mut inodes) as usize;
        devices[..count]
            .iter()
            .copied()
            .zip(inodes[..count].iter().copied())
            .collect::<std::vec::Vec<_>>()
    };
    #[cfg(not(witchy_native_aws_lc))]
    let secrets = [];
    Grant::new(path.to_str()?, rights, &secrets)
        .and_then(|grant| grant.with_reply_bytes(Some(reply_bytes)))
        .ok()
}

pub(super) fn bind_publication(launch: &mut Launch, record: &Record) -> Option<Publication> {
    let (receipt_kind, receipt_path) = (record.field(1)?, record.field(2)?);
    if receipt_kind == c"fd" || receipt_kind == c"arg" && launch.flag(receipt_path.to_bytes())?.descriptor {
        return None;
    }
    let receipt = witchy_launch_open(launch, 1, receipt_kind, receipt_path, c"-", c"-");
    if receipt < 0 { return None; }
    // The resolver returned its own open descriptor.
    let receipt = unsafe { File::from_raw_fd(receipt) };
    let mut name = [0 as c_char; 256];
    let parent = witchy_launch_open_parent(launch, record.field(3)?, record.field(4)?, c"-", c"-", &mut name);
    if parent < 0 { return None; }
    // The resolver returned an owned directory and a terminated leaf.
    let parent = unsafe { File::from_raw_fd(parent) };
    let name = unsafe { CStr::from_ptr(name.as_ptr()) }.to_owned();
    Publication::read(receipt, parent, name)
}

pub(super) fn run(
    grant: Grant,
    publication: Option<Publication>,
    grants: u64,
    deadline_ms: u64,
    input_bytes: u64,
    out: Stream,
    err: Stream,
) -> c_int {
    unsafe extern "C" {
        fn fork() -> c_int;
        safe fn _exit(status: c_int) -> !;
    }
    let refuse = || {
        err.put(c"launch refused: could not set up the SQLite broker or its request input\n");
        2
    };
    if deadline_ms != 0 && !deadline::witchy_arm_deadline(deadline_ms) {
        return refuse();
    }
    if grants & 8 != 0 && !super::input_stream::snapshot_sqlite_input(input_bytes) {
        return refuse();
    }
    let remaining = deadline::left_ms();
    if remaining == Some(0) {
        return refuse();
    }
    let end = remaining.map(|left| Instant::now() + Duration::from_millis(left));
    let Ok((guest, broker)) = UnixStream::pair() else {
        return refuse();
    };
    if guest.as_raw_fd() <= 2 || broker.as_raw_fd() <= 2 {
        return refuse();
    }
    // The launcher is single-threaded, so the new broker can run Rust and SQLite.
    match unsafe { fork() } {
        -1 => return refuse(),
        0 => {
            drop(guest);
            let output = publication.as_ref().map(|file| (&file.parent, file.name.as_c_str(), file.stage.as_c_str()));
            let keep = [broker.as_raw_fd(), output.map_or(-1, |(parent, _, _)| parent.as_raw_fd())];
            if !close_inherited(false, false, &keep)
                || !reserve_stdio()
                || !super::sqlite_sandbox::confine(grant.database_path(), output)
            {
                _exit(2);
            }
            let commit = |deadline, live: &dyn Fn() -> bool| publication.as_ref().is_some_and(|file| file.commit(deadline, live));
            let publication = publication.as_ref().map(|file| ReservedPublish { expected: file.expected(), commit: &commit });
            _exit(
                if super::sqlite_broker::serve(broker, &grant, end, publication).is_ok() {
                    0
                } else {
                    2
                },
            );
        }
        _ => {}
    }
    drop(broker);
    drop(grant);
    drop(publication);
    let relay = guest.into_raw_fd();
    sqlite_guest::bind(relay);
    // The runtime closes inherited descriptors during confinement and returns
    // directly to the process exit path. Keep the relay alive through that call.
    witchy_run_guest(grants, relay, remaining.unwrap_or(0), out, err)
}
