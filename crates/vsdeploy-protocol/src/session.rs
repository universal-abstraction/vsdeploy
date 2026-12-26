//! What both sides agree on about a session besides its messages: how long
//! it may be silent, and how the server says why it ended one.
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How often a client with an open session pings.
pub const PING_EVERY: Duration = Duration::from_secs(10);
/// The server ends a session after this long without any input; several
/// pings fit into it.
pub const IDLE: Duration = Duration::from_mins(1);

/// Why the server ends a session its client has not closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionEnd {
    /// No input for [`IDLE`].
    Idle,
    /// The client sent what the protocol does not allow.
    Violation,
}
