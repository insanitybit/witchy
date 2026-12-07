pub(crate) const DEFAULT_BYTES: u64 = 1 << 20;
pub(crate) const MAX_BYTES: u64 = 2 * DEFAULT_BYTES;
pub(crate) const MAX_DIRECTORY_WRITE_BYTES: u64 = MAX_BYTES + 16_384 + 192;
// A direct output can commit a full checkpoint and its associated payload together.
pub(crate) const MAX_ROOT_WRITE_BYTES: u64 = MAX_DIRECTORY_WRITE_BYTES + DEFAULT_BYTES;

pub(crate) fn locked_link_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !matches!(name, b"." | b"..")
        && name.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'.' | b'_' | b'-'))
}
