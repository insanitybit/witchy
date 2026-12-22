//! Host capabilities and the operations available to checked Witchy programs.
//!
//! Programs acquire handles through entry grants or operations that consume or borrow
//! existing handles. Each backend supplies those handles and lowers the typed operations
//! using its own runtime calling convention.

/// Why `testing.advance` and `testing.set_time` are refused outside a test image.
pub(super) const TEST_CLOCK_ONLY: &str = "only a package test can move its clock (`testing.advance`, `testing.set_time`)";

/// What a directory or file allows. `All` is the book's bare `Dir`: both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[derive(witchy_library_image::Image)]
pub(super) enum Right { Read, Write, All }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// `Secret(Read)` is `Secret<Reveal>` (its bytes can be read), `Secret(Write)` is
/// `Secret<Seal>` (it can be used by handle, to sign); `Secret(All)` is both.
/// `Grants` reads the values the run grants to `grantable capability` types: data, never
/// authority; no source names it (parser/grants.rs).
#[derive(witchy_library_image::Image)]
pub(super) enum Host { Dir(Right), File(Right), Clock, Rand, Env,
    /// The words the operator gave this launch after `--` (`main(args: Args)`): read-only.
    Args, Net, Socket, Listener,
    /// Connections waited on together; holding it is holding the sockets in it.
    Group,
    /// A computation that may pause, on its own stack (library/wasm-tasks.wy). No host
    /// function sees it: it is a block of the program's memory, and is never `main`'s.
    Task,
    /// A thread started by `memory.thread_spawn` (library/wasm-thread.wy): joined once,
    /// never dropped. Like a task, it holds what its work took over and no host authority.
    Thread, Exec, Run, Secret(Right), SecretStore, Grants,
    /// `main(targets: Signer)`: a fixed ML-DSA-65 signing key for one `witchy-2` role, bound by
    /// name like a fixed secret. It signs messages that begin with its role's domain and gives
    /// its public key; it has no operation that reads the key, and no `Secret` narrows to it.
    Signer, TlsSigner, Mldsa87Signer, LocalService, Stderr, P384Key }

/// The authority requested by a named, fixed launch parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum SlotKind {
    Reveal,
    Seal,
    Signer,
    TlsSigner,
    Mldsa87Signer,
}

impl Right {
    pub fn named(name: &str) -> Option<Self> { match name { "Read" => Some(Self::Read), "Write" => Some(Self::Write), _ => None } }
    pub fn reads(self) -> bool { self != Self::Write }
    pub fn writes(self) -> bool { self != Self::Read }
}

/// Whether a value of type `given` may be used where `wanted` is expected by dropping rights:
/// a full `Dir` for a `Dir<Read>` or `Dir<Write>`, by value or through a shared reference.
pub(super) fn narrows(given: super::logical_body::Ty, wanted: super::logical_body::Ty) -> bool {
    use super::logical_body::{Pointee, Ty};
    let narrower = |a: Host, b: Host| matches!((a, b), (Host::Dir(Right::All), Host::Dir(Right::Read | Right::Write)) | (Host::Secret(Right::All), Host::Secret(Right::Read | Right::Write)));
    match (given, wanted) {
        (Ty::Host(a), Ty::Host(b)) => narrower(a, b),
        (Ty::Borrow { mutable: false, pointee: Pointee::Host(a) }, Ty::Borrow { mutable: false, pointee: Pointee::Host(b) }) => narrower(a, b),
        _ => false,
    }
}

