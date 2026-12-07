//! Linux Landlock and seccomp adapter.

use super::global::Global;
use super::sys::linux_abi as abi;
use super::sys::{self, Stream, perror};
use core::ffi::{c_char, c_int, c_long, c_void};

#[cfg(not(target_endian = "little"))]
compile_error!("native seccomp argument offsets require a little-endian architecture");

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    safe fn personality(value: u64) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
    safe fn close(fd: c_int) -> c_int;
    fn setvbuf(stream: *mut c_void, buffer: *mut c_char, mode: c_int, size: usize) -> c_int;
    static mut stdout: *mut c_void;
    static mut stdin: *mut c_void;
}

/// `close_range(first, last, 0)`: closes every descriptor numbered from
/// `first` to `last`. Zero on success.
fn close_range(first: u32, last: u32) -> c_long {
    // SAFETY: the call takes three integers and closes descriptors, which
    // touches no memory.
    unsafe { syscall(abi::CLOSE_RANGE as c_long, first, last, 0u32) }
}

/// `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)`. Zero on success.
fn set_no_new_privs() -> c_int {
    // SAFETY: the option takes integers only.
    unsafe { prctl(38, 1 as c_long, 0 as c_long, 0 as c_long, 0 as c_long) }
}

/// `prctl(PR_SET_DUMPABLE, 0, 0, 0, 0)`. Zero on success.
fn clear_dumpable() -> c_int {
    // SAFETY: the option takes integers only.
    unsafe { prctl(4, 0 as c_long, 0 as c_long, 0 as c_long, 0 as c_long) }
}

/// The Landlock ABI the kernel offers, or a negative value.
fn landlock_abi() -> c_long {
    const ABI_QUERY: u32 = 1;
    // SAFETY: a version query passes no attribute for the kernel to read.
    unsafe {
        syscall(
            abi::LANDLOCK_CREATE_RULESET as c_long,
            core::ptr::null::<u64>(),
            0usize,
            ABI_QUERY,
        )
    }
}

/// `landlock_restrict_self(rules, 0)`. Zero on success.
fn landlock_restrict_self(rules: c_int) -> c_long {
    // SAFETY: the call takes a descriptor and a flags word.
    unsafe { syscall(abi::LANDLOCK_RESTRICT_SELF as c_long, rules, 0u32) }
}

/// Close every inherited descriptor except granted streams and explicitly
/// retained descriptors, even when descriptor numbers are sparse.
pub(super) fn witchy_close_inherited_keeping(
    output: bool,
    input: bool,
    keep: &[c_int],
) -> bool {
    if keep.len() > 64 {
        return false;
    }
    let mut kept = [0u32; 67];
    let mut n = 0usize;
    for fd in [Some(2), output.then_some(1), input.then_some(0)]
        .into_iter()
        .flatten()
    {
        kept[n] = fd;
        n += 1;
    }
    for &fd in keep {
        if fd >= 0 {
            kept[n] = fd as u32;
            n += 1;
        }
    }
    kept[..n].sort_unstable();
    let mut from = 0u32;
    for &fd in &kept[..n] {
        if fd > from && close_range(from, fd - 1) != 0 {
            return false;
        }
        from = fd.saturating_add(1);
    }
    close_range(from, u32::MAX) == 0
}

fn witchy_close_inherited_descriptors(output: bool, input: bool, relay: c_int) -> bool {
    witchy_close_inherited_keeping(output, input, &[relay])
}

static SIGNING: Global<bool> = Global::new(false);

/// Establish process-wide restrictions before the supervisor opens grants or
/// creates children, so the broker and Exec descendants inherit them.
#[unsafe(no_mangle)]
extern "C" fn witchy_linux_prepare_supervisor() -> bool {
    if set_no_new_privs() != 0 || clear_dumpable() != 0 {
        perror(c"witchy: no_new_privs");
        return false;
    }
    true
}

#[unsafe(no_mangle)]
extern "C" fn witchy_sandbox_allow_signing() {
    SIGNING.set(true);
}

