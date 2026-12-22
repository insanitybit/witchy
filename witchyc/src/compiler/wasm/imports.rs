//! WebAssembly host imports and the encoding of authorizer arguments.
use crate::compiler::{host::{Host, HostOp, Right, SlotKind}, logical_body::EntryGrant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Family { Files,
    /// An optional file-family extension. Its only operation requires a read handle.
    FileSnapshot,
    /// Positioning a file being read: an optional extension like the one before it.
    FileSeek, Clock,
    /// The clock that only goes forward: an optional extension of the clock family, imported
    /// when an emitted function reads it. It needs the clock's handle.
    ClockSteady,
    /// Moving a package test's pinned clock. Only a test image imports it, and only the test
    /// host supplies it.
    TestClock, Rand, Env,
    /// Naming the granted variables in turn: an optional extension of the environment family.
    EnvNames, Net,
    /// Datagram sockets: an optional extension of the network family.
    NetDatagrams, Exec, Secrets, Grants, Args, LocalService,
    /// Public computation on bytes the program passes (SHA-256, SHA-384, ML-DSA-65 verification): no
    /// authorizer and no handle, imported when an emitted function calls one, granted to every
    /// run. It confers nothing: the result is a function of the bytes given.
    Crypto,
    /// The runtime's wait on what the program already holds (`memory.poll`): no authorizer and
    /// no handle, imported when an emitted function calls it, granted to every run. It confers
    /// nothing: an entry that names none of the program's sockets, listeners and timers reads
    /// as closed.
    Reactor }

impl Family {
    pub const ALL: [Self; 18] = [Self::Files, Self::FileSnapshot, Self::FileSeek, Self::Clock, Self::ClockSteady, Self::TestClock, Self::Rand, Self::Env, Self::EnvNames, Self::Net, Self::NetDatagrams, Self::Exec, Self::Secrets, Self::Grants, Self::Args, Self::LocalService, Self::Crypto, Self::Reactor];
    /// The family's authorizer import, which hands `main` its value; a public family has none.
    pub(super) fn authorize(self) -> Option<&'static str> {
        Some(match self { Self::Files => "dir_authorize", Self::Clock => "clock_authorize", Self::Rand => "rand_authorize", Self::Env => "env_authorize", Self::Net => "net_authorize", Self::Exec => "exec_authorize", Self::Secrets => "secret_authorize", Self::Grants => "grant_authorize", Self::Args => "args_authorize", Self::LocalService => "local_service_authorize", Self::Crypto | Self::FileSnapshot | Self::FileSeek | Self::ClockSteady | Self::EnvNames | Self::NetDatagrams | Self::TestClock | Self::Reactor => return None })
    }
    /// How many imports the family has: its authorizer, if any, then one per operation.
    pub(super) fn imports(self) -> u32 { u32::from(self.authorize().is_some()) + self.ops().len() as u32 }
    pub(super) fn ops(self) -> &'static [HostOp] {
        use HostOp::*;
        match self {
            Self::Files => &[PathByte, OpenFile, OpenDir, MakeDir, Status, ReadByte, WriteByte, Close, Abandon,
                Probe, OpenList, Remove, OpenAppend, OpenNew, RenameFrom, Rename, ReadBulk, WriteBulk],
            Self::FileSnapshot => &[SnapshotRemaining],
            Self::FileSeek => &[SeekFile],
            Self::ClockSteady => &[ClockMonotonic],
            Self::TestClock => &[ClockSet],
            Self::Clock => &[ClockNow, ClockTimer, ClockTimerEnd],
            Self::Rand => &[RandNext, RandP384Agree, RandP384Start, RandP384Public, RandP384Finish, RandP384Close],
            Self::Env => &[EnvNameByte, EnvLookup, EnvValueByte],
            Self::EnvNames => &[EnvNameAt],
            Self::NetDatagrams => &[NetDatagram, NetDatagramSend, NetDatagramRecv],
            Self::Args => &[ArgsCount, ArgsSelect, ArgsByte],
            Self::Net => &[NetAddrByte, NetOnly, NetConnect, NetStatus, NetSendByte, NetRecvByte, NetClose, NetAccept, NetSend, NetRecv,
                NetGroup, GroupAdd, GroupTake, NetWait, NetTryRecv, NetTrySend, NetTryAccept, NetHandle, NetAcceptedOn],
            Self::Exec => &[ExecNameByte, ExecCommand, ExecArgByte, ExecArgEnd, ExecRun, ExecStatus, ExecOutByte, ExecCode,
                ExecInputByte, ExecDeadline, ExecOutputLimit, ExecErrByte, ExecCwd, ExecEnvNameByte, ExecEnvValueByte, ExecEnvEnd, ExecShare, ExecCwdByte, ExecPass, ExecDirectoryByte],
            Self::Secrets => &[SecretNameByte, SecretGet, SecretStatus, SecretByte, SecretMessageByte, SecretHmac,
                SecretDigestByte, SignerPublicKey, SignerSign, TlsSignerSign, SecretHmacSha384, Mldsa87SignerPublicKey, Mldsa87SignerSign],
            Self::Grants => &[GrantNameByte, GrantLookup],
            Self::LocalService => &[LocalExchange],
            Self::Crypto => &[Sha256, Sha384, MlDsa65Verify, Sha512, MlDsa87Verify,
                Aes128GcmSeal, Aes128GcmOpen, Aes256GcmSeal, Aes256GcmOpen, VerifyTag48, X509P384Verify,
                P256Verify, RsaPkcs1Sha256Verify],
            Self::Reactor => &[Poll],
        }
    }
    pub(super) fn ordinal(self) -> usize { Self::ALL.iter().position(|f| *f == self).expect("listed") }
}

