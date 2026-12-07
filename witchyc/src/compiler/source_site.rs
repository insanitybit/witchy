//! The target-independent source span encoded by `source_site()`.

const OFFSET_BITS: u32 = 21;

pub(super) fn encode(start: usize, end: usize) -> u64 {
    ((start as u64) << OFFSET_BITS) + end as u64 + 1
}

pub(super) fn start(site: u64) -> Option<usize> {
    site.checked_sub(1).map(|encoded| (encoded >> OFFSET_BITS) as usize)
}
