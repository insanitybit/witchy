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
    let _ = (output, input);
    // The standard numbers stay open: an ungranted one is the null device
    // (sys::reserve_standard_streams).
    for fd in [0, 1, 2] {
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


static SIGNING: Global<bool> = Global::new(false);

/// Establish process-wide restrictions before the launcher opens grants or
/// creates children, so Exec descendants inherit them.
#[unsafe(no_mangle)]
extern "C" fn witchy_linux_prepare_launcher() -> bool {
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

    /// Adds whole rules: a jump in them lands in them, or just past them.
    fn add(&mut self, instructions: &[Filter]) {
        #[cfg(kani)]
        proofs::jumps_stay(instructions);
        self.push(instructions);
    }

    fn push(&mut self, instructions: &[Filter]) {
        let end = self.len + instructions.len();
        self.code[self.len..end].copy_from_slice(instructions);
        self.len = end;
    }

    fn syscall(&mut self, number: u32, body: &[Filter]) {
        #[cfg(kani)]
        assert!(!body.is_empty() && body.len() <= usize::from(u8::MAX));
        self.push(&[equal(number, 0, body.len() as u8)]);
        self.add(body);
        #[cfg(kani)]
        proofs::PAST.set(true); // another call goes on to the next rule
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

// Landlock filesystem rights.
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
const EXECUTE: u64 = 1;
const DEVICE: u64 = READ_FILE | WRITE_FILE;
const READ: u64 = READ_FILE | READ_DIR;
const WRITE: u64 = READ | WRITE_FILE | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8) | (1 << 13) | (1 << 14);
const OUTPUT: u64 = WRITE_FILE | (1 << 5) | (1 << 8);
const LINK_OUTPUT: u64 = READ | (1 << 5) | (1 << 12);


/// A Landlock ruleset over every filesystem right and, when the kernel has
/// them, TCP bind and connect; `paths` are the descriptors and rights it
/// allows, and `dials` the TCP ports the program may connect to.
fn landlock(paths: &[(c_int, u64)], dials: &[u16]) -> bool {
    let abi = landlock_abi();
    if abi < 3 {
        Stream::stderr().put(c"native sandbox requires Landlock ABI 3 or newer\n");
        return false;
    }
    if !dials.is_empty() && abi < 4 {
        Stream::stderr().put(c"native sandbox requires Landlock ABI 4 for network grants\n");
        return false;
    }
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
    let size = if abi >= 6 {
        size_of::<Ruleset>()
    } else if abi >= 4 {
        2 * size_of::<u64>()
    } else {
        size_of::<u64>()
    };
    // SAFETY: the attribute is `size` readable bytes.
    let rules = unsafe { syscall(abi::LANDLOCK_CREATE_RULESET as c_long, &raw const attr, size, 0u32) };
    if rules < 0 {
        perror(c"native sandbox Landlock ruleset");
        return false;
    }
    let rules = rules as c_int;
    let mut ok = true;
    for &(parent, rights) in paths {
        if ok && parent >= 0 {
            let rule = PathRule { rights, parent };
            // SAFETY: the rule is one readable path-beneath attribute.
            ok = unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 1u32, &raw const rule, 0u32) == 0 };
        }
    }
    for &port in dials {
        if ok {
            let rule = PortRule { rights: 2, port: u64::from(port) };
            // SAFETY: the rule is one readable port attribute.
            ok = unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 2u32, &raw const rule, 0u32) == 0 };
        }
    }
    ok = ok && landlock_restrict_self(rules) == 0;
    if !ok {
        perror(c"native sandbox Landlock installation");
    }
    close(rules);
    ok
}

