//! One permanently owned scheduler handle may have at most one loan to
//! a team. Until collection the scheduler must not read even the paused
//! word or status. Cancellation can mark the ticket while the team owns
//! the stack. The scheduler still waits for the same ticket to complete.
pub(super) struct Handoff {
    ticket: u64,
    sent_cancel: bool,
    pub(super) home: usize,
}

pub(super) enum State {
    Local,
    Running(u64),
    Returned { sent_cancel: bool },
}

impl Handoff {
    pub(super) const NEW: Self = Self {
        ticket: 0,
        sent_cancel: false,
        home: usize::MAX,
    };

    pub(super) fn pending(&self) -> bool {
        self.ticket != 0
    }

    pub(super) fn poll(&mut self, take: impl FnOnce(u64) -> Option<usize>) -> State {
        if !self.pending() {
            return State::Local;
        }
        let Some(home) = take(self.ticket) else {
            return State::Running(self.ticket);
        };
        self.home = home;
        self.ticket = 0;
        State::Returned {
            sent_cancel: self.sent_cancel,
        }
    }

    // A zero ticket leaves the stack local. Publication is attempted
    // only after the previous step has returned all access to its stack.
    pub(super) fn lend(&mut self, cancelled: bool, submit: impl FnOnce(usize) -> u64) -> u64 {
        if !self.pending() {
            self.sent_cancel = cancelled;
            self.ticket = submit(self.home);
        }
        self.ticket
    }
}