static CRYPTO_PRIVATE_WAKE: Global<bool> = Global::new(false);
static DRBG_CLEANUP: Global<bool> = Global::new(false);

#[cfg(witchy_native_aws_lc)]
pub(super) fn allow_crypto_private_wake() {
    CRYPTO_PRIVATE_WAKE.set(true);
}

#[cfg(witchy_native_aws_lc)]
pub(super) fn allow_drbg_cleanup() {
    DRBG_CLEANUP.set(true);
}

fn add_crypto_entropy_rule(code: &mut FilterBuilder, allow: u32, deny: u32) {
    if SIGNING.get() {
        code.syscall(abi::GETRANDOM, &[result(allow)]);
    } else if DRBG_CLEANUP.get() {
        // The provider overwrites its DRBG state at shutdown with
        // nonblocking entropy after generating randomness or running a self-test.
        const GRND_NONBLOCK: u32 = 1;
        code.syscall(abi::GETRANDOM, &[
            load(36), // flags high word
            equal(0, 1, 0),
            result(deny),
            load(32),
            equal(GRND_NONBLOCK, 0, 1),
            result(allow),
            result(deny),
        ]);
    }
}

fn add_crypto_futex_rule(code: &mut FilterBuilder, allow: u32, deny: u32) {
    if SIGNING.get() {
        code.syscall(abi::FUTEX, &[result(allow)]);
    } else if CRYPTO_PRIVATE_WAKE.get() {
        // glibc's pthread_once wakes a private futex during AWS-LC
        // initialization and cleanup. It cannot wake another process.
        const WAKE_PRIVATE: u32 = 129;
        code.syscall(abi::FUTEX, &[
            load(28), // operation high word
            equal(0, 1, 0),
            result(deny),
            load(24),
            equal(WAKE_PRIVATE, 0, 1),
            result(allow),
            result(deny),
        ]);
    }
}