/// The system calls of a program that does its own file and network I/O.
/// Landlock bounds which files and ports those calls reach.
fn restrict_in_process_syscalls(dials: bool, output_link: bool, public_output: bool, foreign: bool, narrows: bool) -> bool {
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001;
    const KILL: u32 = 0x8000_0000;
    let mut code = FilterBuilder::new();
    code.add(&[load(4), equal(abi::AUDIT_ARCH, 1, 0), result(KILL), load(0)]);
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
    if public_output || foreign {
        code.syscall(abi::FCHMOD, &[result(ALLOW)]);
    }
    if narrows {
        // `Dir.confine` adds a Landlock layer, which can only remove access.
        for number in [abi::LANDLOCK_CREATE_RULESET, abi::LANDLOCK_ADD_RULE, abi::LANDLOCK_RESTRICT_SELF] {
            code.syscall(number, &[result(ALLOW)]);
        }
    }
    if foreign {
        // A package's C code, such as SQLite, uses the effective owner, POSIX locks, journal
        // setup and its directory's path (`readlink` of /proc/self/fd). Landlock still bounds
        // which files it reaches.
        for number in [
            abi::FALLOCATE, abi::FACCESSAT, abi::FCHOWN, abi::READLINKAT, abi::GETEUID,
            abi::GETEGID, abi::FACCESSAT2,
        ] {
            code.syscall(number, &[result(ALLOW)]);
        }
        #[cfg(any(target_arch = "x86_64", kani))]
        for number in abi::PLAIN_FILE_CALLS {
            code.syscall(number, &[result(ALLOW)]);
        }
    }
    // Entropy grants nothing: the runtime names temporary files with it and
    // the crypto provider seeds from it. The program reaches it only through
    // `Rand`.
    code.syscall(abi::GETRANDOM, &[result(ALLOW)]);
    // The program may start threads (`Thread.spawn`): `clone` only with
    // CLONE_THREAD, so no new process, and `clone3`, whose flags a filter
    // cannot read, answers ENOSYS so libc falls back to `clone`.
    const ENOSYS: u32 = 0x0005_0026;
    const CLONE_THREAD: u32 = 0x10000;
    code.syscall(abi::CLONE3, &[result(ENOSYS)]);
    code.syscall(
        abi::CLONE,
        &[
            load(16),
            Filter { code: 0x45, yes: 0, no: 1, value: CLONE_THREAD },
            result(ALLOW),
            result(DENY),
        ],
    );
    for number in [abi::FUTEX, abi::SET_ROBUST_LIST, abi::RSEQ, abi::SCHED_YIELD] {
        code.syscall(number, &[result(ALLOW)]);
    }
    // TCP and UDP sockets over IPv4 and IPv6 only, and only when an endpoint is granted.
    // Landlock limits the ports a TCP socket connects to. It has no rule for UDP, so which
    // address a datagram socket is connected to is the runtime's check alone (net_guest.rs);
    // `sendto` below still refuses a destination of the call's own.
    code.syscall(
        abi::SOCKET,
        &[
            load(16),
            equal(2, 1, 0),
            equal(10, 0, 12),
            load(24),
            Filter {
                code: 0x54,
                yes: 0,
                no: 0,
                value: !(0x800 | 0x80000),
            },
            // A stream socket, of protocol 0 or TCP.
            equal(1, 0, 4),
            load(32),
            equal(0, 1, 0),
            equal(6, 0, 6),
            result(if dials { ALLOW } else { DENY }),
            // A datagram socket, of protocol 0 or UDP.
            equal(2, 0, 4),
            load(32),
            equal(0, 1, 0),
            equal(17, 0, 1),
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
        abi::EPOLL_CREATE1, abi::EPOLL_CTL, abi::EPOLL_PWAIT, abi::EVENTFD2,
        abi::PSELECT6, abi::CLOCK_GETTIME, abi::CLOCK_NANOSLEEP, abi::NANOSLEEP,
        abi::BRK, abi::MUNMAP, abi::MREMAP, abi::MADVISE, abi::RT_SIGACTION, abi::RT_SIGPROCMASK,
        abi::RT_SIGRETURN, abi::GETPID, abi::GETTID, abi::GETUID, abi::EXIT, abi::EXIT_GROUP,
    ] {
        code.syscall(number, &[result(ALLOW)]);
    }
    // No mapping or protection change may make memory executable.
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
    #[cfg(any(target_arch = "x86_64", kani))]
    for number in [abi::POLL, abi::EPOLL_WAIT] {
        code.syscall(number, &[result(ALLOW)]);
    }
    code.add(&[result(DENY)]);
    if code.install() {
        return true;
    }
    perror(c"native sandbox seccomp installation");
    false
}

const DEVICES: [&core::ffi::CStr; 5] = [c"/dev/null", c"/dev/zero", c"/dev/random", c"/dev/urandom", c"/dev/tty"];
const PROGRAM_PATHS: usize = super::exec_programs::SYSTEM.len() + DEVICES.len() + 1;

/// What a program that may start others adds to its rules, opened here but for the last, the
/// grant's own directory. One the system does not have is -1. Landlock already refuses the
/// `/proc` entries that show another process's memory or environment outside this sandbox.
fn program_paths() -> [(c_int, u64); PROGRAM_PATHS] {
    const O_PATH: c_int = 0o10000000;
    const O_CLOEXEC: c_int = 0o2000000;
    let mut out = [(-1, 0u64); PROGRAM_PATHS];
    let system = super::exec_programs::SYSTEM.iter().map(|path| (path, READ | EXECUTE));
    for (place, (path, rights)) in out.iter_mut().zip(system.chain(DEVICES.iter().map(|path| (path, DEVICE)))) {
        *place = (sys::open(path, O_PATH | O_CLOEXEC), rights);
    }
    out[PROGRAM_PATHS - 1] = (super::exec_programs::descriptor(), READ | EXECUTE);
    out
}

fn close_program_paths(paths: &[(c_int, u64); PROGRAM_PATHS]) {
    for &(fd, _) in &paths[..PROGRAM_PATHS - 1] {
        if fd >= 0 {
            close(fd);
        }
    }
}

/// The filter of a program that may start others, which they inherit: programs of every kind,
/// so it refuses only what gets around Landlock. That is any socket but a local one without a
/// network grant (Landlock has no rule for UDP), and io_uring, whose calls no filter sees.
fn restrict_programs(dials: bool) -> bool {
    const ALLOW: u32 = 0x7fff_0000;
    const DENY: u32 = 0x0005_0001;
    const KILL: u32 = 0x8000_0000;
    let mut code = FilterBuilder::new();
    code.add(&[load(4), equal(abi::AUDIT_ARCH, 1, 0), result(KILL), load(0)]);
    // x86-64 numbers its x32 calls from here.
    #[cfg(any(target_arch = "x86_64", kani))]
    code.add(&[Filter { code: 0x45, yes: 0, no: 1, value: 0x4000_0000 }, result(DENY)]);
    code.syscall(abi::IO_URING_SETUP, &[result(DENY)]);
    if !dials {
        code.syscall(abi::SOCKET, &[load(16), equal(1, 0, 1), result(ALLOW), result(DENY)]);
    }
    code.add(&[result(ALLOW)]);
    if code.install() {
        return true;
    }
    perror(c"native sandbox seccomp installation");
    false
}

/// Confine a program that does its own I/O: Landlock allows only its granted
/// roots, files and TCP ports, and seccomp the calls that I/O makes. A program
/// that may start others passes both on to them. So its Landlock rules also let
/// the system's programs and those of its grant run, and its filter names only
/// what Landlock cannot bound (`restrict_programs`). Its manifest can ask for
/// neither (`exec_programs::unconfined`).
fn confine_in_process(output: bool, input: bool) -> bool {
    let [_, read_root, write_root, output_parent, staging] = super::net_access::grant_descriptors();
    let output_link = output_parent >= 0 && super::dir_access::root_output_is_link();
    let mut paths = [(-1, 0u64); 10 + super::read_aliases::CAPACITY + PROGRAM_PATHS];
    // A root granted with `policy = "user-paths"` reads what the user names, anywhere, until
    // `Dir.confine` adds a layer that reads only beneath what the program then holds.
    let everything = if super::dir_access::user_paths_granted() {
        const O_PATH: c_int = 0o10000000;
        sys::open(c"/", O_PATH | abi::O_DIRECTORY | 0o2000000)
    } else {
        -1
    };
    if super::dir_access::user_paths_granted() && everything < 0 {
        perror(c"native sandbox user paths");
        return false;
    }
    paths[0] = (if everything >= 0 { everything } else { read_root }, READ);
    paths[1] = (write_root, WRITE);
    paths[2] = (output_parent, if output_link { LINK_OUTPUT } else { OUTPUT });
    paths[3] = (staging, WRITE);
    let mut used = 4;
    for alias in super::read_aliases::descriptors() {
        paths[used] = (alias, READ);
        used += 1;
    }
    let exec = super::exec_programs::configured();
    let unconfined = super::exec_programs::unconfined();
    let mut programs = [(-1, 0u64); PROGRAM_PATHS];
    if exec && !unconfined {
        programs = program_paths();
        paths[used..used + PROGRAM_PATHS].copy_from_slice(&programs);
        used += PROGRAM_PATHS;
    }
    let (ports, count) = super::net_access::dial_ports();
    let installed = unconfined || landlock(&paths[..used], &ports[..count]);
    close_program_paths(&programs);
    if everything >= 0 {
        close(everything);
    }
    if !installed {
        return false;
    }
    let mut kept = [-1; 64];
    let held = held_descriptors(&mut kept);
    // A program that may start others keeps the descriptors it was started with, to pass on.
    if !exec && !witchy_close_inherited_keeping(output, input, &kept[..held]) {
        perror(c"native sandbox descriptor cleanup");
        return false;
    }
    if exec {
        return unconfined || restrict_programs(count != 0);
    }
    restrict_in_process_syscalls(
        count != 0,
        output_link,
        super::dir_access::public_directory_output(),
        super::foreign_code(),
        super::dir_access::user_paths_granted(),
    )
}

/// `Dir.confine` on a root granted with `policy = "user-paths"`: one more Landlock layer, in
/// which the program reads only beneath the directories it still holds, the root excepted.
/// A layer only ever removes access, and descriptors already open keep theirs. It binds the
/// calling thread and the threads it starts later, so it runs before any other thread.
pub(super) fn narrow_reads() -> bool {
    if super::exec_programs::unconfined() {
        // There is no sandbox to narrow.
        return true;
    }
    let mut held = [-1; 8 + super::read_aliases::CAPACITY + super::dir_access::SLOTS];
    let mut used = 0;
    let [_, _, write_root, output_parent, staging] = super::net_access::grant_descriptors();
    for fd in [write_root, output_parent, staging].into_iter().chain(super::read_aliases::descriptors()) {
        if fd >= 0 {
            held[used] = fd;
            used += 1;
        }
    }
    used += super::io_state::with(|io| io.held_directories(&mut held[used..])).unwrap_or(0);
    // The original one-field ruleset attribute: this layer handles reading alone.
    let handled: u64 = READ;
    // SAFETY: the attribute is one readable u64.
    let rules = unsafe { syscall(abi::LANDLOCK_CREATE_RULESET as c_long, &raw const handled, size_of::<u64>(), 0u32) };
    if rules < 0 {
        return false;
    }
    let rules = rules as c_int;
    #[repr(C, packed)]
    struct PathRule {
        rights: u64,
        parent: c_int,
    }
    let mut ok = true;
    for &parent in &held[..used] {
        let rule = PathRule { rights: READ, parent };
        // SAFETY: the rule is one readable path-beneath attribute.
        ok = ok && unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 1u32, &raw const rule, 0u32) == 0 };
    }
    if super::exec_programs::configured() {
        // The programs it starts still have to read themselves.
        let programs = program_paths();
        for &(parent, rights) in programs.iter().filter(|(fd, _)| *fd >= 0) {
            let rule = PathRule { rights: rights & READ, parent };
            // SAFETY: the rule is one readable path-beneath attribute.
            ok = ok && unsafe { syscall(abi::LANDLOCK_ADD_RULE as c_long, rules, 1u32, &raw const rule, 0u32) == 0 };
        }
        close_program_paths(&programs);
    }
    ok = ok && landlock_restrict_self(rules) == 0;
    close(rules);
    ok
}

