//! `vsd revision`: the Revisions of one Installation.
use super::{PruneArgs, PruneQuestion, at};
use crate::{
    confirm::Weight,
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Rows, Waiting, Written},
    progress::Ui,
    run::{Action, Stage, revision_label},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use clap::Subcommand;
use vsdeploy_domain::{RevisionId, RevisionRef};
use vsdeploy_protocol::{PageLimit, selector::RevisionLookup};
use vsdeploy_workspace::{history, pruning};

#[derive(Subcommand)]
pub(crate) enum RevisionCommand {
    /// List an Installation's Revisions, newest first
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnInstallation,
        #[command(flatten)]
        page: Rows,
        /// Only Revisions after this row: the number of the last Revision
        /// shown
        #[arg(long, value_name = "REVISION")]
        after: Option<RevisionRef>,
    },
    /// Show one Revision with its Release and its use
    Show {
        /// The Revision, by number, ID or ID prefix [context]
        #[arg(value_name = "REVISION")]
        revision: Option<Written<RevisionRef>>,
        #[command(flatten)]
        on: OnInstallation,
    },
    /// The name of `vsd prepare --revision` before 0.10
    #[command(hide = true)]
    Copy {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        rest: Vec<String>,
    },
    /// Remove a Revision that is not active; a prepared one goes with its Plan
    #[command(visible_alias = "rm")]
    Remove {
        /// The Revision, by number, ID or ID prefix
        #[arg(value_name = "REVISION")]
        revision: Written<RevisionRef>,
        #[command(flatten)]
        on: OnInstallation,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Remove Revisions, keeping the active, the prepared and N others
    ///
    /// Keeps the active and the prepared Revision, then N others: first the
    /// newest that have run (a Promote, start or restart of them succeeded),
    /// then the newest of the rest. Removes the others, oldest first, each
    /// with an ordinary `revision remove`, and stops at the first that
    /// fails.
    #[command(after_help = "Examples:\n  vsd revision prune --keep 5 --dry-run\n  \
                            vsd revision prune -i staging --keep 5 --yes")]
    Prune {
        /// How many to keep besides the active and the prepared one
        #[arg(long, value_name = "COUNT")]
        keep: usize,
        #[command(flatten)]
        decision: PruneArgs,
        #[command(flatten)]
        on: OnInstallation,
    },
}

/// What to use in place of a command of vsd 0.9.
const COPY_GONE: &str = "`revision copy` is gone: `vsd prepare --revision N` makes the copy and \
                         prepares it, `vsd rollback N` and `vsd deploy --revision N` run it";

pub(crate) async fn run(command: RevisionCommand, ui: &Ui) -> Result<()> {
    match command {
        RevisionCommand::List { on, page, after } => list(&on, page.limit, after, ui).await,
        RevisionCommand::Show { revision, on } => {
            let scope = Scope::installation(&on).object(at(revision.as_ref()), Field::Revision);
            let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
            let chosen = stage.place.revision(revision.as_ref(), Unwritten::Context);
            let chosen = stage.place.required(chosen, "Revision")?;
            let (installation, revision) = stage.revision(chosen).await?;
            let link = &mut stage.link;
            let entry = history::revision_show(link, installation.id, revision.id).await?;
            stage.finish(entry).await
        }
        RevisionCommand::Copy { rest: _ } => Err(CliError::Usage(COPY_GONE.into())),
        RevisionCommand::Remove {
            revision,
            on,
            waiting,
            agreed,
        } => remove(&revision, &on, (!waiting.no_wait, agreed.yes), ui).await,
        RevisionCommand::Prune { keep, decision, on } => prune(keep, decision, &on, ui).await,
    }
}

async fn list(
    on: &OnInstallation,
    limit: PageLimit,
    after: Option<RevisionRef>,
    ui: &Ui,
) -> Result<()> {
    let mut stage = Stage::reach(ui, Scope::installation(on), Effect::Reads).await?;
    let (installation, before) = match after {
        // A number needs no lookup: its Revision may have been removed since.
        Some(RevisionRef::Number(number)) => (stage.installation().await?, Some(number)),
        // The row a page continues after is found with the Installation.
        Some(row @ RevisionRef::Id(_)) => {
            let row = Chosen {
                value: RevisionLookup::Named(row),
                origin: Origin::Written,
            };
            let (installation, revision) = stage.revision(row).await?;
            (installation, Some(revision.label.number))
        }
        None => (stage.installation().await?, None),
    };
    let link = &mut stage.link;
    let page = history::revision_list(link, installation.id, limit, before).await?;
    stage.finish(page).await
}

async fn remove(
    revision: &Written<RevisionRef>,
    on: &OnInstallation,
    (wait, yes): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let scope = Scope::installation(on)
        .object(at(Some(revision)), Field::Revision)
        .unattended(yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let chosen = stage.place.revision(Some(revision), Unwritten::Default);
    let chosen = stage.place.required(chosen, "Revision")?;
    let origin = chosen.origin;
    let (installation, revision) = stage.revision(chosen).await?;
    let action = Action {
        command: "revision remove",
        weight: Weight::Removes,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&revision.label),
            origin,
        }),
        yes,
    };
    // A removal never makes its object current: the context stays as it is.
    let context = stage.context(Some(&installation));
    stage.begin(&action, context).await?;
    let link = &mut stage.link;
    let answer = pruning::revision_remove(link, installation.id, revision.id, wait).await?;
    stage.sent(answer, wait).await
}

async fn prune(keep: usize, decision: PruneArgs, on: &OnInstallation, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(on).unattended(decision.agreed.yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command: "revision prune",
        weight: Weight::Removes,
        installation: Some(&installation),
        object: None,
        yes: decision.agreed.yes,
    };
    eprintln!("{}", stage.acting(&action));
    let asking = stage.asking(&action);
    let context = stage.context(Some(&installation));
    stage.link.record(context);
    let question = PruneQuestion {
        args: decision,
        what: "Revision",
        asking: &asking,
    };
    let confirm = async |decided: &pruning::Decision<RevisionId>| question.confirm(decided).await;
    let link = &mut stage.link;
    let pruned = pruning::revision_prune(link, installation.id, keep, confirm).await?;
    stage.finish(pruned).await
}
