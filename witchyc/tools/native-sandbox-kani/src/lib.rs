//! Kani checks of the seccomp programs the Linux runtime builds. They sit in
//! `runtime/native/linux_sandbox.rs` under `cfg(kani)`, and have a crate of their own
//! because that file and macOS's `seatbelt.rs` export the same symbol.
//!
//! The filters are built from their arguments alone. `linux_sandbox.rs` also opens the
//! grants a launch gives it, which no proof here reaches: the modules below stand in for
//! the files it asks, so that this crate need not name most of the runtime.
#![allow(dead_code, unknown_lints, suspicious_runtime_symbol_definitions)]

#[path = "../../../runtime/native/global.rs"]
mod global;
#[path = "../../../runtime/native/linux_sandbox.rs"]
mod linux_sandbox;
#[path = "../../../runtime/native/sys.rs"]
mod sys;

fn foreign_code() -> bool {
    unreachable!()
}

mod net_access {
    pub(super) fn grant_descriptors() -> [i32; 5] {
        unreachable!()
    }
    pub(super) fn dial_ports() -> ([u16; 1], usize) {
        unreachable!()
    }
    pub(super) mod local_service {
        pub(crate) fn descriptor() -> i32 {
            unreachable!()
        }
    }
}

mod dir_access {
    pub(super) const SLOTS: usize = 1;
    pub(super) fn root_output_is_link() -> bool {
        unreachable!()
    }
    pub(super) fn user_paths_granted() -> bool {
        unreachable!()
    }
    pub(super) fn public_directory_output() -> bool {
        unreachable!()
    }
}

mod read_aliases {
    pub(super) const CAPACITY: usize = 1;
    pub(super) fn descriptors() -> [i32; CAPACITY] {
        unreachable!()
    }
}

mod exec_programs {
    pub(super) const SYSTEM: [&core::ffi::CStr; 1] = [c"/usr"];
    pub(super) fn unconfined() -> bool {
        unreachable!()
    }
    pub(super) fn configured() -> bool {
        unreachable!()
    }
    pub(super) fn descriptor() -> i32 {
        unreachable!()
    }
}

mod launch_lock {
    pub(super) fn descriptor() -> i32 {
        unreachable!()
    }
}

mod file_grant {
    pub(super) fn descriptor() -> i32 {
        unreachable!()
    }
}

mod io_state {
    pub(super) const GUEST: i32 = 0x3fff_fff0;
    pub(super) struct Io;
    impl Io {
        pub(super) fn held_directories(&self, _out: &mut [i32]) -> usize {
            unreachable!()
        }
    }
    pub(super) fn with<T>(_body: impl FnOnce(&mut Io) -> T) -> Option<T> {
        unreachable!()
    }
}
