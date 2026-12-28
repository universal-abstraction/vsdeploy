//! A command a person runs inside a running service (`vsd exec`). The backend
//! finds the service's container and describes the native command; the core
//! runs it (B2), carries its streams and decides when it has to end.
use crate::{BackendError, NativeCommand, Work};
use vsdeploy_domain::{ExecId, LogicalName, exec::CommandLine, plan::Plan};

/// The one container a command runs in, in the backend's own words. A restart
/// makes another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside(pub String);

/// What to run inside a container.
#[derive(Clone, Copy, Debug)]
pub struct EnterRequest<'a> {
    pub exec: ExecId,
    pub inside: &'a Inside,
    pub command: &'a CommandLine,
    /// The command gets a terminal; the native command is run on one.
    pub terminal: bool,
    /// The command reads the native command's standard input.
    pub input: bool,
}

pub trait Execution {
    /// The container of `service` that runs now; `None` when none does.
    fn inside(
        &self,
        plan: &Plan,
        service: &LogicalName,
        work: &mut dyn Work,
    ) -> Result<Option<Inside>, BackendError>;
    /// Whether that very container still runs.
    fn still_runs(&self, inside: &Inside, work: &mut dyn Work) -> Result<bool, BackendError>;
    /// The native command that runs the request to its end: it passes the
    /// standard streams through unchanged and ends with the command's exit
    /// code. What it runs is marked so that [`Execution::end`] finds it.
    fn enter(&self, request: &EnterRequest<'_>) -> NativeCommand;
    /// End whatever still runs of `exec`, whether or not its native command
    /// does. It is asked to end first and killed soon after. Nothing left is
    /// a success, and it is safe to repeat.
    fn end(&self, exec: ExecId, work: &mut dyn Work) -> Result<(), BackendError>;
}