impl Host {
    /// `Dir<Read>`: the type as written, which is also its namespace of methods.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dir(Right::Read) => "Dir<Read>", Self::Dir(Right::Write) => "Dir<Write>", Self::Dir(Right::All) => "Dir",
            Self::File(Right::Read) => "File<Read>", Self::File(Right::Write) => "File<Write>", Self::File(Right::All) => "File",
            Self::Clock => "Clock", Self::Rand => "Rand", Self::Env => "Env", Self::Args => "Args", Self::Net => "Net", Self::Socket => "Socket", Self::Listener => "Listener", Self::Group => "Group", Self::Task => "Task", Self::Thread => "RawThread", Self::Exec => "Exec", Self::Run => "Run",
            Self::Secret(Right::Read) => "Secret<Reveal>", Self::Secret(Right::Write) => "Secret<Seal>", Self::Secret(Right::All) => "Secret", Self::SecretStore => "SecretStore", Self::Grants => "#Grants",
            Self::Signer => "Signer", Self::TlsSigner => "TlsSigner", Self::Mldsa87Signer => "Mldsa87Signer", Self::LocalService => "LocalService", Self::Stderr => "Stderr", Self::P384Key => "P384Key",
        }
    }
    pub fn named(name: &str, right: &str) -> Option<Self> {
        let right = Right::named(right)?;
        match name { "Dir" => Some(Self::Dir(right)), "File" => Some(Self::File(right)), _ => None }
    }
    /// `Secret<Reveal>` and `Secret<Seal>`.
    pub fn secret(right: &str) -> Option<Self> {
        match right { "Reveal" => Some(Self::Secret(Right::Read)), "Seal" => Some(Self::Secret(Right::Write)), _ => None }
    }
    /// The narrower types whose methods a type with both rights also has, in order.
    pub fn views(self) -> &'static [&'static str] {
        match self { Self::Dir(Right::All) => &["Dir<Read>", "Dir<Write>"], Self::Secret(Right::All) => &["Secret<Reveal>", "Secret<Seal>"], _ => &[] }
    }
    /// The capabilities `main` may be given: the roots of each family. A single file is a root
    /// too (`--file`, `--write-file`): the least authority for a program that needs one file.
    /// A fixed secret is a root too (`main(signing: Secret<Seal>)`), with exactly one right:
    /// each such parameter is its own slot, bound by its name (`secret_slot`).
    pub fn root(self) -> bool { matches!(self, Self::Dir(_) | Self::File(Right::Read | Right::Write) | Self::Clock | Self::Rand | Self::Env | Self::Args | Self::Net | Self::Listener | Self::Socket | Self::Exec | Self::SecretStore | Self::Grants | Self::Secret(Right::Read | Right::Write) | Self::Signer | Self::TlsSigner | Self::Mldsa87Signer | Self::LocalService | Self::Stderr) }
    /// The authority of a fixed parameter, excluding secret stores and their results.
    pub fn slot_kind(self) -> Option<SlotKind> {
        Some(match self {
            Self::Secret(Right::Read) => SlotKind::Reveal,
            Self::Secret(Right::Write) => SlotKind::Seal,
            Self::Signer => SlotKind::Signer,
            Self::TlsSigner => SlotKind::TlsSigner,
            Self::Mldsa87Signer => SlotKind::Mldsa87Signer,
            _ => return None,
        })
    }
}

/// A runtime operand derived from the chosen operation and receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum ImplicitArgument {
    OpenRight(Right),
    StoreLookup { sealed: bool },
}