fn open_right(right: Right) -> u64 {
    match right {
        Right::Read => 0,
        Right::Write => 1,
        Right::All => 2,
    }
}

pub(super) fn argument(argument: crate::compiler::host::ImplicitArgument) -> u64 {
    use crate::compiler::host::ImplicitArgument;
    match argument {
        ImplicitArgument::OpenRight(right) => open_right(right),
        ImplicitArgument::StoreLookup { sealed } => u64::from(sealed),
    }
}

impl Host {
    pub(super) fn family(self) -> Family {
        match self { Self::Dir(_) | Self::File(_) => Family::Files, Self::Clock => Family::Clock, Self::Rand | Self::P384Key => Family::Rand, Self::Env => Family::Env, Self::Args => Family::Args, Self::Net | Self::Socket | Self::Listener | Self::Group => Family::Net,
            // Never asked: a task has no host functions (`imported`).
            Self::Task | Self::Thread | Self::Stderr => Family::Grants, Self::Exec | Self::Run => Family::Exec, Self::Secret(_) | Self::SecretStore | Self::Signer | Self::TlsSigner | Self::Mldsa87Signer => Family::Secrets, Self::Grants => Family::Grants, Self::LocalService => Family::LocalService }
    }
    /// Whether the host issues values of this type, so holding one imports its family.
    pub(super) fn imported(self) -> bool { !matches!(self, Self::Task | Self::Thread | Self::Stderr) }
    /// The number the family's authorizer takes for this root: a directory's right, or 3 and 4
    /// for the granted file to read and the granted file to write; 1 for the granted listening
    /// address, which shares the network family with `Net`.
    pub(super) fn code(self) -> u64 { match self { Self::Dir(right) => open_right(right), Self::File(Right::Read) => 3, Self::File(Right::Write) => 4, Self::Listener => 1, _ => 0 } }
    pub(super) fn authorizer_operand(self, grant: EntryGrant) -> u64 {
        match grant {
            EntryGrant::Default => self.code(),
            EntryGrant::TestDirectory(ordinal) => 16 * (ordinal + 1) + self.code(),
            EntryGrant::FixedSlot { ordinal, kind } => 16 * (ordinal + 1) + u64::from(secret_slot_tag(kind)),
        }
    }
}

