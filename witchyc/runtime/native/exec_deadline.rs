//! Deadline sent by an Exec capability to the broker.

use core::sync::atomic::{AtomicU32, Ordering};

#[path = "exec_deadline_limits.rs"]
mod limits;
pub(super) use limits::MAX_MS;

// Set by the manifest-bound launcher before it starts a broker or runner.
// Every descendant inherits the same ceiling.
static CEILING: AtomicU32 = AtomicU32::new(limits::DEFAULT_MS);

pub(super) fn configure(value: u32) {
    CEILING.store(value, Ordering::Relaxed);
}

pub(super) fn ceiling() -> u32 {
    CEILING.load(Ordering::Relaxed)
}

pub(super) fn command_ms(requested: u64, launch_remaining: Option<u64>, ceiling: u32) -> u64 {
    let ceiling = u64::from(ceiling);
    let command = if requested == 0 { ceiling } else { requested.min(ceiling) };
    command.min(launch_remaining.unwrap_or(u64::MAX))
}

#[cfg(test)]
#[test]
fn defaults_to_two_seconds_and_uses_the_earliest_deadline() {
    assert_eq!(command_ms(0, None, limits::DEFAULT_MS), 2000);
    assert_eq!(command_ms(0, Some(2500), limits::DEFAULT_MS), 2000);
    assert_eq!(command_ms(0, Some(700), limits::DEFAULT_MS), 700);
    assert_eq!(command_ms(900, None, limits::DEFAULT_MS), 900);
    assert_eq!(command_ms(900, Some(700), limits::DEFAULT_MS), 700);
    assert_eq!(command_ms(900, Some(0), limits::DEFAULT_MS), 0);
}


#[cfg(test)]
#[test]
fn a_configured_ceiling_clamps_each_command_and_the_launch_can_end_earlier() {
    assert_eq!(command_ms(0, None, MAX_MS), u64::from(MAX_MS));
    assert_eq!(command_ms(50_000, None, 30_000), 30_000);
    assert_eq!(command_ms(50_000, Some(20_000), 30_000), 20_000);
    assert_eq!(command_ms(20_000, None, 30_000), 20_000);
}
