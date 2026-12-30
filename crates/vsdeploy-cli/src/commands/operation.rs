//! `vsd operation`: what the server recorded, and what this machine sent.
//! An operation this machine sent is found by its whole ID anywhere, through
//! the Target its ticket names. A prefix is found in a Project on the server
//! of the command's Target, else among this machine's tickets of that
//! Project and Store; outside a Project among every ticket (D30).
use super::at;
use crate::{
    address::Address,
    confirm::{Asking, Policy, Weight},
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, OnProject, OnTarget, Rows, Written},
    output::{self, Format},
    progress::Ui,
    render::{self, Render},
    run::{Site, Stage, close, on_target, outside},
    scope::{Field, Origin, Scope, Unwritten},
};
use clap::Subcommand;
use vsdeploy_domain::{IdPrefix, OperationId};
use vsdeploy_protocol::{OperationList, PageLimit, selector::Lookup};
use vsdeploy_workspace::{
    history,
    home::Home,
    link::{Answer, Endpoint, Link},
    operations::{self, OperationAnswer},
    references,
    ticket::Ticket,
    user::Confirm,
};

#[derive(Subcommand)]
pub(crate) enum OperationCommand {
    /// List the Project's operations, newest first, whoever started them
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnProject,
        /// Only this Installation's operations, by name, ID or ID prefix, or
        /// by its address [default: the whole Project]
        #[arg(
            short = 'i',
            long,
            value_name = "INSTALLATION",
            help_heading = "Scope",
            display_order = 910
        )]
        installation: Option<Written<Address>>,
        #[command(flatten)]
        page: Rows,
        /// Only operations after this row: the ID of the last operation
        /// shown
        #[arg(long, value_name = "OPERATION")]
        after: Option<IdPrefix>,
        /// A row for every operation: the steps of a deploy, rollback or
        /// prune by themselves
        #[arg(long)]
        steps: bool,
        /// List the tickets of operations this machine started, in any
        /// Project and on any Target, all of them
        #[arg(long, conflicts_with_all = ["installation", "after", "steps", "target", "project", "limit"])]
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
    /// Whether it prints a log until its operation ends.
    pub(crate) fn follows(&self) -> bool {
        matches!(self, Self::Log { follow: true, .. })
    }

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
            page,
            after,
            steps,
            local: false,
            all,
        } => {
            let named = OnInstallation {
                on: on.on,
                installation,
            };
            let scope = Scope::filter(&named, on.project.as_ref());
            list(scope, (page.limit, after), (steps, all), ui).await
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
    scope: Scope<'_>,
    (limit, after): (PageLimit, Option<IdPrefix>),
    (steps, refused): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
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
    let query = OperationList {
        installation,
        limit,
        before,
        steps,
    };
    let link = &mut stage.link;
    let history = history::operation_history(link, query, refused).await?;
    stage.finish(history).await
}

/// An operation a command names, with the link to the server that has it.
struct Located {
    link: Link,
    operation: OperationId,
    /// This machine holds its ticket.
    sent_here: bool,
    /// Where the Target came from that the command did not say: " (context)".
    origin: String,
}

/// Find the operation a command names and reach the server that has it. A
/// whole ID names one operation wherever it is: with a ticket of it on this
/// machine and no `-t`, the ticket says where, so a printed `vsd operation
/// show ID` works in any directory, whatever the context is.
async fn locate(ui: &Ui, on: &OnTarget, operation: Option<&Written<IdPrefix>>) -> Result<Located> {
    let site = Site::find();
    let whole = match operation {
        Some(Written::Value(prefix)) if on.target.is_none() => prefix.exact(),
        Some(_) | None => None,
    };
    if let Some(operation) = whole
        && let Some(ticket) = Home::from_environment()?.tickets().of(operation)
    {
        return by_ticket(ui, &ticket, site.ok()).await;
    }
    let site = match site {
        Ok(site) => site,
        Err(error) if outside(&error) => {
            return by_ticket(ui, &only_ticket(on, operation)?, None).await;
        }
        Err(error) => return Err(error),
    };
    let on = on_target(on);
    let scope = Scope::target(&on).object(at(operation), Field::Operation);
    let place = site.place(&scope)?;
    let chosen = place.operation(operation, Unwritten::Context);
    let chosen = place.required(chosen, "operation")?;
    let mut stage = Stage::at(ui, site, place).await?;
    let (operation, sent_here) = match operations::find(&mut stage.link, &chosen.value).await {
        Ok(found) => found,
        Err(error) => return Err(stage.unresolved(error, chosen.origin)),
    };
    Ok(Located {
        operation,
        sent_here,
        origin: stage.site.origin(stage.place.target.origin),
        link: stage.link,
    })
}

