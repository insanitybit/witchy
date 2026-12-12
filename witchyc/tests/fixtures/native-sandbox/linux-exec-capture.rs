#[path = "../../../runtime/native/errno.rs"]
mod errno;
#[path = "../../../runtime/native/global.rs"]
mod global;
#[path = "../../../runtime/native/sys.rs"]
mod sys;
#[path = "../../../runtime/native/clock_random.rs"]
mod clock_random;
#[path = "../../../runtime/native/deadline.rs"]
mod deadline;
#[path = "../../../runtime/native/exec_capture.rs"]
mod exec_capture;
/// The in-process channel number the runtime gives its in-process I/O.
mod io_state {
    pub(super) const GUEST: core::ffi::c_int = 0x3fff_fff0;
}
#[path = "../../../runtime/native/exec_pending.rs"]
mod exec_pending;
#[path = "../../../runtime/native/linux_stat.rs"]
mod linux_stat;
#[path = "../../../runtime/native/socket_primitives.rs"]
mod socket_primitives;
