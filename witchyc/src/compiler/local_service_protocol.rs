//! Shared bounds for an exchange over a connected Unix stream.

pub const REQUEST_LIMIT: usize = 1_048_576 + 16_384;
pub const REPLY_LIMIT: usize = 16_384;
pub const MAX_REPLY_LIMIT: usize = 20 * 1024 * 1024;

pub fn exchange_cost(length: usize, capacity: usize, reply_limit: usize) -> Option<u64> {
    if !(1..=REQUEST_LIMIT).contains(&length)
        || !(1..=MAX_REPLY_LIMIT).contains(&reply_limit)
        || !(1..=reply_limit).contains(&capacity)
    {
        return None;
    }
    Some((length + capacity + 8) as u64)
}

pub fn reply_length(header: [u8; 4], capacity: usize) -> Option<usize> {
    let length = u32::from_be_bytes(header) as usize;
    (1..=capacity).contains(&length).then_some(length)
}
