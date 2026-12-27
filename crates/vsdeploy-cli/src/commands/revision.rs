//! `vsd revision`: the Revisions of one Installation.
use super::{
    PruneArgs, PruneQuestion, at,
    deploy::{keeps_files_hint, revision_to_copy},
    typed,
};
use crate::{
    confirm::Weight,
    elsewhere::Seeking,
    error::Result,
    options::{Agreed, OnInstallation, Waiting, Written},
    progress::Ui,
    run::{Action, Stage, revision_label},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use clap::Subcommand;
use vsdeploy_domain::{RevisionId, RevisionRef};
use vsdeploy_protocol::{PageLimit, selector::RevisionLookup};
use vsdeploy_workspace::{deploy, history, operations, pruning};

#[derive(Subcommand)]
pub(crate) enum RevisionCommand {
    /// List an Installation's Revisions, newest first
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnInstallation,
        /// Rows per page (1 to 500)
        #[arg(long, value_name = "COUNT", default_value_t = 20)]
        limit: u16,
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
    /// Create a Revision that repeats an earlier one, as the newest
    ///
    /// The copy has the Release, configuration and settings of REVISION and
    /// the next number; nothing is deployed. It is the first step of `vsd
    /// rollback`. A copy is refused if a Revision was created since the
    /// command looked at the Installation.
    Copy {
        /// The Revision to repeat, by number, ID or ID prefix
        #[arg(value_name = "REVISION")]
        revision: Written<RevisionRef>,
        #[command(flatten)]
        on: OnInstallation,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Remove a Revision that is neither active nor prepared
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

pub(crate) async fn run(command: RevisionCommand, ui: &Ui) -> Result<()> {
    match command {
        RevisionCommand::List { on, limit, after } => list(&on, limit, after, ui).await,
        RevisionCommand::Show { revision, on } => {
            let scope = Scope::installation(&on).object(at(revision.as_ref()), Field::Revision);
            let seeking = Seeking::reads("revision show").with(typed(revision.as_ref()));
            let mut stage = Stage::reach(ui, scope, seeking.by("-i")).await?;
            let chosen = stage.place.revision(revision.as_ref(), Unwritten::Context);
            let chosen = stage.place.required(chosen, "Revision")?;
            let (installation, revision) = stage.revision(chosen).await?;
            let link = &mut stage.link;
            let entry = history::revision_show(link, installation.id, revision.id).await?;
            stage.finish(entry).await
        }
        RevisionCommand::Copy {
            revision,
            on,
            waiting,
            agreed,
        } => copy(&revision, &on, (!waiting.no_wait, agreed.yes), ui).await,
        RevisionCommand::Remove {
            revision,
            on,
            waiting,
            agreed,
        } => remove(&revision, &on, (!waiting.no_wait, agreed.yes), ui).await,
        RevisionCommand::Prune { keep, decision, on } => prune(keep, decision, &on, ui).await,
    }
}

async fn list(on: &OnInstallation, limit: u16, after: Option<RevisionRef>, ui: &Ui) -> Result<()> {
    let limit = PageLimit::new(limit)?;
    let seeking = Seeking::reads("revision list").by("-i");
    let mut stage = Stage::reach(ui, Scope::installation(on), seeking).await?;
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

async fn copy(
    revision: &Written<RevisionRef>,
    on: &OnInstallation,
    (wait, yes): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let scope = Scope::installation(on).object(at(Some(revision)), Field::Revision);
    let seeking = Seeking::changes("revision copy").with(typed(Some(revision)));
    let mut stage = Stage::reach(ui, scope, seeking.by("-i")).await?;
    let chosen = stage.place.revision(Some(revision), Unwritten::Default);
    let chosen = stage.place.required(chosen, "Revision")?;
    let (installation, source, origin) = revision_to_copy(&mut stage, chosen).await?;
    let action = Action {
        command: "revision copy",
        weight: Weight::Changes,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&source.1),
            origin,
        }),
        yes,
    };
    // The Revision named is the source: the copy becomes the context's.
    let context = stage.context(Some(&installation));
    stage.begin(&action, context).await?;
    let link = &mut stage.link;
    let answer = deploy::revision_copy(link, installation.id, source.0, wait).await?;
    if operations::succeeded(&answer.operation) {
        keeps_files_hint(&stage, &installation);
    }
    stage.sent(answer, wait).await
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
    let seeking = Seeking::removes("revision remove").with(typed(Some(revision)));
    let mut stage = Stage::reach(ui, scope, seeking.by("-i")).await?;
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
    let seeking = Seeking::removes(format!("revision prune --keep {keep} -i"));
    let mut stage = Stage::reach(ui, scope, seeking).await?;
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
