//! Shared layout of the runtime's single-producer output buffer.
use core::sync::atomic::AtomicUsize;

pub const CAPACITY: usize = 16 * 1024;

#[repr(C)]
pub struct Window {
    pub length: AtomicUsize,
    pub limit: usize,
    pub data: [u8; CAPACITY],
}
