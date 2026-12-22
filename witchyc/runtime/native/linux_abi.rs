//! Linux UAPI values used by the native runtime. The syscall numbers come from
//! the Linux arm64 and x86-64 (LP64) tables.

macro_rules! syscalls {
    ($($name:ident: $arm:literal, $x86:literal;)*) => {$(
        #[cfg(target_arch = "aarch64")]
        pub(crate) const $name: u32 = $arm;
        #[cfg(target_arch = "x86_64")]
        pub(crate) const $name: u32 = $x86;
    )*};
}

syscalls! {
    EVENTFD2: 19, 290;
    EPOLL_CREATE1: 20, 291;
    EPOLL_CTL: 21, 233;
    EPOLL_PWAIT: 22, 281;
    DUP: 23, 32;
    DUP3: 24, 292;
    FCNTL: 25, 72;
    MKDIRAT: 34, 258;
    UNLINKAT: 35, 263;
    RENAMEAT: 38, 264;
    FTRUNCATE: 46, 77;
    FALLOCATE: 47, 285;
    FACCESSAT: 48, 269;
    FCHMOD: 52, 91;
    FCHOWN: 55, 93;
    OPENAT: 56, 257;
    CLOSE: 57, 3;
    GETDENTS64: 61, 217;
    LSEEK: 62, 8;
    READ: 63, 0;
    WRITE: 64, 1;
    READV: 65, 19;
    WRITEV: 66, 20;
    PREAD64: 67, 17;
    PWRITE64: 68, 18;
    PSELECT6: 72, 270;
    PPOLL: 73, 271;
    READLINKAT: 78, 267;
    NEWFSTATAT: 79, 262;
    FSTAT: 80, 5;
    FSYNC: 82, 74;
    FDATASYNC: 83, 75;
    CAPGET: 90, 125;
    CAPSET: 91, 126;
    EXIT: 93, 60;
    EXIT_GROUP: 94, 231;
    WAITID: 95, 247;
    FUTEX: 98, 202;
    SET_ROBUST_LIST: 99, 273;
    SCHED_YIELD: 124, 24;
    CLONE: 220, 56;
    RSEQ: 293, 334;
    CLONE3: 435, 435;
    NANOSLEEP: 101, 35;
    CLOCK_GETTIME: 113, 228;
    CLOCK_NANOSLEEP: 115, 230;
    RT_SIGACTION: 134, 13;
    RT_SIGPROCMASK: 135, 14;
    RT_SIGRETURN: 139, 15;
    GETPID: 172, 39;
    GETUID: 174, 102;
    GETEUID: 175, 107;
    GETEGID: 177, 108;
    GETTID: 178, 186;
    SOCKET: 198, 41;
    ACCEPT: 202, 43;
    CONNECT: 203, 42;
    GETSOCKNAME: 204, 51;
    GETPEERNAME: 205, 52;
    SENDTO: 206, 44;
    RECVFROM: 207, 45;
    SETSOCKOPT: 208, 54;
    GETSOCKOPT: 209, 55;
    SHUTDOWN: 210, 48;
    SENDMSG: 211, 46;
    BRK: 214, 12;
    MUNMAP: 215, 11;
    MREMAP: 216, 25;
    MMAP: 222, 9;
    MPROTECT: 226, 10;
    MADVISE: 233, 28;
    ACCEPT4: 242, 288;
    RENAMEAT2: 276, 316;
    SYMLINKAT: 36, 266;
    SECCOMP: 277, 317;
    GETRANDOM: 278, 318;
    STATX: 291, 332;
    PIDFD_SEND_SIGNAL: 424, 424;
    IO_URING_SETUP: 425, 425;
    PIDFD_OPEN: 434, 434;
    CLOSE_RANGE: 436, 436;
    OPENAT2: 437, 437;
    FACCESSAT2: 439, 439;
    LANDLOCK_CREATE_RULESET: 444, 444;
    LANDLOCK_ADD_RULE: 445, 445;
    LANDLOCK_RESTRICT_SELF: 446, 446;
}

#[cfg(target_arch = "aarch64")]
pub(crate) const AUDIT_ARCH: u32 = 0xc000_00b7;
#[cfg(target_arch = "x86_64")]
pub(crate) const AUDIT_ARCH: u32 = 0xc000_003e;

#[cfg(target_arch = "aarch64")]
pub(crate) const O_DIRECTORY: i32 = 0o40000;
#[cfg(target_arch = "x86_64")]
pub(crate) const O_DIRECTORY: i32 = 0o200000;
#[cfg(target_arch = "aarch64")]
pub(crate) const O_NOFOLLOW: i32 = 0o100000;
#[cfg(target_arch = "x86_64")]
pub(crate) const O_NOFOLLOW: i32 = 0o400000;

#[cfg(any(target_arch = "x86_64", kani))]
pub(crate) const EPOLL_WAIT: u32 = 232;
#[cfg(any(target_arch = "x86_64", kani))]
pub(crate) const POLL: u32 = 7;

/// The calls from before the `*at` family, which arm64 does not have and glibc's plain
/// wrappers still make on x86-64: `stat`, `lstat`, `access`, `dup2`, `rename`, `mkdir`,
/// `rmdir`, `unlink` and `readlink`. Each does what an `*at` call (or `dup3`) can do.
#[cfg(any(target_arch = "x86_64", kani))]
pub(crate) const PLAIN_FILE_CALLS: [u32; 9] = [4, 6, 21, 33, 82, 83, 84, 87, 89];
