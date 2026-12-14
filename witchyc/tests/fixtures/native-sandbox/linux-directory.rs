// The directory grant: publication, protected names and secret objects.
#[path = "../../../runtime/native/errno.rs"]
mod errno;
#[path = "../../../runtime/native/global.rs"]
mod global;
#[path = "../../../runtime/native/deadline.rs"]
mod deadline;
#[path = "../../../runtime/native/clock_random.rs"]
mod clock_random;
#[path = "../../../runtime/native/read_aliases.rs"]
mod read_aliases;
#[path = "../../../runtime/native/launch_lock.rs"]
mod launch_lock;
#[path = "../../../runtime/native/sys.rs"]
mod sys;
#[path = "../../../runtime/native/dir_access.rs"]
mod dir_access;
#[path = "../../../runtime/native/grant_path.rs"]
mod grant_path;
#[path = "../../../runtime/native/file_identity.rs"]
mod file_identity;
#[path = "../../../runtime/native/file_grant.rs"]
mod file_grant;
#[path = "../../../runtime/native/launch_args.rs"]
mod launch_args;
#[path = "../../../runtime/native/linux_stat.rs"]
mod linux_stat;
#[path = "../../../runtime/native/secret_guard.rs"]
mod secret_guard;
/// The runtime lock: this test runs one thread.
mod threads {
    pub(super) fn publication<R>(f: impl FnOnce() -> R) -> R { f() }
    pub(super) fn unlocked<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
}
#[unsafe(no_mangle)]
extern "C" fn witchy_exec_guarded() -> bool {
    false
}
#[unsafe(no_mangle)]
extern "C" fn witchy_exec_program(_device: u64, _inode: u64) -> bool {
    false
}
