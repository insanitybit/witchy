#[path = "../../../runtime/native/errno.rs"]
mod errno;
#[path = "../../../runtime/native/global.rs"]
mod global;
#[path = "../../../runtime/native/clock_random.rs"]
mod clock_random;
#[path = "../../../runtime/native/deadline.rs"]
mod deadline;
#[path = "../../../runtime/native/read_aliases.rs"]
mod read_aliases;
#[path = "../../../runtime/native/launch_lock.rs"]
mod launch_lock;
#[path = "../../../runtime/native/sys.rs"]
mod sys;
#[path = "../../../runtime/native/broker_directory.rs"]
mod broker_directory;
#[path = "../../../runtime/native/broker_path.rs"]
mod broker_path;
#[path = "../../../runtime/native/broker_transport.rs"]
mod broker_transport;
#[path = "../../../runtime/native/budget.rs"]
mod budget;
#[path = "../../../runtime/native/entry_budget.rs"]
mod entry_budget;
#[path = "../../../runtime/native/file_identity.rs"]
mod file_identity;
#[path = "../../../runtime/native/file_snapshot.rs"]
mod file_snapshot;
#[path = "../../../runtime/native/io_budget.rs"]
mod io_budget;
#[path = "../../../runtime/native/launch_args.rs"]
mod launch_args;
#[path = "../../../runtime/native/linux_stat.rs"]
mod linux_stat;
#[path = "../../../runtime/native/secret_guard.rs"]
mod secret_guard;
#[unsafe(no_mangle)]
extern "C" fn witchy_exec_guarded() -> bool {
    false
}
#[unsafe(no_mangle)]
extern "C" fn witchy_exec_program(_device: u64, _inode: u64) -> bool {
    false
}
