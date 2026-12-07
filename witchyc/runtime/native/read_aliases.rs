//! Read-only aliases at the root of one manifest-bound directory grant.

use super::{global::Global, sys};
use core::ffi::{CStr, c_int};
#[cfg(target_os = "linux")]
use super::linux_stat::{Stat, stat};
#[cfg(target_os = "macos")]
use super::seatbelt::{Stat, stat};

pub(super) const CAPACITY: usize = 2;

#[derive(Clone, Copy)]
struct Alias {
    name: [u8; 32],
    length: usize,
    fd: c_int,
}

const EMPTY: Alias = Alias { name: [0; 32], length: 0, fd: -1 };
static ALIASES: Global<[Alias; CAPACITY]> = Global::new([EMPTY; CAPACITY]);

unsafe extern "C" {
    safe fn close(fd: c_int) -> c_int;
}

pub(super) fn descriptors() -> [c_int; CAPACITY] {
    ALIASES.get().map(|alias| alias.fd)
}

pub(super) fn close_launcher_copy() {
    for fd in descriptors() {
        if fd >= 0 {
            close(fd);
        }
    }
    ALIASES.set([EMPTY; CAPACITY]);
}

/// Transfer ownership of `fd` only after storing a distinct plain name.
pub(super) fn bind(name: &CStr, fd: c_int) -> bool {
    let name = name.to_bytes();
    let mut slots = ALIASES.get();
    if !(1..=32).contains(&name.len()) || fd <= 2
        || !name[0].is_ascii_lowercase()
        || !name.iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        || slots.iter().any(|alias| alias.fd >= 0 && alias.name[..alias.length] == *name)
    {
        return false;
    }
    let Some(slot) = slots.iter_mut().find(|alias| alias.fd < 0) else { return false; };
    slot.name[..name.len()].copy_from_slice(name);
    slot.length = name.len();
    slot.fd = fd;
    ALIASES.set(slots);
    true
}

pub(super) fn resolve(path: &[u8]) -> Option<(c_int, usize)> {
    let first = path.iter().position(|&byte| byte == b'/').unwrap_or(path.len());
    ALIASES.get().into_iter().find(|alias| alias.fd >= 0 && path[..first] == alias.name[..alias.length])
        .map(|alias| (alias.fd, (first + 1).min(path.len())))
}

fn same(first: &Stat, other: &Stat) -> bool {
    first.device == other.device && first.inode == other.inode
}

/// Fail closed on an unwalkable ancestry. The retained descriptors, not the
/// launch arguments, decide whether two grant roots overlap.
fn outside(mut fd: c_int, ancestor: &Stat) -> bool {
    #[cfg(target_os = "macos")]
    const DIR: c_int = 0x0010_0000 | 0x0100_0000;
    #[cfg(target_os = "linux")]
    const DIR: c_int = super::sys::linux_abi::O_DIRECTORY | 0o2000000;
    let mut owned = false;
    let result = loop {
        let Some(current) = stat(fd) else { break false; };
        if same(&current, ancestor) {
            break false;
        }
        let parent = sys::openat(fd, c"..", DIR);
        if parent < 0 {
            break false;
        }
        if owned {
            close(fd);
        }
        fd = parent;
        owned = true;
        let Some(above) = stat(fd) else { break false; };
        if same(&current, &above) {
            break true;
        }
    };
    if owned {
        close(fd);
    }
    result
}

pub(super) fn disjoint(fd: c_int, other: c_int) -> bool {
    stat(fd).zip(stat(other)).is_some_and(|(first, second)|
        outside(fd, &second) && outside(other, &first))
}