/// Outside a Project an operation is one this machine holds a ticket for.
fn only_ticket(on: &OnTarget, operation: Option<&Written<IdPrefix>>) -> Result<Ticket> {
    let Some(Written::Value(prefix)) = operation else {
        return Err(CliError::Usage(
            "outside a Project there is no context: name the operation by its ID".into(),
        ));
    };
    let ticket = Home::from_environment()?.tickets().select(prefix)?;
    match &on.target {
        Some(Written::Value(target)) if *target != ticket.target => Err(CliError::Usage(format!(
            "the ticket names Target {}, but -t names {target}",
            ticket.target
        ))),
        Some(Written::At(_)) => Err(CliError::Usage(
            "outside a Project there is no context for an `@` form".into(),
        )),
        Some(Written::Value(_)) | None => Ok(ticket),
    }
}

/// Reach the server a ticket was sent to. In a working copy, `site`, its
/// journal records what is learned.
async fn by_ticket(ui: &Ui, ticket: &Ticket, site: Option<Site>) -> Result<Located> {
    let home = Home::from_environment()?;
    let endpoint = Endpoint::of_ticket(&home.remotes(), ticket)?;
    let link = Link::open(endpoint, ticket.project, home.tickets())
        .await?
        .observed(ui.progress.clone())
        .interruptible(ui.interrupt.clone());
    Ok(Located {
        link: match site.and_then(|site| site.work) {
            Some(work) => link.recorded_in(work.journal),
            None => link,
        },
        operation: ticket.operation,
        sent_here: true,
        origin: " (its ticket)".to_owned(),
    })
}

async fn show(mut located: Located, wait: bool, ui: &Ui) -> Result<()> {
    let mut answer = operations::show(&mut located.link, located.operation, wait).await?;
    if wait {
        answer = operations::into_outcome(located.link.target(), answer)?;
    }
    let answer = located.link.answer(answer);
    let shown = render::Operation::new(&answer, located.sent_here);
    output::result(&shown, ui.format)?;
    close(located.link).await;
    Ok(())
}

/// A cancel is not recorded in the journal: the context's last operation
/// stays the one it stops, so `vsd operation show --wait` follows that one.
async fn cancel(mut located: Located, yes: bool, ui: &Ui) -> Result<()> {
    let target = located.link.target().to_string();
    let policy = Policy {
        weight: Weight::Changes,
        setting: Confirm::default(),
        protected: located.link.endpoint().protected(),
        content: false,
        explicit: true,
        yes,
    };
    let asking = Asking {
        question: policy.question(false),
        address: None,
        what: format!(
            "operation cancel on {target}{} · {}",
            located.origin, located.operation
        ),
        target,
        root: None,
        code: None,
        unedited: std::collections::BTreeSet::new(),
    };
    eprintln!("{}", asking.what);
    asking.ask().await?;
    let answer = operations::cancel(&mut located.link, located.operation).await?;
    let answer = located.link.answer(answer);
    let shown = render::Operation::result(&answer, located.sent_here);
    output::result(&shown, ui.format)?;
    close(located.link).await;
    Ok(())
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
    let mut unwritten = None;
    let mut sink = |bytes: &[u8]| -> vsdeploy_workspace::Result<()> {
        if json {
            text.extend_from_slice(bytes);
        } else {
            // The loop that reads the log ends with an error of its own
            // kind; what is told is the one of the output.
            output::write(bytes).map_err(|error| {
                unwritten = Some(error);
                std::io::Error::from(std::io::ErrorKind::BrokenPipe)
            })?;
        }
        Ok(())
    };
    let link = &mut located.link;
    let answer = history::operation_log(link, located.operation, follow, &mut sink).await;
    if let Some(error) = unwritten {
        return Err(error);
    }
    let answer = answer?;
    let answer = located.link.answer(answer);
    if json {
        let view = LogView {
            answer,
            text: String::from_utf8_lossy(&text).into_owned(),
        };
        output::result(&view, Format::Json)?;
    } else if answer.value.operation.finished_at.is_none() {
        eprintln!(
            "vsd: operation {} {}",
            answer.value.operation.operation,
            operations::outcome_text(&answer.value.operation.state)
        );
    }
    close(located.link).await;
    Ok(())
}