/// The operand selected for a host operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operand { None, Implicit(ImplicitArgument), Given(super::scalar::Scalar),
    /// A `&[U8]` (false) or `&mut [U8]` (true): the range the host reads or fills.
    Bytes(bool),
    /// A `&mut [U64]` the host reads and fills (a wait's entries).
    Words,
    /// A handle given away: the value is moved to the host (a socket into a group).
    Handle(Host),
    /// Several byte slices, each `&[U8]` (false) or `&mut [U8]` (true), in order.
    Slices(&'static [bool]) }

/// What an operation gives back in source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Out { Nothing, Number, Handle(Host) }

/// The host operations available in checked code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(super) enum HostOp {
    /// Add one byte to the directory's path being built. 0.
    PathByte,
    /// Open the file at the path built so far: for reading in a `Dir<Read>`, created or
    /// replaced in a `Dir<Write>`. Always a new handle; `Status` says whether it failed.
    OpenFile,
    OpenSnapshot,
    /// The directory at the path built so far, with the same right.
    OpenDir,
    /// Make the directory at the path built so far. An error code, or 0.
    MakeDir,
    /// 0, or the error code an open failed with.
    Status,
    /// The next byte of a file being read, or 256 at its end.
    ReadByte,
    /// Add one byte to a file being written. An error code, or 0.
    WriteByte,
    /// Give the handle back. A file being written reaches the disk now, whole. An error code, or 0.
    Close,
    /// Give the handle back; a file being written is dropped, and nothing on the disk changes. 0.
    Abandon,
    /// What is at the path built so far: 0 nothing (or not a plain path), 1 a file, 2 a directory.
    Probe,
    /// The names in this directory, sorted, each followed by a newline (a directory's with `/`
    /// before it), as a file to read. Names that are not UTF-8 or hold a newline are left out.
    OpenList,
    OpenPlainList,
    /// Unsorted stream of plain entry names beneath the read grant (native).
    OpenEntries,
    /// A whole path staged in one call (native): `raw_path_byte` for each of its bytes.
    PathBytes,
    ReadSmall,
    /// Remove the file at the path built so far. An error code, or 0.
    Remove,
    /// Remove an empty directory. An error code, or 0.
    RemoveEmptyDir,
    /// The file at the path built so far, to be written starting from its present contents.
    OpenAppend,
    /// A new file at the path built so far: `finish` fails with "already exists" if something
    /// is there by then, so of two writers exactly one creates it.
    OpenNew,
    /// Keep the path built so far as what the next `Rename` moves, and start a new path. 0.
    RenameFrom,
    /// Move the file or directory kept by `RenameFrom` to the path built so far, both inside
    /// this directory; a file already there is replaced. An error code, or 0.
    Rename,
    /// Move an entry to an unoccupied path. An error code, or 0.
    RenameNew,
    /// End a read root granted with `policy = "user-paths"`: it opens nothing more, and on
    /// Linux the program reads only beneath the directories it holds. An error code, or 0.
    Confine,
    /// Up to the slice's length from a file being read, into the slice: the count, 0 at the end.
    ReadBulk,
    InputBulk,
    /// Unread bytes in the Wasmtime host's admitted read snapshot.
    SnapshotRemaining,
    /// The slice added to a file being written: `count | error << 32`.
    WriteBulk,
    /// Milliseconds since the Unix epoch, by the host's wall clock.
    ClockNow,
    /// A timer due at the given wall-clock millisecond: a handle number a poll may name.
    ClockTimer,
    /// Gives a timer's number back.
    ClockTimerEnd,
    /// Nanoseconds on the host's monotonic clock, from a start the host chooses: a reading is
    /// never below an earlier one, whatever is done to the wall clock.
    ClockMonotonic,
    /// Moves a package test's pinned clock. Refused in every other build.
    ClockSet,
    /// Add one byte to the `Type.field` name of a grant being looked up. 0.
    GrantNameByte,
    /// The value the run grants under the name built (a number; 1 or 0 for a Bool). A name
    /// the run does not grant stops the run. The name starts over.
    GrantLookup,
    /// 64 bits from the host's source of cryptographically secure randomness.
    RandNext,
    RandP384Agree,
    RandP384Start,
    RandP384Public,
    RandP384Finish,
    RandP384Close,
    /// Add one byte to the name of the variable being looked up. 0.
    EnvNameByte,
    /// Look the name up: the value's length in bytes, or 2^64 - 1 when the run grants no
    /// variable of that name (absent and ungranted look the same). The name starts over.
    EnvLookup,
    /// The byte at an index of the value last looked up, or 256 past its end.
    EnvValueByte,
    /// Choose the name of the granted variable at an index, among those that are set and in
    /// the order of their bytes: its length, or 2^64 - 1 past the last. `EnvValueByte` then
    /// reads the name. It tells the program no more than the launch already granted it.
    EnvNameAt,
    /// How many words the launch gave.
    ArgsCount,
    SeekFile,
    /// Choose the word at an index: its length in bytes, or 2^64 - 1 when there is none there.
    ArgsSelect,
    /// The byte at an index of the word last chosen, or 256 past its end.
    ArgsByte,
    /// Add one byte to the `host:port` being built. 0.
    NetAddrByte,
    /// A `Net` that reaches only the address built, if this one reaches it. Always a new
    /// handle; `NetStatus` says whether it failed.
    NetOnly,
    /// A TCP connection to the address built, if this `Net` reaches it.
    NetConnect,
    /// Match a whole address atomically, even when two callers have
    /// narrowed their grants to the same endpoint.
    NetOnlyBytes,
    NetConnectBytes,
    /// Start a native nonblocking dial. NetStatus advances pending attempts.
    NetStartConnect,
    /// 0, or the error code a `NetOnly` or `NetConnect` failed with.
    NetStatus,
    /// Queue one byte to send. An error code, or 0.
    NetSendByte,
    /// Send what is queued, then the next byte received, 256 at the end, or 257 on an error.
    NetRecvByte,
    /// Send what is queued and give the handle back. An error code, or 0.
    NetClose,
    /// The next connection to the granted listening address, as a socket. Always a new handle;
    /// `NetStatus` says whether it failed (no one connected in time).
    NetAccept,
    /// Send the slice (after anything queued): as much as the connection takes,
    /// `count | error << 32`.
    NetSend,
    /// Receive up to the slice's length into it: the count, 0 at the end, or `error << 32`.
    NetRecv,
    /// A group of connections, from a listener (which it may wait on too) or a `Net`.
    NetGroup,
    /// Move a socket into the group: its slot.
    GroupAdd,
    /// The socket in a slot, given back.
    GroupTake,
    /// Wait until an entry (`slot << 8 | wanted`) is ready; marks each, gives how many.
    NetWait,
    /// What has been received, without waiting: `count | error << 32` (7: nothing yet).
    NetTryRecv,
    /// As much as the socket takes now, without waiting: `count | error << 32`.
    NetTrySend,
    /// A waiting connection, without waiting: a socket whose status may be 7, none yet.
    NetTryAccept,
    /// The number of a socket's or listener's handle, for a wait entry: a number names, and
    /// can never become, a handle.
    NetHandle,
    /// `memory.poll(entries)`: the runtime's own wait, until an entry (`handle << 8 | wanted`)
    /// is ready; marks each, gives how many. It has no receiver: an entry names a socket,
    /// listener or timer the program already holds, and a number naming none reads as closed.
    Poll,
    /// The granted listening address a socket was accepted on, written to the slice as
    /// `host:port` (an IPv6 literal in brackets): its length, or 0 for a socket the program
    /// dialled or a slice too short. From the run's grant, never from what the peer sent.
    NetAcceptedOn,
    /// A datagram socket whose one peer is the address built, if the `Net` reaches it. Always
    /// a new handle; `NetStatus` says whether it failed.
    NetDatagram,
    /// The slice as one datagram to the peer: `count | error << 32`.
    NetDatagramSend,
    /// The next datagram from the peer into the slice, cut off at its length:
    /// `count | error << 32`.
    NetDatagramRecv,
    /// Add one byte to the name of the program being chosen. 0.
    ExecNameByte,
    /// An `Exec` with nothing configured yet, for a command of its own. Always a new handle.
    ExecCommand,
    /// Add one byte to the argument being built. 0.
    ExecArgByte,
    /// The argument built is complete; the next starts empty. 0.
    ExecArgEnd,
    /// Run the program named with the arguments built, wait for it, and hold what it wrote to
    /// its standard output. Always a new handle; `ExecStatus` says whether it failed.
    ExecRun,
    /// 0, or the error code an `ExecRun` failed with.
    ExecStatus,
    /// The next byte the program wrote, or 256 at the end.
    ExecOutByte,
    /// The program's exit code (0 to 255), or 256 when a signal ended it.
    ExecCode,
    /// Add one byte to what the next run's program reads on its standard input. 0.
    ExecInputByte,
    /// The next run's time limit in milliseconds: at most the run's own (a larger one fails the
    /// run with 7, 0 with 2). 0.
    ExecDeadline,
    /// The most the next run may hand back, standard output and error together: at most what
    /// the grant gives all programs (a larger one fails the run with 7). 0.
    ExecOutputLimit,
    /// The next byte the program wrote to its standard error, or 256 at the end.
    ExecErrByte,
    /// A granted directory, given to the next run as its working directory: the handle is moved
    /// to the host, which keeps the opened directory (never its path) and closes it after. 0.
    ExecCwd,
    /// One byte of the name of a variable the next run's program gets. 0.
    ExecEnvNameByte,
    /// One byte of that variable's value. 0.
    ExecEnvValueByte,
    /// The variable built is complete; a malformed one fails the next run (2). 0.
    ExecEnvEnd,
    /// What the next run's program has of this program's own: 1 its standard input, 2 its
    /// standard output and error, 3 its environment. 4 asks instead that a signal to stop be
    /// answered by the run (128 and the signal) rather than end this program; 5 is its standard
    /// error alone. Native only. 0.
    ExecShare,
    /// Append one byte to the path of the directory the next run's program starts in. Native
    /// only. 0.
    ExecCwdByte,
    /// The next run's program has this descriptor, which the launch gave this one, by the same
    /// number. Native only. 0.
    ExecPass,
    /// The byte at an index of the path of the directory a plain name is a program of, or 256
    /// past its end. Native only.
    ExecDirectoryByte,
    /// Add one byte to the name of the secret being looked up. 0.
    SecretNameByte,
    /// The secret of the name built, if the run grants it: with both rights (operand 0, the
    /// run must grant reading) or for sealing only (1). Always a new handle; `SecretStatus`
    /// says whether it failed: 1 not granted, 2 granted for sealing only.
    SecretGet,
    /// 0, or the error code a `SecretGet` failed with.
    SecretStatus,
    /// The byte of the secret at an index, 256 past its end, or 257 when the run granted it
    /// for sealing only.
    SecretByte,
    /// Add one byte to the message to sign. 0.
    SecretMessageByte,
    /// Sign the message built (HMAC-SHA-256 with the secret as key), keep the 32-byte
    /// digest, and start a new message. 0.
    SecretHmac,
    SecretHmacSha384,
    /// The byte of the last digest at an index, or 256 past its end.
    SecretDigestByte,
    /// A signer's ML-DSA-65 public key (1952 bytes) into a slice of exactly that length. 0, or
    /// 2 when the slice is another length.
    SignerPublicKey,
    /// Sign a message (the first slice) with a signer's key, the signature (3309 bytes) into
    /// the second slice. 0; 1 the message does not begin with the signer's domain; 2 the
    /// signature slice is not 3309 bytes; 3 the message is too long; 4 signing failed.
    SignerSign,
    TlsSignerSign,
    Mldsa87SignerPublicKey,
    Mldsa87SignerSign,
    /// SHA-256 of the first slice into the second, which is 32 bytes. 0; 2 another length; 3
    /// the input is too long; 4 the provider failed.
    Sha256,
    /// SHA-384 of the first slice into the second, which is 48 bytes. 0; 2 another length; 3
    /// the input is too long; 4 the provider failed.
    Sha384,
    /// FIPS 204 ML-DSA-65 verification (empty context) of a signature (third slice) over a
    /// message (second) by a public key (first): 1 valid, 0 anything else.
    MlDsa65Verify,
    /// SHA-512 of the first slice into the 64-byte second slice.
    Sha512,
    /// Pure ML-DSA-87 verification with empty context.
    MlDsa87Verify,
    Aes128GcmSeal,
    Aes128GcmOpen,
    Aes256GcmSeal,
    Aes256GcmOpen,
    VerifyTag48,
    X509P384Verify,
    P256Verify,
    RsaPkcs1Sha256Verify,
    LocalExchange,
    /// Private to the standard testing library. Only a package test can
    /// construct a virtual root or inspect its script.
    TestDirectory,
    TestSeed,
    TestFailRename,
    TestRenameCount,
    TestRenameResult,
    TestRenameMatches,
    TestStream,
    TestDeliverAt,
    TestDeliver,
    TestEofAt,
    TestResetAt,
    TestWriteLimit,
    TestSent,
}