/// What the program itself holds open across confinement.
fn held_descriptors(out: &mut [c_int; 64]) -> usize {
    let mut used = 0;
    let mut keep = |fd: c_int| {
        if fd >= 0 && used < out.len() {
            out[used] = fd;
            used += 1;
        }
    };
    super::net_access::grant_descriptors().into_iter().for_each(&mut keep);
    keep(super::launch_lock::descriptor());
    keep(super::net_access::local_service::descriptor());
    keep(super::file_grant::descriptor());
    super::read_aliases::descriptors().into_iter().for_each(&mut keep);
    keep(super::exec_programs::descriptor());
    used
}

#[unsafe(no_mangle)]
extern "C" fn witchy_confine(
    output: bool,
    allocator: bool,
    input: bool,
    channel: c_int,
) -> bool {
    // Every launch confines itself in process: the channel is the in-process
    // one, or -1 for a launch whose grants opened nothing.
    if channel != super::io_state::GUEST && channel != -1 {
        return false;
    }
    if allocator && !data_mappings_not_executable() {
        return false;
    }
    if set_no_new_privs() != 0 || clear_dumpable() != 0 {
        perror(c"native sandbox process setup");
        return false;
    }
    if !sys::reserve_standard_streams(output, input, super::exec_programs::configured()) {
        return false;
    }
    // witchy_launch_console has already installed the stdout buffer
    // with the requested mode. Only stdin still needs storage here.
    static mut INPUT_BUFFER: [u8; 8192] = [0; 8192];
    if input && unsafe { setvbuf(stdin, (&raw mut INPUT_BUFFER).cast(), 0, 8192) } != 0 {
        return false;
    }
    confine_in_process(output, input)
}

