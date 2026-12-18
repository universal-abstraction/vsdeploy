//! `vsd operation`: what the server recorded, and what this machine sent.
//! An operation is found in a Project on the server of the command's
//! Target, else among this machine's tickets of that Project and Target;
//! outside a Project among every ticket of this machine, each followed
//! through its own Target (D30).
use super::at;
use crate::{
    confirm::{Asking, Policy, Weight},
    error::{CliError, Result},
    options::{Agreed, OnInstallation, OnTarget, Written},
    output::{self, Format},
    progress::Ui,
    render::{self, Render},
    run::{Site, Stage, closed, on_target},
    scope::{Field, Origin, Scope, Unwritten, Wanted},
};
use clap::Subcommand;
use vsdeploy_domain::{IdPrefix, OperationId};
use vsdeploy_project::{DiscoveryError, ProjectError};
use vsdeploy_protocol::{InstallationSelector, PageLimit, selector::Lookup};
use vsdeploy_workspace::{
    history,
    home::Home,
    link::{Answer, Endpoint, Link},
    operations::{self, OperationAnswer},
    references,
    user::Confirm,
    workdir::context::Journal,
};

#[derive(Subcommand)]
pub(crate) enum OperationCommand {
    /// List the Project's operations, newest first, whoever started them
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnTarget,
        /// Only this Installation's operations, by name, ID or ID prefix
        /// [default: the whole Project]
        #[arg(
            short = 'i',
            long,
            value_name = "INSTALLATION",
            help_heading = "Scope",
            display_order = 910
        )]
        installation: Option<Written<InstallationSelector>>,
        /// Rows per page (1 to 500)
        #[arg(
            long,
            value_name = "COUNT",
            default_value_t = 20,
            value_parser = clap::value_parser!(u16).range(1..=500)
        )]
        limit: u16,
        /// Only operations after this row: the ID of the last operation
        /// shown
        #[arg(long, value_name = "OPERATION")]
        after: Option<IdPrefix>,
        /// List the tickets of operations this machine started, in any
        /// Project and on any Target, all of them
        #[arg(long, conflicts_with_all = ["installation", "after", "target", "limit"])]
        local: bool,
        /// Also list tickets the server refused before recording them
        #[arg(long)]
        all: bool,
    },
    /// Print an operation's log, or follow it until it ends
    #[command(after_help = "Examples:\n  vsd operation log\n  \
                            vsd operation log 3f9c2a1b --follow")]
    Log {
        /// The operation, by ID or ID prefix [context: the last one sent]
        #[arg(value_name = "OPERATION")]
        operation: Option<Written<IdPrefix>>,
        #[command(flatten)]
        on: OnTarget,
        /// Keep reading until the operation has finished
        #[arg(long)]
        follow: bool,
    },
    /// Show an operation's state, optionally until it ends
    Show {
        /// The operation, by ID or ID prefix [context: the last one sent]
        #[arg(value_name = "OPERATION")]
        operation: Option<Written<IdPrefix>>,
        #[command(flatten)]
        on: OnTarget,
        /// Ask again until the operation has an outcome
        #[arg(long)]
        wait: bool,
    },
    /// Ask the server to stop a running operation
    Cancel {
        /// The operation, by ID or ID prefix
        #[arg(value_name = "OPERATION")]
        operation: Written<IdPrefix>,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        agreed: Agreed,
    },
}

impl OperationCommand {
    /// A log is text; every other operation command names operations.
    pub(crate) fn prints_id(&self) -> bool {
        match self {
            Self::Log { .. } => false,
            Self::List { .. } | Self::Show { .. } | Self::Cancel { .. } => true,
        }
    }
}