impl HostOp {
    pub fn test_stream(self) -> bool {
        matches!(self, Self::TestStream | Self::TestDeliverAt | Self::TestDeliver | Self::TestEofAt
            | Self::TestResetAt | Self::TestWriteLimit | Self::TestSent)
    }

    pub fn test_directory(self) -> bool {
        matches!(self, Self::TestDirectory | Self::TestSeed | Self::TestFailRename
            | Self::TestRenameCount | Self::TestRenameResult | Self::TestRenameMatches)
    }

    /// A public operation, `provider.raw_sha256(data, digest)`: no receiver, so no authority; the
    /// slices it takes, in order.
    pub fn public(name: &str) -> Option<(Self, &'static [bool])> {
        Some(match name {
            "raw_sha256" => (Self::Sha256, &[false, true]),
            "raw_sha384" => (Self::Sha384, &[false, true]),
            "raw_mldsa65_verify" => (Self::MlDsa65Verify, &[false, false, false]),
            "raw_tls13_aes128gcm_seal" => (Self::Aes128GcmSeal, &[false, false, false, false, true]),
            "raw_tls13_aes128gcm_open" => (Self::Aes128GcmOpen, &[false, false, false, false, true]),
            "raw_tls13_aes256gcm_seal" => (Self::Aes256GcmSeal, &[false, false, false, false, true]),
            "raw_tls13_aes256gcm_open" => (Self::Aes256GcmOpen, &[false, false, false, false, true]),
            "raw_verify_tag48" => (Self::VerifyTag48, &[false, false]),
            "raw_x509_p384_verify" => (Self::X509P384Verify, &[false, false, false, false, false]),
            "raw_p256_verify" => (Self::P256Verify, &[false, false, false]),
            "raw_rsa_pkcs1_sha256_verify" => (Self::RsaPkcs1Sha256Verify, &[false, false, false, false]),
            "raw_sha512" => (Self::Sha512, &[false, true]),
            "raw_mldsa87_verify" => (Self::MlDsa87Verify, &[false, false, false]),
            _ => return None,
        })
    }
    /// The source method `receiver.raw_*` for this operation on a receiver of type `on`, its
    /// number operand, and its result. None: not available there, which is how a right limits
    /// what a handle can do. An open says which right it asks for, and the host checks the
    /// handle allows it, so the host enforces the same right the type does.
    pub fn method(name: &str, on: Host) -> Option<(Self, Operand, Out)> {
        use super::scalar::Scalar;
        let files = matches!(on, Host::Dir(_) | Host::File(_));
        let (reads, writes) = match on { Host::Dir(right) => (right.reads(), right.writes()), _ => (false, false) };
        Some(match (name, on) {
            ("raw_test_seed", Host::Dir(Right::All)) => (Self::TestSeed, Operand::Bytes(false), Out::Nothing),
            ("raw_test_fail_rename", Host::Dir(Right::All)) => (Self::TestFailRename, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_test_rename_count", Host::Dir(Right::All)) => (Self::TestRenameCount, Operand::None, Out::Number),
            ("raw_test_rename_result", Host::Dir(Right::All)) => (Self::TestRenameResult, Operand::None, Out::Number),
            ("raw_test_rename_matches", Host::Dir(Right::All)) => (Self::TestRenameMatches, Operand::None, Out::Number),
            ("raw_path_byte", Host::Dir(_)) => (Self::PathByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_path", Host::Dir(_)) => (Self::PathBytes, Operand::Bytes(false), Out::Nothing),
            // A file has one right: a full `Dir` opens through its `Dir<Read>` or `Dir<Write>` view.
            ("raw_open_file", Host::Dir(right @ (Right::Read | Right::Write))) => (Self::OpenFile, Operand::Implicit(ImplicitArgument::OpenRight(right)), Out::Handle(Host::File(right))),
            ("raw_open_snapshot", Host::Dir(Right::Read)) => (Self::OpenSnapshot, Operand::Implicit(ImplicitArgument::OpenRight(Right::Read)), Out::Handle(Host::File(Right::Read))),
            ("raw_open_dir", Host::Dir(right)) => (Self::OpenDir, Operand::Implicit(ImplicitArgument::OpenRight(right)), Out::Handle(Host::Dir(right))),
            ("raw_make_dir", Host::Dir(_)) if writes => (Self::MakeDir, Operand::None, Out::Number),
            ("raw_status", _) if files => (Self::Status, Operand::None, Out::Number),
            ("raw_read_byte", Host::File(Right::Read)) => (Self::ReadByte, Operand::None, Out::Number),
            ("raw_write_byte", Host::File(Right::Write)) => (Self::WriteByte, Operand::Given(Scalar::U8), Out::Number),
            ("raw_snapshot_remaining", Host::File(Right::Read)) => (Self::SnapshotRemaining, Operand::None, Out::Number),
            ("raw_read_small", Host::Dir(Right::Read)) => (Self::ReadSmall, Operand::Bytes(true), Out::Number),
            ("raw_read", Host::File(Right::Read)) => (Self::ReadBulk, Operand::Bytes(true), Out::Number),
            ("raw_write", Host::File(Right::Write)) => (Self::WriteBulk, Operand::Bytes(false), Out::Number),
            ("raw_close", _) if files => (Self::Close, Operand::None, Out::Number),
            ("raw_abandon", _) if files => (Self::Abandon, Operand::None, Out::Nothing),
            ("raw_probe", Host::Dir(_)) if reads => (Self::Probe, Operand::None, Out::Number),
            ("raw_open_entries", Host::Dir(_)) if reads => (Self::OpenEntries, Operand::None, Out::Handle(Host::File(Right::Read))),
            ("raw_open_plain_list", Host::Dir(_)) if reads => (Self::OpenPlainList, Operand::None, Out::Handle(Host::File(Right::Read))),
            ("raw_open_list", Host::Dir(_)) if reads => (Self::OpenList, Operand::None, Out::Handle(Host::File(Right::Read))),
            ("raw_remove", Host::Dir(_)) if writes => (Self::Remove, Operand::None, Out::Number),
            ("raw_remove_empty_dir", Host::Dir(_)) if writes => (Self::RemoveEmptyDir, Operand::None, Out::Number),
            ("raw_confine", Host::Dir(Right::Read)) => (Self::Confine, Operand::None, Out::Number),
            ("raw_open_append", Host::Dir(_)) if writes => (Self::OpenAppend, Operand::None, Out::Handle(Host::File(Right::Write))),
            ("raw_open_new", Host::Dir(_)) if writes => (Self::OpenNew, Operand::None, Out::Handle(Host::File(Right::Write))),
            ("raw_rename_from", Host::Dir(_)) if writes => (Self::RenameFrom, Operand::None, Out::Nothing),
            ("raw_rename", Host::Dir(_)) if writes => (Self::Rename, Operand::None, Out::Number),
            ("raw_rename_new", Host::Dir(_)) if writes => (Self::RenameNew, Operand::None, Out::Number),
            ("now_ms", Host::Clock) => (Self::ClockNow, Operand::None, Out::Number),
            ("raw_timer", Host::Clock) => (Self::ClockTimer, Operand::Given(Scalar::U64), Out::Number),
            ("raw_timer_end", Host::Clock) => (Self::ClockTimerEnd, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_monotonic_ns", Host::Clock) => (Self::ClockMonotonic, Operand::None, Out::Number),
            ("raw_test_stream", Host::Clock) => (Self::TestStream, Operand::None, Out::Handle(Host::Socket)),
            ("raw_test_deliver_at", Host::Socket) => (Self::TestDeliverAt, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_test_deliver", Host::Socket) => (Self::TestDeliver, Operand::Bytes(false), Out::Nothing),
            ("raw_test_eof_at", Host::Socket) => (Self::TestEofAt, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_test_reset_at", Host::Socket) => (Self::TestResetAt, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_test_write_limit", Host::Socket) => (Self::TestWriteLimit, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_test_sent", Host::Socket) => (Self::TestSent, Operand::Bytes(true), Out::Number),
            ("raw_set_test_time", Host::Clock) => (Self::ClockSet, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_name_byte", Host::Grants) => (Self::GrantNameByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_lookup", Host::Grants) => (Self::GrantLookup, Operand::None, Out::Number),
            ("next_u64", Host::Rand) => (Self::RandNext, Operand::None, Out::Number),
            ("raw_p384_agree", Host::Rand) => (Self::RandP384Agree, Operand::Slices(&[false, true, true]), Out::Number),
            ("raw_p384_start", Host::Rand) => (Self::RandP384Start, Operand::None, Out::Handle(Host::P384Key)),
            ("raw_p384_public", Host::P384Key) => (Self::RandP384Public, Operand::Bytes(true), Out::Number),
            ("raw_p384_finish", Host::P384Key) => (Self::RandP384Finish, Operand::Slices(&[false, true]), Out::Number),
            ("raw_close", Host::P384Key) => (Self::RandP384Close, Operand::None, Out::Nothing),
            ("raw_name_byte", Host::Env) => (Self::EnvNameByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_lookup", Host::Env) => (Self::EnvLookup, Operand::None, Out::Number),
            ("raw_value_byte", Host::Env) => (Self::EnvValueByte, Operand::Given(Scalar::U64), Out::Number),
            ("raw_name_at", Host::Env) => (Self::EnvNameAt, Operand::Given(Scalar::U64), Out::Number),
            ("raw_seek", Host::File(Right::Read)) => (Self::SeekFile, Operand::Given(Scalar::U64), Out::Number),
            ("raw_count", Host::Args) => (Self::ArgsCount, Operand::None, Out::Number),
            ("raw_select", Host::Args) => (Self::ArgsSelect, Operand::Given(Scalar::U64), Out::Number),
            ("raw_byte", Host::Args) => (Self::ArgsByte, Operand::Given(Scalar::U64), Out::Number),
            ("raw_addr_byte", Host::Net) => (Self::NetAddrByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_only", Host::Net) => (Self::NetOnly, Operand::None, Out::Handle(Host::Net)),
            ("raw_only_bytes", Host::Net) => (Self::NetOnlyBytes, Operand::Bytes(false), Out::Handle(Host::Net)),
            ("raw_connect_bytes", Host::Net) => (Self::NetConnectBytes, Operand::Bytes(false), Out::Handle(Host::Socket)),
            ("raw_start_connect", Host::Net) => (Self::NetStartConnect, Operand::Bytes(false), Out::Handle(Host::Socket)),
            ("raw_connect", Host::Net) => (Self::NetConnect, Operand::None, Out::Handle(Host::Socket)),
            ("raw_accept", Host::Listener) => (Self::NetAccept, Operand::None, Out::Handle(Host::Socket)),
            ("raw_name_byte", Host::Exec) => (Self::ExecNameByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_command", Host::Exec) => (Self::ExecCommand, Operand::None, Out::Handle(Host::Exec)),
            ("raw_arg_byte", Host::Exec) => (Self::ExecArgByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_arg_end", Host::Exec) => (Self::ExecArgEnd, Operand::None, Out::Nothing),
            ("raw_run", Host::Exec) => (Self::ExecRun, Operand::None, Out::Handle(Host::Run)),
            ("raw_status", Host::Exec | Host::Run) => (Self::ExecStatus, Operand::None, Out::Number),
            ("raw_out_byte", Host::Run) => (Self::ExecOutByte, Operand::None, Out::Number),
            ("raw_code", Host::Run) => (Self::ExecCode, Operand::None, Out::Number),
            ("raw_input_byte", Host::Exec) => (Self::ExecInputByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_deadline_ms", Host::Exec) => (Self::ExecDeadline, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_output_limit", Host::Exec) => (Self::ExecOutputLimit, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_err_byte", Host::Run) => (Self::ExecErrByte, Operand::None, Out::Number),
            // A directory to run in, by right (a full `Dir` is given as either).
            ("raw_cwd", Host::Exec) => (Self::ExecCwd, Operand::Handle(Host::Dir(Right::Read)), Out::Nothing),
            ("raw_cwd_write", Host::Exec) => (Self::ExecCwd, Operand::Handle(Host::Dir(Right::Write)), Out::Nothing),
            ("raw_env_name_byte", Host::Exec) => (Self::ExecEnvNameByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_env_value_byte", Host::Exec) => (Self::ExecEnvValueByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_env_end", Host::Exec) => (Self::ExecEnvEnd, Operand::None, Out::Nothing),
            ("raw_cwd_byte", Host::Exec) => (Self::ExecCwdByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_pass", Host::Exec) => (Self::ExecPass, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_directory_byte", Host::Exec) => (Self::ExecDirectoryByte, Operand::Given(Scalar::U64), Out::Number),
            ("raw_share", Host::Exec) => (Self::ExecShare, Operand::Given(Scalar::U64), Out::Nothing),
            ("raw_name_byte", Host::SecretStore) => (Self::SecretNameByte, Operand::Given(Scalar::U8), Out::Nothing),
            // The full secret, which the run must have granted for reading; or its sealing view,
            // whichever way it was granted. The host is told which and checks it.
            ("raw_get", Host::SecretStore) => (Self::SecretGet, Operand::Implicit(ImplicitArgument::StoreLookup { sealed: false }), Out::Handle(Host::Secret(Right::All))),
            ("raw_get_sealed", Host::SecretStore) => (Self::SecretGet, Operand::Implicit(ImplicitArgument::StoreLookup { sealed: true }), Out::Handle(Host::Secret(Right::Write))),
            ("raw_status", Host::SecretStore | Host::Secret(_)) => (Self::SecretStatus, Operand::None, Out::Number),
            // Reading the bytes is `Reveal`'s alone; signing needs only `Seal`.
            ("raw_byte", Host::Secret(Right::Read | Right::All)) => (Self::SecretByte, Operand::Given(Scalar::U64), Out::Number),
            ("raw_message_byte", Host::Secret(Right::Write | Right::All)) => (Self::SecretMessageByte, Operand::Given(Scalar::U8), Out::Nothing),
            ("raw_hmac", Host::Secret(Right::Write | Right::All)) => (Self::SecretHmac, Operand::None, Out::Number),
            ("raw_hmac_sha384", Host::Secret(Right::Write | Right::All)) => (Self::SecretHmacSha384, Operand::Slices(&[false, true]), Out::Number),
            ("raw_digest_byte", Host::Secret(Right::Write | Right::All)) => (Self::SecretDigestByte, Operand::Given(Scalar::U64), Out::Number),
            // A signer gives its public key and signs; nothing reads its key.
            ("raw_exchange", Host::LocalService) => (Self::LocalExchange, Operand::Slices(&[false, true]), Out::Number),
            ("raw_public_key", Host::Signer) => (Self::SignerPublicKey, Operand::Bytes(true), Out::Number),
            ("raw_sign", Host::Signer) => (Self::SignerSign, Operand::Slices(&[false, true]), Out::Number),
            ("raw_public_key", Host::Mldsa87Signer) => (Self::Mldsa87SignerPublicKey, Operand::Bytes(true), Out::Number),
            ("raw_sign", Host::Mldsa87Signer) => (Self::Mldsa87SignerSign, Operand::Slices(&[false, true]), Out::Number),
            ("raw_certificate_verify", Host::TlsSigner) => (Self::TlsSignerSign, Operand::Slices(&[false, true]), Out::Number),
            ("raw_status", Host::Net | Host::Socket) => (Self::NetStatus, Operand::None, Out::Number),
            ("raw_send_byte", Host::Socket) => (Self::NetSendByte, Operand::Given(Scalar::U8), Out::Number),
            ("raw_recv_byte", Host::Socket) => (Self::NetRecvByte, Operand::None, Out::Number),
            ("raw_send", Host::Socket) => (Self::NetSend, Operand::Bytes(false), Out::Number),
            ("raw_group", Host::Listener | Host::Net) => (Self::NetGroup, Operand::None, Out::Handle(Host::Group)),
            ("raw_add", Host::Group) => (Self::GroupAdd, Operand::Handle(Host::Socket), Out::Number),
            ("raw_take", Host::Group) => (Self::GroupTake, Operand::Given(Scalar::U64), Out::Handle(Host::Socket)),
            ("raw_wait", Host::Group) => (Self::NetWait, Operand::Words, Out::Number),
            ("raw_try_recv", Host::Socket) => (Self::NetTryRecv, Operand::Bytes(true), Out::Number),
            ("raw_try_send", Host::Socket) => (Self::NetTrySend, Operand::Bytes(false), Out::Number),
            ("raw_try_accept", Host::Listener) => (Self::NetTryAccept, Operand::None, Out::Handle(Host::Socket)),
            ("raw_handle", Host::Socket | Host::Listener) => (Self::NetHandle, Operand::None, Out::Number),
            ("raw_recv", Host::Socket) => (Self::NetRecv, Operand::Bytes(true), Out::Number),
            ("raw_accepted_on", Host::Socket) => (Self::NetAcceptedOn, Operand::Bytes(true), Out::Number),
            ("raw_datagram", Host::Net) => (Self::NetDatagram, Operand::None, Out::Handle(Host::Socket)),
            ("raw_datagram_send", Host::Socket) => (Self::NetDatagramSend, Operand::Bytes(false), Out::Number),
            ("raw_datagram_recv", Host::Socket) => (Self::NetDatagramRecv, Operand::Bytes(true), Out::Number),
            ("raw_close", Host::Net | Host::Socket | Host::Group) => (Self::NetClose, Operand::None, Out::Number),
            _ => return None,
        })
    }
    /// Whether the operation takes its receiver by value: the handle is given back to the host.
    pub fn consumes(self) -> bool { matches!(self, Self::Close | Self::Abandon | Self::NetClose | Self::RandP384Finish | Self::RandP384Close) }
}