#[unsafe(no_mangle)]
extern "C" fn witchy_install_sandbox(output: bool, allocator: bool) -> bool {
    if allocator && !data_mappings_not_executable() {
        return false;
    }
    if set_no_new_privs() != 0 || clear_dumpable() != 0 {
        perror(c"native sandbox process setup");
        return false;
    }
    if !sys::reserve_standard_streams(output, false, false) || !restrict_filesystem() {
        return false;
    }
    if close_range(3, u32::MAX) != 0 {
        perror(c"native sandbox descriptor cleanup");
        return false;
    }
    restrict_syscalls(output, allocator)
}

/// Whether the process personality leaves readable mappings non-executable
/// (no READ_IMPLIES_EXEC), as the filter's mapping rules assume.
fn data_mappings_not_executable() -> bool {
    let domain = personality(u32::MAX.into());
    if domain < 0 {
        perror(c"native sandbox process personality");
        return false;
    }
    if domain & 0x040_0000 != 0 {
        Stream::stderr().put(c"native sandbox requires non-executable data mappings\n");
        return false;
    }
    true
}

#[cfg(kani)]
mod proofs {
    use super::*;

    // What the kernel asks of a program: it is not empty, it ends by returning, and every
    // jump lands inside it. A rule is checked as it is added: its jumps land in it or just
    // past it. So the last one only has to return whatever happens.

