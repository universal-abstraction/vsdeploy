//! What both sides agree on about a session besides its messages: how long
//! it may be silent, and how the server says why it ended one.
use std::time::Duration;

/// How often a client with an open session pings.
pub const PING_EVERY: Duration = Duration::from_secs(10);
/// The server ends a session after this long without any input; several
/// pings fit into it.
pub const IDLE: Duration = Duration::from_mins(1);

/// Why `vsd-server session` ended a session its client had not closed: the
/// exit status of the process, which every transport carries. Any other
/// failure is status 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// No input for [`IDLE`].
    Idle,
    /// The client sent what the protocol does not allow.
    Violation,
}
impl SessionEnd {
    pub const fn status(self) -> u8 {
        match self {
            Self::Idle => 3,
            Self::Violation => 4,
        }
    }

    pub fn of(status: i32) -> Option<Self> {
        [Self::Idle, Self::Violation]
            .into_iter()
            .find(|end| i32::from(end.status()) == status)
    }
}
