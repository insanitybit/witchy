//! The deadline an Exec command asks for.

/// No deadline: the command runs until it exits, as a spawned process does.
pub(super) const NONE: u32 = u32::MAX;

/// The command's time in milliseconds: what it asked for, or no deadline.
pub(super) fn command_ms(requested: u64) -> u32 {
    if requested == 0 {
        NONE
    } else {
        u32::try_from(requested).unwrap_or(NONE)
    }
}

#[cfg(test)]
#[test]
fn a_command_runs_for_what_it_asks_or_without_a_deadline() {
    assert_eq!(command_ms(0), NONE);
    assert_eq!(command_ms(900), 900);
    assert_eq!(command_ms(u64::MAX), NONE);
}
