//! A command inside a running service over a session (docs/contracts/protocol.md,
//! "Exec"). The client opens it with [`ClientRequest::Exec`]; until its end the
//! session carries nothing else but pings:
//!
//! - standard input goes to the server as chunks of the request's stream, at
//!   most [`EXEC_WINDOW`] bytes beyond what the command has taken, so input
//!   nobody reads never stands before a ping;
//! - standard output comes as chunks of the request's stream, standard error
//!   as chunks of [`ExecStart::errors`];
//! - [`ExecEvent::Ended`] comes after the last byte of both. Output without
//!   it was cut.
//!
//! [`ClientRequest::Exec`]: crate::ClientRequest::Exec
use crate::{PageLimit, RequestId, query::Query};
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{
    InstallationId, LogicalName,
    exec::{Exec, ExecEnd, TerminalSize},
    operation::{AccessClass, Subject},
};

/// How many bytes of standard input may be on their way: sent by the client
/// and not yet taken by the command ([`ExecEvent::Taken`]).
pub const EXEC_WINDOW: usize = 1024 * 1024;

/// What to run in which service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecStart {
    pub installation: InstallationId,
    pub service: LogicalName,
    /// The words of a [`CommandLine`], which the server checks.
    ///
    /// [`CommandLine`]: vsdeploy_domain::exec::CommandLine
    pub command: Vec<String>,
    /// Give the command a terminal of this size. Both of its outputs then
    /// come as standard output.
    pub terminal: Option<TerminalSize>,
    /// Standard input follows; otherwise the command reads an empty one.
    pub input: bool,
    /// The stream of standard error.
    pub errors: RequestId,
    /// What the client calls the person: `user@machine`.
    pub client: Option<String>,
}

/// What the client says about the command it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecControl {
    /// Standard input ends here.
    EndOfInput,
    /// The terminal has another size now.
    Resize(TerminalSize),
}

/// What the server says about the command that runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecEvent {
    /// The command took so many more bytes of its input.
    Taken(u32),
    /// The command ended, and everything it wrote was sent.
    Ended(ExecEnd),
}

/// The commands that were run inside the services of an Installation, newest
/// first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecList {
    pub installation: InstallationId,
    pub limit: PageLimit,
}
impl Query for ExecList {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn access(&self) -> AccessClass {
        AccessClass::PrivateRead
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecPage {
    pub execs: Vec<Exec>,
}
