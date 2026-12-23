//! Protocol-independent recovery decisions. A caller owns the I/O and drives
//! the returned deadline with its own clock. There is no worker per machine.
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Ssh,
    Mobile,
    MobileBrowse,
}

impl Policy {
    pub fn delay(self, failure: usize) -> Duration {
        let schedule: &[u64] = match self {
            Self::Ssh => &[1, 2, 5, 10, 30, 60, 120],
            Self::Mobile => &[1, 2, 4, 8, 16],
            Self::MobileBrowse => &[1, 2, 4, 8, 16, 30, 60, 120],
        };
        Duration::from_secs(schedule[failure.saturating_sub(1).min(schedule.len() - 1)])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Transient,
    AccessUnavailable,
    RequiresAction,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Network,
    Access,
    Suspended,
    Attention,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Connect,
    Wait(Wait),
    RetryAt(Instant),
}

/// One per demand. Environmental gates are independent: a path change must
/// not release an access wait, and an unlock never overrides an offline path.
#[derive(Debug)]
pub struct Recovery {
    policy: Policy,
    offline: bool,
    suspended: bool,
    blocked: Option<Wait>,
    failures: usize,
    deadline: Option<Instant>,
}

impl Recovery {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            offline: false,
            suspended: false,
            blocked: None,
            failures: 0,
            deadline: None,
        }
    }
    pub fn failed(&mut self, failure: Failure, now: Instant) {
        match failure {
            Failure::Transient => {
                self.failures = self.failures.saturating_add(1);
                self.deadline = Some(now + self.policy.delay(self.failures));
            }
            Failure::AccessUnavailable => self.blocked = Some(Wait::Access),
            Failure::RequiresAction => self.blocked = Some(Wait::Attention),
        }
    }
    pub fn progress(&mut self) {
        self.failures = 0;
        self.deadline = None;
        self.blocked = None;
    }
    pub fn path_changed(&mut self, available: bool) {
        self.offline = !available;
        self.deadline = None;
    }
    pub fn suspend(&mut self, suspended: bool) {
        self.suspended = suspended;
        if !suspended {
            self.deadline = None;
        }
    }
    pub fn access_changed(&mut self) {
        if self.blocked == Some(Wait::Access) {
            self.progress();
        }
    }
    pub fn retry(&mut self) {
        self.progress();
    }
    pub fn action(&self, now: Instant) -> Action {
        if self.suspended {
            return Action::Wait(Wait::Suspended);
        }
        if self.offline {
            return Action::Wait(Wait::Network);
        }
        if let Some(reason) = self.blocked {
            return Action::Wait(reason);
        }
        match self.deadline {
            Some(deadline) if deadline > now => Action::RetryAt(deadline),
            _ => Action::Connect,
        }
    }
}