pub(crate) async fn run(command: OperationCommand, ui: &Ui) -> Result<()> {
    match command {
        OperationCommand::List {
            local: true, all, ..
        } => {
            let tickets = Home::from_environment()?.tickets();
            output::result(&tickets.list(all)?, ui.format)
        }
        OperationCommand::List {
            on,
            installation,
            limit,
            after,
            local: false,
            all,
        } => {
            let on = OnInstallation { on, installation };
            list(&on, (limit, after), all, ui).await
        }
        OperationCommand::Log {
            operation,
            on,
            follow,
        } => {
            let located = locate(ui, &on, operation.as_ref()).await?;
            log(located, follow, ui.format == Format::Json).await
        }
        OperationCommand::Show {
            operation,
            on,
            wait,
        } => {
            let located = locate(ui, &on, operation.as_ref()).await?;
            show(located, wait, ui).await
        }
        OperationCommand::Cancel {
            operation,
            on,
            agreed,
        } => {
            let located = locate(ui, &on, Some(&operation)).await?;
            cancel(located, agreed.yes, ui).await
        }
    }
}

/// The history of the Project, or of the Installation `-i` names: a filter
/// that is asked for, never taken from the context.
async fn list(
    on: &OnInstallation,
    (limit, after): (u16, Option<IdPrefix>),
    refused: bool,
    ui: &Ui,
) -> Result<()> {
    let limit = PageLimit::new(limit)?;
    let scope = Scope {
        wanted: Wanted::Filter,
        ..Scope::installation(on)
    };
    let mut stage = Stage::open(ui, scope).await?;
    let filter = stage.place.installation.clone().map(|chosen| chosen.value);
    // The filter and the row a page continues after are found together.
    let row = |operation: IdPrefix| Lookup::Operation {
        installation: filter.clone(),
        operation,
    };
    let written = Origin::Written;
    let (installation, before) = match (filter.clone(), after) {
        (Some(selector), Some(after)) => {
            let lookups = [Lookup::Installation(selector), row(after)];
            let [installation, operation] = stage.resolve(lookups, written).await?;
            let installation = references::installation(installation)?;
            (
                Some(installation.id),
                Some(references::operation(&operation)?),
            )
        }
        (Some(selector), None) => {
            let [found] = stage
                .resolve([Lookup::Installation(selector)], written)
                .await?;
            (Some(references::installation(found)?.id), None)
        }
        (None, Some(after)) => {
            let [operation] = stage.resolve([row(after)], written).await?;
            (None, Some(references::operation(&operation)?))
        }
        (None, None) => (None, None),
    };
    let link = &mut stage.link;
    let history = history::operation_history(link, installation, limit, before, refused).await?;
    stage.finish(history).await
}

/// An operation a command names, with the link to the server that has it.
struct Located {
    link: Link,
    operation: OperationId,
    /// This machine holds its ticket.
    sent_here: bool,
    /// The journal of the working copy the command runs in, if any: the
    /// outcome a command learns is recorded in the entry the operation was
    /// sent with (D31).
    journal: Option<Journal>,
}

/// Whether the command runs outside a Project: no candidate is found from
/// the current directory up.
fn outside(error: &CliError) -> bool {
    matches!(
        error,
        CliError::Project(ProjectError::Discovery(DiscoveryError::NotFound(_)))
    )
}

async fn locate(ui: &Ui, on: &OnTarget, operation: Option<&Written<IdPrefix>>) -> Result<Located> {
    let site = match Site::find() {
        Ok(site) => site,
        Err(error) if outside(&error) => return by_ticket(ui, on, operation).await,
        Err(error) => return Err(error),
    };
    let on = on_target(on);
    let scope = Scope::target(&on).object(at(operation), Field::Operation);
    let place = site.place(&scope)?;
    let chosen = place.operation(operation, Unwritten::Context);
    let chosen = place.required(chosen, "operation")?;
    let journal = site.journal.clone();
    let mut stage = Stage::at(ui, site, place).await?;
    let (operation, sent_here) = match operations::find(&mut stage.link, &chosen.value).await {
        Ok(found) => found,
        Err(error) => return Err(stage.unresolved(error, chosen.origin)),
    };
    Ok(Located {
        link: stage.link,
        operation,
        sent_here,
        journal: Some(journal),
    })
}