fn restrict_filesystem() -> bool {
    let abi = landlock_abi();
    if abi < 0 {
        perror(c"native sandbox Landlock ABI query");
        return false;
    }
    if abi < 3 {
        Stream::stderr().put(c"native sandbox requires Landlock ABI 3 or newer\n");
        return false;
    }
    // The first fifteen filesystem rights run from EXECUTE through TRUNCATE.
    // This is the original one-field Landlock ruleset attribute.
    let rights: u64 = (1 << 15) - 1;
    let rules = unsafe {
        syscall(
            abi::LANDLOCK_CREATE_RULESET as c_long,
            &raw const rights,
            size_of::<u64>(),
            0u32,
        )
    };
    if rules < 0 {
        perror(c"native sandbox Landlock ruleset");
        return false;
    }
    let rules = rules as c_int;
    let ok = landlock_restrict_self(rules) == 0;
    if !ok {
        perror(c"native sandbox Landlock installation");
    }
    close(rules);
    ok
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Filter {
    code: u16,
    yes: u8,
    no: u8,
    value: u32,
}

const fn load(offset: u32) -> Filter {
    Filter {
        code: 0x20,
        yes: 0,
        no: 0,
        value: offset,
    }
}

const fn equal(value: u32, yes: u8, no: u8) -> Filter {
    Filter {
        code: 0x15,
        yes,
        no,
        value,
    }
}

const fn result(value: u32) -> Filter {
    Filter {
        code: 0x06,
        yes: 0,
        no: 0,
        value,
    }
}

// mprotect's protection argument must be exactly PROT_NONE.
const fn remove_memory_access(on_success: u32, deny: u32) -> [Filter; 7] {
    [
        load(36), // args[2] high word
        equal(0, 1, 0),
        result(deny),
        load(32),
        equal(0, 1, 0),
        result(deny),
        result(on_success),
    ]
}

fn restrict_syscalls(output: bool, allocator: bool) -> bool {
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001; // SECCOMP_RET_ERRNO | EPERM
    const KILL: u32 = 0x8000_0000;
    let write = if output { ALLOW } else { DENY };
    let stderr = if sys::stderr_enabled() { ALLOW } else { DENY };
    let allocate = if allocator { ALLOW } else { DENY };
    let mut code = FilterBuilder::new();
    code.add(&[
        load(4),                  // seccomp_data.arch
        equal(abi::AUDIT_ARCH, 1, 0),
        result(KILL),
        load(0),         // seccomp_data.nr
        equal(abi::EXIT, 0, 1), // exit
        result(ALLOW),
        equal(abi::EXIT_GROUP, 0, 1), // exit_group
        result(ALLOW),
        equal(abi::WRITE, 0, 6), // write
        load(16),        // args[0] low word
        equal(1, 0, 1),  // stdout
        result(write),
        equal(2, 0, 1),  // stderr
        result(stderr),
        result(DENY),
        equal(abi::BRK, 0, 1), // brk
        result(allocate),
        equal(abi::MUNMAP, 0, 1), // munmap
        result(allocate),
    ]);
    add_crypto_entropy_rule(&mut code, ALLOW, DENY);
    add_crypto_futex_rule(&mut code, ALLOW, DENY);
    code.syscall(abi::MPROTECT, &remove_memory_access(allocate, DENY)); // mprotect
    code.add(&[
        equal(abi::MMAP, 0, 13), // mmap
        load(36),          // args[2] high word
        equal(0, 1, 0),
        result(DENY),
        load(32),
        equal(3, 1, 0), // PROT_READ | PROT_WRITE
        result(DENY),
        load(44), // args[3] high word
        equal(0, 1, 0),
        result(DENY),
        load(40),
        equal(0x22, 1, 0), // MAP_PRIVATE | MAP_ANONYMOUS
        result(DENY),
        result(allocate),
        result(DENY),
    ]);
    if code.install() {
        return true;
    }
    perror(c"native sandbox seccomp installation");
    false
}

// The Linux brokered guest is confined to the granted streams and relay;
// the relay owns filesystem and networking access in a separate process.
fn restrict_relay_syscalls(output: bool, allocator: bool, input: bool, relay: c_int) -> bool {
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001;
    const KILL: u32 = 0x8000_0000;
    let mut code = FilterBuilder::new();
    code.add(&[
        load(4),
        equal(abi::AUDIT_ARCH, 1, 0),
        result(KILL),
        load(0),
        equal(abi::EXIT, 0, 1),
        result(ALLOW), // exit
        equal(abi::EXIT_GROUP, 0, 1),
        result(ALLOW), // exit_group
        equal(abi::CLOCK_GETTIME, 0, 1),
        result(ALLOW), // clock_gettime
        equal(abi::CLOCK_NANOSLEEP, 0, 1),
        result(ALLOW), // clock_nanosleep
        equal(abi::NANOSLEEP, 0, 1),
        result(ALLOW), // nanosleep
        equal(abi::GETRANDOM, 0, 1),
        result(ALLOW), // getrandom
        equal(abi::RT_SIGRETURN, 0, 1),
        result(ALLOW),   // rt_sigreturn
        equal(abi::WRITE, 0, 11), // write: only granted streams or relay
        load(20),
        equal(0, 1, 0),
        result(DENY),
        load(16),
        equal(1, 0, 1),
        result(if output { ALLOW } else { DENY }),
        equal(2, 0, 1),
        result(if sys::stderr_enabled() { ALLOW } else { DENY }),
        equal(relay as u32, 0, 1),
        result(ALLOW),
        result(DENY),
        equal(abi::SENDTO, 0, 7), // sendto: relay only
        load(20),
        equal(0, 1, 0),
        result(DENY),
        load(16),
        equal(relay as u32, 1, 0),
        result(DENY),
        result(ALLOW),
        equal(abi::READ, 0, 9), // read: only stdin or relay
        load(20),
        equal(0, 1, 0),
        result(DENY),
        load(16),
        equal(0, 0, 1),
        result(if input { ALLOW } else { DENY }),
        equal(relay as u32, 0, 1),
        result(ALLOW),
        result(DENY),
        equal(abi::BRK, 0, 1),
        result(ALLOW), // brk
        equal(abi::MUNMAP, 0, 1),
        result(ALLOW), // munmap
        equal(abi::MADVISE, 0, 1),
        result(ALLOW), // madvise
        equal(abi::MREMAP, 0, 1),
        result(ALLOW),     // mremap
    ]);
    add_crypto_futex_rule(&mut code, ALLOW, DENY);
    code.syscall(abi::MPROTECT, &remove_memory_access(if allocator { ALLOW } else { DENY }, DENY)); // mprotect
    code.add(&[
        equal(abi::MMAP, 0, 13), // mmap: anonymous private read/write only
        load(36),
        equal(0, 1, 0),
        result(DENY),
        load(32),
        equal(3, 1, 0),
        result(DENY),
        load(44),
        equal(0, 1, 0),
        result(DENY),
        load(40),
        equal(0x22, 1, 0),
        result(DENY),
        result(ALLOW),
        result(DENY),
    ]);
    if code.install() {
        return true;
    }
    perror(c"native sandbox seccomp installation");
    false
}

// Each rule starts with a syscall comparison that skips its whole body on a
// mismatch. Keeping the body with the comparison avoids hand-counted offsets.
struct FilterBuilder {
    code: [Filter; 256],
    len: usize,
}

impl FilterBuilder {
    fn new() -> Self {
        Self {
            code: [result(0); 256],
            len: 0,
        }
    }

    fn add(&mut self, instructions: &[Filter]) {
        let end = self.len + instructions.len();
        self.code[self.len..end].copy_from_slice(instructions);
        self.len = end;
    }

    fn syscall(&mut self, number: u32, body: &[Filter]) {
        #[cfg(kani)]
        assert!(body.len() <= usize::from(u8::MAX));
        self.add(&[equal(number, 0, body.len() as u8)]);
        self.add(body);
    }

    /// Installs the instructions added so far as this thread's seccomp
    /// filter: `seccomp(SECCOMP_SET_MODE_FILTER, 0, program)`. False when the
    /// kernel refuses it.
    #[cfg(not(kani))]
    fn install(&self) -> bool {
        #[repr(C)]
        struct Program {
            len: u16,
            filter: *const Filter,
        }
        let program = Program {
            len: self.len as u16,
            filter: self.code.as_ptr(),
        };
        // SAFETY: the program names `len` instructions of `code`, which holds
        // at least that many, and the kernel copies them during the call.
        unsafe { syscall(abi::SECCOMP as c_long, 1u32, 0u32, &raw const program) == 0 }
    }

    /// A proof checks the program where the runtime would install it.
    #[cfg(kani)]
    fn install(&self) -> bool {
        proofs::well_formed(self);
        true
    }
}

#[derive(Clone, Copy)]
struct BrokerFiles {
    aliases: [c_int; 2],
    output_link: bool,
    public_output: bool,
}

static BROKER_FILES: super::global::Global<BrokerFiles> = super::global::Global::new(BrokerFiles {
    aliases: [-1; 2],
    output_link: false,
    public_output: false,
});

pub(super) fn configure_broker_files(aliases: [c_int; 2], output_link: bool, public_output: bool) {
    BROKER_FILES.set(BrokerFiles { aliases, output_link, public_output });
}

fn restrict_broker_syscalls(dials: bool, signal_fd: c_int, message_fd: c_int, sqlite: bool, output_link: bool) -> bool {
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001;
    const KILL: u32 = 0x8000_0000;
    let mut code = FilterBuilder::new();
    code.add(&[load(4), equal(abi::AUDIT_ARCH, 1, 0), result(KILL), load(0)]);
    // Filesystem operations are further restricted by the Landlock ruleset.
    for number in [
        abi::READ, abi::WRITE, abi::READV, abi::WRITEV, abi::PREAD64, abi::PWRITE64, abi::LSEEK,
        abi::CLOSE, abi::OPENAT, abi::OPENAT2, abi::NEWFSTATAT, abi::FSTAT, abi::STATX,
        abi::GETDENTS64, abi::MKDIRAT, abi::UNLINKAT, abi::RENAMEAT, abi::RENAMEAT2, abi::FSYNC,
        abi::FDATASYNC, abi::FTRUNCATE, abi::FCNTL, abi::DUP, abi::DUP3,
    ] {
        code.syscall(number, &[result(ALLOW)]);
    }
    if output_link {
        code.syscall(abi::SYMLINKAT, &[result(ALLOW)]);
    }
    if BROKER_FILES.get().public_output && !sqlite {
        code.syscall(abi::FCHMOD, &[result(ALLOW)]);
    }
    if sqlite {
        // SQLite uses the effective owner, POSIX locks and journal setup. Landlock
        // further confines filesystem access to the database directory.
        for number in [
            abi::FALLOCATE, abi::FACCESSAT, abi::FCHMOD, abi::FCHOWN, abi::READLINKAT,
            abi::FUTEX, abi::GETEUID, abi::GETEGID, abi::FACCESSAT2,
        ] {
            code.syscall(number, &[result(ALLOW)]);
        }
    }
    code.syscall(
        abi::PIDFD_SEND_SIGNAL,
        &[
            load(16),
            equal(signal_fd as u32, 0, 1),
            result(if signal_fd >= 0 { ALLOW } else { DENY }),
            result(DENY),
        ],
    );
    code.syscall(abi::WAITID, &[result(if signal_fd >= 0 { ALLOW } else { DENY })]);
    code.syscall(
        abi::SENDMSG,
        &[
            load(16),
            equal(message_fd as u32, 0, 1),
            result(if message_fd >= 0 { ALLOW } else { DENY }),
            result(DENY),
        ],
    );
    code.syscall(
        abi::SOCKET,
        &[
            load(16),
            equal(2, 1, 0),
            equal(10, 0, 7),
            load(24),
            Filter {
                code: 0x54,
                yes: 0,
                no: 0,
                value: !(0x800 | 0x80000),
            },
            equal(1, 0, 4),
            load(32),
            equal(0, 1, 0),
            equal(6, 0, 1),
            result(if dials { ALLOW } else { DENY }),
            result(DENY),
        ],
    );
    // sendto may only use an already connected socket, with no destination.
    code.syscall(
        abi::SENDTO,
        &[
            load(52),
            equal(0, 1, 0),
            result(DENY),
            load(48),
            equal(0, 1, 0),
            result(DENY),
            result(ALLOW),
        ],
    );
    for number in [
        abi::CONNECT, abi::ACCEPT, abi::ACCEPT4, abi::SETSOCKOPT, abi::GETSOCKOPT,
        abi::GETSOCKNAME, abi::GETPEERNAME, abi::RECVFROM, abi::SHUTDOWN, abi::PPOLL,
        abi::PSELECT6, abi::CLOCK_GETTIME, abi::CLOCK_NANOSLEEP, abi::NANOSLEEP, abi::GETRANDOM,
        abi::BRK, abi::MUNMAP, abi::MREMAP, abi::MADVISE, abi::RT_SIGACTION, abi::RT_SIGPROCMASK,
        abi::RT_SIGRETURN, abi::GETPID, abi::GETTID, abi::GETUID, abi::EXIT, abi::EXIT_GROUP,
    ] {
        code.syscall(number, &[result(ALLOW)]);
    }
    for number in [abi::MMAP, abi::MPROTECT] {
        code.syscall(
            number,
            &[
                load(32),
                Filter {
                    code: 0x45,
                    yes: 0,
                    no: 1,
                    value: 4,
                },
                result(DENY),
                result(ALLOW),
            ],
        );
    }
    // glibc on x86-64 can use poll directly instead of ppoll.
    #[cfg(target_arch = "x86_64")]
    code.syscall(abi::POLL, &[result(ALLOW)]);
    code.add(&[result(DENY)]);
    code.install()
}

/// Confine the broker to already-opened directory roots and declared TCP ports.
/// `ports` must reference `port_count` initialized port numbers.
#[unsafe(no_mangle)]
unsafe extern "C" fn witchy_confine_broker(
    read_root: c_int,
    write_root: c_int,
    output_parent: c_int,
    ports: *const u16,
    port_count: u32,
    signal_fd: c_int,
    message_fd: c_int,
) -> bool {
    // SAFETY: this entry passes its initialized port list through unchanged.
    unsafe { confine_broker(read_root, write_root, output_parent, ports, port_count, signal_fd, message_fd, false) }
}

#[cfg(feature = "sqlite")]
pub(super) fn confine_sqlite(directory: c_int, output: c_int) -> bool {
    // SAFETY: a zero port count requires no port list.
    unsafe { confine_broker(-1, directory, output, core::ptr::null(), 0, -1, -1, true) }
}

unsafe fn confine_broker(
    read_root: c_int,
    write_root: c_int,
    output_parent: c_int,
    ports: *const u16,
    port_count: u32,
    signal_fd: c_int,
    message_fd: c_int,
    sqlite: bool,
) -> bool {
    if port_count != 0 && ports.is_null() {
        return false;
    }
    let abi = landlock_abi();
    if abi < 3 || (port_count != 0 && abi < 4) {
        return false;
    }
    const READ: u64 = (1 << 2) | (1 << 3);
    const WRITE: u64 =
        READ | (1 << 1) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 13) | (1 << 14);
    const OUTPUT: u64 = (1 << 1) | (1 << 5) | (1 << 8);
    const LINK_OUTPUT: u64 = READ | (1 << 5) | (1 << 12);
    const DATABASE: u64 = READ | OUTPUT | (1 << 14);
    #[repr(C)]
    struct Ruleset {
        fs: u64,
        net: u64,
        scoped: u64,
    }
    #[repr(C, packed)]
    struct PathRule {
        rights: u64,
        parent: c_int,
    }
    #[repr(C)]
    struct PortRule {
        rights: u64,
        port: u64,
    }
    let attr = Ruleset {
        fs: (1 << 15) - 1,
        net: if abi >= 4 { 3 } else { 0 },
        scoped: if abi >= 6 { 2 } else { 0 },
    };
    let size = if abi >= 4 {
        size_of::<Ruleset>()
    } else {
        size_of::<u64>()
    };
    let rules = unsafe { syscall(abi::LANDLOCK_CREATE_RULESET as c_long, &raw const attr, size, 0u32) };
    if rules < 0 {
        return false;
    }
    let rules = rules as c_int;
    let mut ok = true;
    let output_link = output_parent >= 0 && BROKER_FILES.get().output_link;
    for (parent, rights) in [
        (read_root, READ),
        (write_root, if sqlite { DATABASE } else { WRITE }),
        (output_parent, if output_link { LINK_OUTPUT } else { OUTPUT }),
    ].into_iter().chain(BROKER_FILES.get().aliases.map(|alias| (alias, READ))) {
        if parent >= 0 {
            let rule = PathRule { rights, parent };
            ok = ok
                && unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 1u32, &raw const rule, 0u32) == 0 };
        }
    }
    for i in 0..port_count as usize {
        if !ok {
            break;
        }
        let rule = PortRule {
            rights: 2,
            port: u64::from(unsafe { *ports.add(i) }),
        };
        ok = unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 2u32, &raw const rule, 0u32) == 0 };
    }
    ok = ok
        && set_no_new_privs() == 0
        && clear_dumpable() == 0
        && landlock_restrict_self(rules) == 0;
    close(rules);
    ok && restrict_broker_syscalls(port_count != 0, signal_fd, message_fd, sqlite, output_link)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_install_sandbox_with_relay(
    output: bool,
    allocator: bool,
    input: bool,
    relay: c_int,
) -> bool {
    if relay >= 0 && (relay <= 2 || sys::descriptor_flags(relay) < 0) {
        return false;
    }
    if relay < 0 {
        return witchy_install_sandbox(output, allocator);
    }
    if set_no_new_privs() != 0 || clear_dumpable() != 0 {
        perror(c"native sandbox process setup");
        return false;
    }
    // Prepare stdio before seccomp, since glibc otherwise probes the descriptor.
    static mut OUTPUT_BUFFER: [u8; 8192] = [0; 8192];
    static mut INPUT_BUFFER: [u8; 8192] = [0; 8192];
    if (output && unsafe { setvbuf(stdout, (&raw mut OUTPUT_BUFFER).cast(), 0, 8192) } != 0)
        || (input && unsafe { setvbuf(stdin, (&raw mut INPUT_BUFFER).cast(), 0, 8192) } != 0)
        || !restrict_filesystem()
        || !witchy_close_inherited_descriptors(output, input, relay)
    {
        return false;
    }
    restrict_relay_syscalls(output, allocator, input, relay)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_install_sandbox(output: bool, allocator: bool) -> bool {
    if allocator {
        let domain = personality(u32::MAX.into());
        if domain < 0 {
            perror(c"native sandbox process personality");
            return false;
        }
        if domain & 0x040_0000 != 0 {
            Stream::stderr().put(c"native sandbox requires non-executable data mappings\n");
            return false;
        }
    }
    if set_no_new_privs() != 0 || clear_dumpable() != 0 {
        perror(c"native sandbox process setup");
        return false;
    }
    if !restrict_filesystem() {
        return false;
    }
    if close_range(3, u32::MAX) != 0 {
        perror(c"native sandbox descriptor cleanup");
        return false;
    }
    close(0);
    if !output {
        close(1);
    }
    restrict_syscalls(output, allocator)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// What the kernel asks of a program, checked where the runtime would
    /// install it: it is not empty, it ends by returning, and every jump
    /// lands inside it.
    pub(super) fn well_formed(filter: &FilterBuilder) {
        assert!(0 < filter.len && filter.len <= filter.code.len());
        assert!(filter.code[filter.len - 1].code == 0x06);
        let at: usize = kani::any();
        kani::assume(at < filter.len);
        let instruction = &filter.code[at];
        if matches!(instruction.code, 0x15 | 0x45) {
            kani::cover!(
                instruction.yes > 8 || instruction.no > 8,
                "a long jump is checked"
            );
            assert!(at + 1 + usize::from(instruction.yes) < filter.len);
            assert!(at + 1 + usize::from(instruction.no) < filter.len);
        } else {
            assert!(matches!(instruction.code, 0x20 | 0x54 | 0x06));
            assert!(instruction.yes == 0 && instruction.no == 0);
        }
    }

    /// The unbrokered guest's filter is well formed whatever it is granted.
    #[kani::proof]
    fn the_guest_filter_is_well_formed() {
        SIGNING.set(kani::any());
        CRYPTO_PRIVATE_WAKE.set(kani::any());
        DRBG_CLEANUP.set(kani::any());
        assert!(restrict_syscalls(kani::any(), kani::any()));
    }

    /// The brokered guest's filter is well formed for every relay descriptor.
    #[kani::proof]
    fn the_relay_filter_is_well_formed() {
        SIGNING.set(kani::any());
        CRYPTO_PRIVATE_WAKE.set(kani::any());
        assert!(restrict_relay_syscalls(
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any()
        ));
    }

    /// The broker's filter is well formed for every descriptor it may keep,
    /// and no rule's body is longer than its one-byte skip can pass.
    #[kani::proof]
    #[kani::unwind(29)]
    fn the_broker_filter_is_well_formed() {
        assert!(restrict_broker_syscalls(
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any()
        ));
    }
}
