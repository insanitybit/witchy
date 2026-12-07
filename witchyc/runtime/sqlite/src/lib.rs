//! Scoped SQLite transactions shared by Witchy execution engines.

mod grant;
mod transaction;

pub use grant::{Grant, Rights};
#[cfg(any(target_os = "macos", all(target_os = "linux", any(target_arch = "aarch64", target_arch = "x86_64"))))]
pub use transaction::maintenance::{copy_database, publish_directory, snapshot_database, verify_database};
#[cfg(feature = "test-support")]
pub use transaction::tests as test_support;

const MAX_PLAN: usize = 16_384;
const MAX_BINDINGS: usize = 32_768;
const MAX_BLOB: usize = 1_048_576;
const DEFAULT_REPLY_BYTES: usize = 16_384;
pub const MAX_REPLY_BYTES: usize = 2 << 20;

/// Bounds checked before opening a database or reserving buffers for a request.
pub fn request_fits(plan: usize, bindings: usize, blob: usize, capacity: usize) -> bool {
    plan <= MAX_PLAN && bindings <= MAX_BINDINGS && blob <= MAX_BLOB && capacity != 0
}