/// Outside a Project the operation is one this machine holds a ticket for,
/// and the ticket says where it was sent.
async fn by_ticket(
    ui: &Ui,
    on: &OnTarget,
    operation: Option<&Written<IdPrefix>>,
) -> Result<Located> {
    let Some(Written::Value(prefix)) = operation else {
        return Err(CliError::Usage(
            "outside a Project there is no context: name the operation by its ID".into(),
        ));
    };
    let home = Home::from_environment()?;
    let ticket = home.tickets().select(prefix)?;
    match &on.target {
        Some(Written::Value(target)) if *target != ticket.target => {
            return Err(CliError::Usage(format!(
                "the ticket names Target {}, but -t names {target}",
                ticket.target
            )));
        }
        Some(Written::At(_)) => {
            return Err(CliError::Usage(
                "outside a Project there is no context for an `@` form".into(),
            ));
        }
        Some(Written::Value(_)) | None => {}
    }
    let endpoint = Endpoint::of(&home.remotes(), ticket.target.clone())?;
    if endpoint.store() != ticket.store {
        return Err(CliError::Usage(format!(
            "the ticket was sent to another Store than the profile of {} names now",
            ticket.target
        )));
    }
    let link = Link::open(endpoint, ticket.project, home.tickets())
        .await?
        .observed(ui.progress.clone());
    Ok(Located {
        link,
        operation: ticket.operation,
        sent_here: true,
        journal: None,
    })
}

async fn show(mut located: Located, wait: bool, ui: &Ui) -> Result<()> {
    let answer = operations::show(&mut located.link, located.operation, wait).await?;
    learned(&located, &answer.operation);
    let answer = closed(located.link, answer).await;
    let answer = if wait {
        let target = answer.target;
        let value = operations::into_outcome(&target, answer.value)?;
        Answer { target, value }
    } else {
        answer
    };
    output::result(
        &render::Operation::new(&answer, located.sent_here),
        ui.format,
    )
}

/// A cancel is not recorded in the journal: the context's last operation
/// stays the one it stops, so `vsd operation show --wait` follows that one.
async fn cancel(mut located: Located, yes: bool, ui: &Ui) -> Result<()> {
    let target = located.link.target().to_string();
    let policy = Policy {
        weight: Weight::Changes,
        setting: Confirm::default(),
        protected: located.link.endpoint().protected(),
        explicit: true,
        yes,
    };
    let asking = Asking {
        question: policy.question(false),
        name: None,
        what: format!("operation cancel on {target} · {}", located.operation),
        target,
    };
    eprintln!("{}", asking.what);
    asking.ask()?;
    let answer = operations::cancel(&mut located.link, located.operation).await?;
    let answer = closed(located.link, answer).await;
    output::result(
        &render::Operation::result(&answer, located.sent_here),
        ui.format,
    )
}

/// Whichever command learns an outcome records it in the context (D33):
/// `operation show` and `operation log` alike.
fn learned(located: &Located, view: &vsdeploy_protocol::OperationView) {
    if let Some(journal) = &located.journal
        && let Err(error) = journal.learned(view)
    {
        eprintln!("vsd: cannot record the context: {error}");
    }
}

/// The text of an operation log and the operation's state, for `--json`.
#[derive(serde::Serialize)]
struct LogView {
    #[serde(flatten)]
    answer: Answer<OperationAnswer>,
    text: String,
}
impl Render for LogView {
    fn text(&self, _: &render::Style<'_>) -> Result<String> {
        Ok(self.text.clone())
    }
}

/// Print an operation's log as it arrives; with `--json`, one document with
/// the whole text and the operation's state.
async fn log(mut located: Located, follow: bool, json: bool) -> Result<()> {
    let mut text = Vec::new();
    let mut sink = |bytes: &[u8]| -> vsdeploy_workspace::Result<()> {
        if json {
            text.extend_from_slice(bytes);
        } else {
            use std::io::Write as _;
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(bytes)?;
            stdout.flush()?;
        }
        Ok(())
    };
    let link = &mut located.link;
    let answer = history::operation_log(link, located.operation, follow, &mut sink).await?;
    learned(&located, &answer.operation);
    let answer = closed(located.link, answer).await;
    if json {
        let view = LogView {
            answer,
            text: String::from_utf8_lossy(&text).into_owned(),
        };
        return output::result(&view, Format::Json);
    }
    if answer.value.operation.finished_at.is_none() {
        eprintln!(
            "vsd: operation {} {}",
            answer.value.operation.operation,
            operations::outcome_text(&answer.value.operation.state)
        );
    }
    Ok(())
}