    /// Checks one call's instructions: known ones, whose jumps go no further than the
    /// instruction after the last.
    pub(super) fn jumps_stay(instructions: &[Filter]) {
        for (at, instruction) in instructions.iter().enumerate() {
            if matches!(instruction.code, 0x15 | 0x45) {
                let furthest = usize::from(instruction.yes.max(instruction.no));
                kani::cover!(furthest > 8, "a long jump is checked");
                assert!(at + 1 + furthest <= instructions.len());
            } else {
                assert!(matches!(instruction.code, 0x20 | 0x54 | 0x06));
                assert!(instruction.yes == 0 && instruction.no == 0);
            }
        }
        let last = instructions.len() - 1;
        let jumps_past = instructions
            .iter()
            .enumerate()
            .any(|(at, one)| at + 1 + usize::from(one.yes.max(one.no)) > last && at != last);
        PAST.set(jumps_past || instructions[last].code != 0x06);
    }

    /// Whether the last rule added can go on to what follows it.
    pub(super) static PAST: Global<bool> = Global::new(true);

    /// Checks a program where the runtime would install it.
    pub(super) fn well_formed(filter: &FilterBuilder) {
        assert!(0 < filter.len && filter.len <= filter.code.len());
        assert!(!PAST.get(), "the program ends by returning");
    }

    /// The plan-less filter is well formed whatever it is granted. What decides its length is
    /// taken case by case: with a symbolic length the solver runs out of memory.
    #[kani::proof]
    #[kani::unwind(21)]
    fn the_guest_filter_is_well_formed() {
        for chosen in 0u8..8 {
            SIGNING.set(chosen & 1 != 0);
            CRYPTO_PRIVATE_WAKE.set(chosen & 2 != 0);
            DRBG_CLEANUP.set(chosen & 4 != 0);
            assert!(restrict_syscalls(kani::any(), kani::any()));
        }
    }


    /// The filter that started programs inherit is well formed with and without a network grant.
    #[kani::proof]
    #[kani::unwind(33)]
    fn the_programs_filter_is_well_formed() {
        assert!(restrict_programs(kani::any()));
    }

    /// The in-process filter is well formed for every grant, and no rule's
    /// body is longer than its one-byte skip can pass. A proof builds the
    /// x86-64 rules on any host, as that program is the longer one.
    #[kani::proof]
    #[kani::unwind(33)]
    fn the_in_process_filter_is_well_formed() {
        assert!(restrict_in_process_syscalls(
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any()
        ));
    }
}
