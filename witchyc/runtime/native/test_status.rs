//! Private exit statuses shared by the native case runner and test adapters.
//! Stderr may be closed. Never send paths or file contents to the runner.
pub const TEST_LIMIT: i32 = 110;
pub const BAD_SEED: i32 = 111;
pub const BAD_SCRIPT: i32 = 112;
pub const UNUSED_FAULT: i32 = 113;
pub const CLOSED_HANDLE: i32 = 114;
pub const UNSUPPORTED_IO: i32 = 115;
