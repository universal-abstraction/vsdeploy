//! Commands inside the running services of an Installation: they belong to
//! the session that runs them, so there is no ticket and nothing to follow
//! afterwards.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
};
use vsdeploy_client::session::exec::Command;
pub use vsdeploy_client::session::exec::{INPUT_MAX, Streams};
use vsdeploy_domain::{
    InstallationId, LogicalName,
    exec::{CommandLine, ExecEnd, TerminalSize},
};
use vsdeploy_protocol::{ExecList, ExecPage, PageLimit};

/// A command and the service it runs in.
#[derive(Clone, Debug)]
pub struct Inside {
    pub installation: InstallationId,
    pub service: LogicalName,
    pub command: CommandLine,
    /// The size of the caller's terminal, if the command gets one.
    pub terminal: Option<TerminalSize>,
    /// What this machine calls the person, for the server's record.
    pub caller: Option<String>,
}

/// Run a command to its end, carrying its streams; the link is good for
/// nothing but [`Link::close`] afterwards. `started` is called once it runs.
pub async fn run(
    link: &mut Link,
    inside: Inside,
    streams: Streams<'_>,
    started: impl FnOnce(),
) -> Result<ExecEnd> {
    let project = link
        .project()
        .ok_or_else(|| WorkspaceError::Input("the command runs in no Project".into()))?;
    let command = Command {
        project,
        installation: inside.installation,
        service: inside.service,
        words: inside.command,
        terminal: inside.terminal,
        caller: inside.caller,
    };
    Ok(link.session.exec(command, streams, started).await?)
}

/// The commands run inside the services of an Installation, newest first.
pub async fn list(
    link: &mut Link,
    installation: InstallationId,
    limit: PageLimit,
) -> Result<ExecPage> {
    let query = ExecList {
        installation,
        limit,
    };
    Ok(link.ask(query).await?.0)
}
