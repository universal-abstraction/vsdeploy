//! The handlers of the command tree (`crate::cli`), one module per family.
//! A handler reads its arguments, opens its [`crate::run::Stage`] and runs
//! commands of `vsdeploy-workspace`; what it prints is `crate::render`.
pub(crate) mod completions;
pub(crate) mod config;
pub(crate) mod context;
pub(crate) mod deploy;
pub(crate) mod installation;
pub(crate) mod network;
pub(crate) mod operation;
pub(crate) mod project;
pub(crate) mod release;
pub(crate) mod remote;
pub(crate) mod revision;
mod settings;
pub(crate) mod setup;
pub(crate) mod status;
pub(crate) mod tree;

use crate::{
    cli::{Cli, Command},
    confirm,
    error::Result,
    options::{At, Written},
    output,
    progress::Ui,
    render,
};
use std::io::Write;
use vsdeploy_domain::{ReleaseRef, RevisionRef};
use vsdeploy_workspace::{WorkspaceError, pruning};

pub(crate) async fn run(cli: Cli, ui: &Ui) -> Result<()> {
    match cli.command {
        Command::Deploy(args) => Box::pin(deploy::deploy(args, ui)).await,
        Command::Prepare(args) => deploy::prepare(args, ui).await,
        Command::Check(args) => deploy::check(args, ui).await,
        Command::Promote(args) => Box::pin(deploy::promote(args, ui)).await,
        Command::Rollback(args) => deploy::rollback(args, ui).await,
        Command::Start(args) => deploy::control(deploy::Control::Start, args, ui).await,
        Command::Stop(args) => deploy::control(deploy::Control::Stop, args, ui).await,
        Command::Restart(args) => deploy::control(deploy::Control::Restart, args, ui).await,
        Command::Status(args) => Box::pin(status::run(&args, ui)).await,
        Command::Logs(args) => deploy::logs(args, ui).await,
        Command::Release { command } => Box::pin(release::run(command, ui)).await,
        Command::Installation { command } => Box::pin(installation::run(command, ui)).await,
        Command::Network { command } => Box::pin(network::run(command, ui)).await,
        Command::Config { command } => config::run(command, ui).await,
        Command::Revision { command } => Box::pin(revision::run(command, ui)).await,
        Command::Operation { command } => operation::run(command, ui).await,
        Command::Project { command } => project::run(command, ui).await,
        Command::Context { command } => context::run(command, ui).await,
        Command::Remote { command } => remote::run(command, ui.format),
        Command::Server { command } => setup::server(command, ui.format).await,
        Command::Store { command } => setup::store(command, ui.format).await,
        Command::Version(args) => setup::version(&args, ui.format).await,
        Command::Doctor(args) => setup::doctor(&args, ui.format).await,
        Command::Completions(args) => completions::run(&args),
    }
}

/// The `@` form of an argument, if it was written as one.
pub(crate) fn at<T>(written: Option<&Written<T>>) -> Option<At> {
    written.and_then(Written::at)
}

/// An object as a person typed it, for the command an error prints; an `@`
/// form has none, since no other Project's object comes from the context.
pub(crate) trait Typed {
    fn typed(&self) -> String;
}
impl Typed for ReleaseRef {
    fn typed(&self) -> String {
        match self {
            Self::Id(id) => id.to_string(),
            Self::Number(number) => number.get().to_string(),
        }
    }
}
impl Typed for RevisionRef {
    fn typed(&self) -> String {
        match self {
            Self::Id(id) => id.to_string(),
            Self::Number(number) => number.get().to_string(),
        }
    }
}
pub(crate) fn typed<T: Typed>(written: Option<&Written<T>>) -> Option<String> {
    match written {
        Some(Written::Value(value)) => Some(value.typed()),
        Some(Written::At(_)) | None => None,
    }
}

/// How a prune goes ahead: shown only (`--dry-run`), with a person's
/// agreement on a terminal, or with `--yes`.
#[derive(clap::Args, Clone, Copy)]
pub(crate) struct PruneArgs {
    /// Only show what would be kept and removed
    #[arg(long, conflicts_with = "yes")]
    pub(crate) dry_run: bool,
    #[command(flatten)]
    pub(crate) agreed: crate::options::Agreed,
}

/// What a prune asks before it removes.
pub(crate) struct PruneQuestion<'a> {
    pub(crate) args: PruneArgs,
    /// "Release", "Revision".
    pub(crate) what: &'static str,
    /// The command's own question: on a protected Target the name of the
    /// Installation is typed instead of `y`.
    pub(crate) asking: &'a confirm::Asking,
}

impl PruneQuestion<'_> {
    /// Show what the prune removes and keeps, then ask. `false` only shows
    /// the decision.
    pub(crate) async fn confirm<Id: std::fmt::Display + PartialEq>(
        &self,
        decision: &pruning::Decision<Id>,
    ) -> vsdeploy_workspace::Result<bool> {
        let decided = &decision.retention;
        if self.args.dry_run {
            return Ok(false);
        }
        // Nothing to remove: no question, and nothing that needs consent.
        if decided.removed.is_empty() || self.args.agreed.yes {
            return Ok(true);
        }
        let what = self.what;
        if !confirm::terminal() {
            return Err(WorkspaceError::NotConfirmed(format!(
                "this prune removes {} {what}(s); pass --yes to confirm or --dry-run to see them",
                decided.removed.len()
            )));
        }
        let count = |items: usize| {
            render::operations::count(u64::try_from(items).unwrap_or(u64::MAX), what)
        };
        let style = output::presentation().style(false);
        let line = |id: &Id| {
            decision.describe(id).map_or_else(
                || id.to_string(),
                |described| render::described(described, &style),
            )
        };
        let mut stderr = std::io::stderr();
        writeln!(
            stderr,
            "Removes {}, oldest first:",
            count(decided.removed.len())
        )?;
        for id in &decided.removed {
            writeln!(stderr, "  {}", line(id))?;
        }
        writeln!(stderr, "Keeps {}:", count(decided.kept.len()))?;
        for id in &decided.kept {
            let reason = render::kept_because(decision.describe(id));
            writeln!(stderr, "  {}  ({reason})", line(id))?;
        }
        let prompt = format!("Remove {}?", count(decided.removed.len()));
        match (self.asking.question, &self.asking.name) {
            (confirm::Question::Name, Some(name)) => {
                let protected = format!("{} is protected.", self.asking.target);
                confirm::type_name(&protected, name, "nothing was removed").await?;
            }
            (confirm::Question::Name | confirm::Question::Agree | confirm::Question::None, _) => {
                confirm::agree(&prompt, "nothing was removed").await?;
            }
        }
        Ok(true)
    }
}