impl HostOp {
    pub(super) fn import(self) -> &'static str {
        match self {
            Self::PathByte => "fs_path_byte", Self::OpenFile | Self::OpenSnapshot => "fs_open_file", Self::OpenDir => "fs_open_dir",
            Self::MakeDir => "fs_make_dir", Self::Status => "fs_status", Self::ReadByte => "fs_read_u8",
            Self::WriteByte => "fs_write_u8", Self::Close => "fs_close", Self::Abandon => "fs_abandon",
            Self::Probe => "fs_probe", Self::OpenList => "fs_open_list", Self::Remove => "fs_remove",
            Self::OpenAppend => "fs_open_append", Self::OpenNew => "fs_open_new",
            Self::RenameFrom => "fs_rename_from", Self::Rename => "fs_rename", Self::ReadBulk => "fs_read", Self::WriteBulk => "fs_write",
            Self::NetOnlyBytes | Self::NetConnectBytes | Self::NetStartConnect => unreachable!("native network operations are refused before Wasm emission"),
            Self::InputBulk | Self::ReadSmall | Self::OpenPlainList | Self::OpenEntries | Self::PathBytes | Self::RemoveEmptyDir | Self::RenameNew | Self::Confine => unreachable!("native directory operations are refused before Wasm emission"),
            Self::SnapshotRemaining => "fs_snapshot_remaining", Self::SeekFile => "fs_seek",
            Self::TestStream | Self::TestDeliverAt | Self::TestDeliver | Self::TestEofAt
                | Self::TestResetAt | Self::TestWriteLimit | Self::TestSent
                | Self::TestDirectory | Self::TestSeed | Self::TestFailRename | Self::TestRenameCount
                | Self::TestRenameResult | Self::TestRenameMatches => unreachable!("checked before Wasm emission"),
            Self::ClockSet => "clock_set",
            Self::ClockNow => "clock_now_ms", Self::ClockTimer => "clock_timer", Self::ClockTimerEnd => "clock_timer_end", Self::ClockMonotonic => "clock_monotonic_ns", Self::RandNext => "rand_u64", Self::GrantNameByte => "grant_name_byte", Self::GrantLookup => "grant_lookup",
            Self::RandP384Agree => "rand_p384_agree",
            Self::RandP384Start => "rand_p384_start",
            Self::RandP384Public => "rand_p384_public",
            Self::RandP384Finish => "rand_p384_finish",
            Self::RandP384Close => "rand_p384_close",
            Self::EnvNameByte => "env_name_byte", Self::EnvLookup => "env_lookup", Self::EnvValueByte => "env_value_byte", Self::EnvNameAt => "env_name_at",
            Self::ArgsCount => "args_count", Self::ArgsSelect => "args_select", Self::ArgsByte => "args_byte",
            Self::NetAddrByte => "net_addr_byte", Self::NetOnly => "net_only", Self::NetConnect => "net_connect", Self::NetStatus => "net_status",
            Self::NetSendByte => "net_send_u8", Self::NetRecvByte => "net_recv_u8", Self::NetClose => "net_close", Self::NetAccept => "net_accept",
            Self::NetSend => "net_send", Self::NetRecv => "net_recv",
            Self::NetGroup => "net_group", Self::GroupAdd => "net_group_add", Self::GroupTake => "net_group_take", Self::NetWait => "net_wait",
            Self::NetTryRecv => "net_try_recv", Self::NetTrySend => "net_try_send", Self::NetTryAccept => "net_try_accept",
            Self::NetHandle => "net_handle", Self::NetAcceptedOn => "net_accepted_on",
            Self::NetDatagram => "net_datagram", Self::NetDatagramSend => "net_datagram_send", Self::NetDatagramRecv => "net_datagram_recv",
            Self::Poll => "reactor_poll",
            Self::ExecNameByte => "exec_name_byte", Self::ExecCommand => "exec_command", Self::ExecArgByte => "exec_arg_byte", Self::ExecArgEnd => "exec_arg_end",
            Self::ExecRun => "exec_run", Self::ExecStatus => "exec_status", Self::ExecOutByte => "exec_out_u8", Self::ExecCode => "exec_code",
            Self::ExecInputByte => "exec_input_u8", Self::ExecDeadline => "exec_deadline_ms", Self::ExecOutputLimit => "exec_output_limit", Self::ExecErrByte => "exec_err_u8",
            Self::ExecCwd => "exec_cwd", Self::ExecEnvNameByte => "exec_env_name_u8", Self::ExecEnvValueByte => "exec_env_value_u8", Self::ExecEnvEnd => "exec_env_end", Self::ExecShare => "exec_share", Self::ExecCwdByte => "exec_cwd_u8", Self::ExecPass => "exec_pass", Self::ExecDirectoryByte => "exec_directory_byte",
            Self::SecretNameByte => "secret_name_byte", Self::SecretGet => "secret_get", Self::SecretStatus => "secret_status", Self::SecretByte => "secret_byte",
            Self::SecretMessageByte => "secret_message_byte", Self::SecretHmac => "secret_hmac", Self::SecretDigestByte => "secret_digest_byte",
            Self::SecretHmacSha384 => "secret_hmac_sha384",
            Self::SignerPublicKey => "signer_public_key", Self::SignerSign => "signer_sign", Self::TlsSignerSign => "tls_signer_sign",
            Self::Mldsa87SignerPublicKey => "mldsa87_signer_public_key", Self::Mldsa87SignerSign => "mldsa87_signer_sign",
            Self::Aes128GcmSeal => "crypto_tls13_aes128gcm_seal",
            Self::Aes128GcmOpen => "crypto_tls13_aes128gcm_open",
            Self::Aes256GcmSeal => "crypto_tls13_aes256gcm_seal",
            Self::Aes256GcmOpen => "crypto_tls13_aes256gcm_open",
            Self::VerifyTag48 => "crypto_verify_tag48",
            Self::X509P384Verify => "crypto_x509_p384_verify",
            Self::P256Verify => "crypto_p256_verify",
            Self::RsaPkcs1Sha256Verify => "crypto_rsa_pkcs1_sha256_verify",
            Self::LocalExchange => "local_service_exchange",
            Self::Sha512 => "crypto_sha512", Self::MlDsa87Verify => "crypto_mldsa87_verify",
            Self::Sha256 => "crypto_sha256", Self::Sha384 => "crypto_sha384", Self::MlDsa65Verify => "crypto_mldsa65_verify",
        }
    }
    pub(super) fn family(self) -> Family {
        match self {
            Self::SnapshotRemaining => Family::FileSnapshot,
            Self::SeekFile => Family::FileSeek,
            Self::ClockMonotonic => Family::ClockSteady,
            Self::TestStream | Self::TestDeliverAt | Self::TestDeliver | Self::TestEofAt
                | Self::TestResetAt | Self::TestWriteLimit | Self::TestSent
                | Self::TestDirectory | Self::TestSeed | Self::TestFailRename | Self::TestRenameCount
                | Self::TestRenameResult | Self::TestRenameMatches => unreachable!("checked before Wasm emission"),
            Self::ClockSet => Family::TestClock,
            Self::ClockNow | Self::ClockTimer | Self::ClockTimerEnd => Family::Clock, Self::RandNext | Self::RandP384Agree | Self::RandP384Start | Self::RandP384Public | Self::RandP384Finish | Self::RandP384Close => Family::Rand, Self::GrantNameByte | Self::GrantLookup => Family::Grants,
            Self::EnvNameByte | Self::EnvLookup | Self::EnvValueByte => Family::Env,
            Self::EnvNameAt => Family::EnvNames,
            Self::NetDatagram | Self::NetDatagramSend | Self::NetDatagramRecv => Family::NetDatagrams,
            Self::ArgsCount | Self::ArgsSelect | Self::ArgsByte => Family::Args,
            Self::NetAddrByte | Self::NetOnly | Self::NetConnect | Self::NetStatus | Self::NetSendByte | Self::NetRecvByte | Self::NetClose | Self::NetAccept | Self::NetSend | Self::NetRecv
                | Self::NetGroup | Self::GroupAdd | Self::GroupTake | Self::NetWait | Self::NetTryRecv | Self::NetTrySend | Self::NetTryAccept
                | Self::NetHandle | Self::NetAcceptedOn => Family::Net,
            Self::ExecNameByte | Self::ExecCommand | Self::ExecArgByte | Self::ExecArgEnd | Self::ExecRun | Self::ExecStatus | Self::ExecOutByte | Self::ExecCode
                | Self::ExecInputByte | Self::ExecDeadline | Self::ExecOutputLimit | Self::ExecErrByte
                | Self::ExecCwd | Self::ExecEnvNameByte | Self::ExecEnvValueByte | Self::ExecEnvEnd | Self::ExecShare | Self::ExecCwdByte | Self::ExecPass | Self::ExecDirectoryByte => Family::Exec,
            Self::SecretNameByte | Self::SecretGet | Self::SecretStatus | Self::SecretByte | Self::SecretMessageByte | Self::SecretHmac | Self::SecretDigestByte
                | Self::SignerPublicKey | Self::SignerSign | Self::TlsSignerSign | Self::SecretHmacSha384
                | Self::Mldsa87SignerPublicKey | Self::Mldsa87SignerSign => Family::Secrets,
            Self::LocalExchange => Family::LocalService,
            Self::Sha256 | Self::Sha384 | Self::MlDsa65Verify | Self::Sha512 | Self::MlDsa87Verify
                | Self::Aes128GcmSeal | Self::Aes128GcmOpen | Self::Aes256GcmSeal | Self::Aes256GcmOpen
                | Self::VerifyTag48 | Self::X509P384Verify | Self::P256Verify | Self::RsaPkcs1Sha256Verify => Family::Crypto,
            Self::Poll => Family::Reactor,
            _ => Family::Files,
        }
    }
    /// The position of the operation's import after its family's authorizer.
    pub(super) fn ordinal(self) -> u32 {
        // The Wasm host already snapshots files on open.
        let import = if self == Self::OpenSnapshot { Self::OpenFile } else { self };
        import.family().ops().iter().position(|op| *op == import).expect("listed") as u32
    }
    /// Its import's index from the family's first import: past the authorizer, if any.
    pub(super) fn offset(self) -> u32 { u32::from(self.family().authorize().is_some()) + self.ordinal() }
    /// Host operations take i64 parameters and return one i64.
    pub(super) fn arity(self) -> usize {
        match self {
            Self::SignerSign | Self::TlsSignerSign | Self::MlDsa65Verify | Self::MlDsa87Verify
                | Self::RandP384Finish | Self::P256Verify | Self::SecretHmacSha384 | Self::Mldsa87SignerSign | Self::LocalExchange => 3,
            Self::RandP384Agree | Self::RsaPkcs1Sha256Verify => 4,
            Self::Aes128GcmSeal | Self::Aes128GcmOpen | Self::Aes256GcmSeal | Self::Aes256GcmOpen | Self::X509P384Verify => 5,
            _ => 2,
        }
    }
}

/// Tags used by the Wasm custom section and secret authorizer.
pub(super) fn secret_slot_tag(kind: SlotKind) -> u8 {
    match kind {
        SlotKind::Reveal => 0,
        SlotKind::Seal => 1,
        SlotKind::Signer => 2,
        SlotKind::TlsSigner => 3,
        SlotKind::Mldsa87Signer => 4,
    }
}
