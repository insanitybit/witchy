//! The run's budget of created directory entries.

pub(super) fn available(run: u64) -> bool {
    run != 0
}

pub(super) fn limited(run: u64) -> bool {
    run != u64::MAX
}

pub(super) fn spend(run: &mut u64) {
    if *run != u64::MAX {
        *run -= 1;
    }
}

#[cfg(test)]
#[test]
fn the_budget_limits_creation() {
    let mut run = 1;
    assert!(limited(run) && available(run));
    spend(&mut run);
    assert!(!available(run));
    let mut unlimited = u64::MAX;
    spend(&mut unlimited);
    assert!(!limited(unlimited) && available(unlimited));
}
