//! The deploy and run commands at the top level of `vsd`: the chains
//! `deploy` and `rollback`, the single steps `prepare`, `check` and
//! `promote`, `start`, `stop`, `restart`, and `logs`. Each acts on one
//! Installation.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use super::{at, settings, typed};
use crate::{
    address::shell,
    confirm::{Asking, Question, UNCHANGED, Weight},
    elsewhere::Seeking,
    error::{CliError, Result},
    options::{Agreed, OnAddress, OnInstallation, Values, Waiting, Written},
    output::{self, Format},
    progress::Ui,
    render,
    run::{Action, Stage, release_label, revision_label, with_revision},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use std::{collections::BTreeSet, path::PathBuf};
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::{
    IdPrefix, LogicalName, ReleaseRef, RevisionId, RevisionNumber, RevisionRef,
    logs::{LogFilter, LogPattern, LogSources, LogStream, LogTime},
    settings::SettingsChange,
};
use vsdeploy_project as project;
use vsdeploy_protocol::{
    LogLines, OperationView, PlanView,
    selector::{Lookup, PlanLookup, RevisionLabel, RevisionLookup},
};
use vsdeploy_workspace::{
    config::{self, AfterRollback},
    deploy::{self, Basis, CopyOf, Deployable, NextRevision, PromoteOptions, Then},
    references::{self, BoundInstallation, BoundPlan},
    releases,
    target::InstallationOn,
};

#[derive(clap::Args)]
pub(crate) struct PrepareArgs {
    #[command(flatten)]
    on: OnInstallation,
    /// The Revision to prepare, by number, ID or ID prefix [default: the newest]
    #[arg(long, value_name = "REVISION")]
    revision: Option<Written<RevisionRef>>,
    /// Prepare the newest Revision although the local copy has changes that
    /// were not pushed
    #[arg(long, conflicts_with = "revision")]
    allow_unpushed: bool,
    /// Prepare a Release whose code a rollback left
    #[arg(long)]
    allow_rolled_back: bool,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE")]
    restart: Vec<LogicalName>,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
pub(crate) struct PlanArgs {
    #[command(flatten)]
    on: OnInstallation,
    /// The Plan to check, by ID or ID prefix [default: the prepared one]
    #[arg(long, value_name = "PLAN")]
    plan: Option<IdPrefix>,
    /// Also print what the checks that passed printed
    #[arg(short = 'v', long)]
    pub(crate) verbose: bool,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
pub(crate) struct PromoteArgs {
    #[command(flatten)]
    on: OnInstallation,
    /// The Plan to promote, by ID or ID prefix [default: the prepared one]
    #[arg(long, value_name = "PLAN")]
    plan: Option<IdPrefix>,
    /// Promote a Release older than the Installation's baseline; it becomes
    /// the baseline
    #[arg(long)]
    allow_downgrade: bool,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE")]
    restart: Vec<LogicalName>,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an option of its own on the command line"
)]
pub(crate) struct DeployArgs {
    #[command(flatten)]
    on: OnInstallation,
    /// The Revision to deploy, by number, ID or ID prefix [default: the newest]
    #[arg(long, value_name = "REVISION")]
    revision: Option<Written<RevisionRef>>,
    /// Deploy this Release, by number, ID or ID prefix: a new Revision with
    /// the server's configs, ports and networks
    #[arg(long, value_name = "RELEASE", conflicts_with = "revision")]
    release: Option<Written<ReleaseRef>>,
    #[command(flatten)]
    values: Values,
    /// Take ports and networks from this file. A value somebody changed on
    /// the server since stops the deploy
    #[arg(long, value_name = "FILE", conflicts_with = "revision")]
    settings: Option<PathBuf>,
    /// Take the file's values also over changes made on the server
    #[arg(long, requires = "settings")]
    overwrite: bool,
    /// Deploy a Release whose code a rollback left
    #[arg(long)]
    allow_rolled_back: bool,
    /// Deploy the newest Revision although the local copy has changes that
    /// were not pushed
    #[arg(long, conflicts_with = "revision")]
    allow_unpushed: bool,
    /// Deploy a Release older than the Installation's baseline; it becomes
    /// the baseline
    #[arg(long)]
    allow_downgrade: bool,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE")]
    restart: Vec<LogicalName>,
    /// Also print what the checks that passed printed
    #[arg(short = 'v', long)]
    pub(crate) verbose: bool,
    #[command(flatten)]
    agreed: Agreed,
}
impl DeployArgs {
    /// The command with what it deploys.
    fn seeking(&self) -> Seeking {
        let release = typed(self.release.as_ref()).map(|it| format!("--release {it}"));
        let file = self.settings.as_ref();
        let file = file.map(|path| format!("--settings {}", shell(path.display())));
        let values = Some(self.values.to_string()).filter(|values| !values.is_empty());
        Seeking::changes("deploy")
            .with(revision_option(self.revision.as_ref()))
            .with(release)
            .with(file)
            .with(values)
            .by("-i")
    }

    fn promote_options(self) -> PromoteOptions {
        PromoteOptions {
            allow_downgrade: self.allow_downgrade,
            allow_rolled_back: self.allow_rolled_back,
            restart: named(self.restart),
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct RollbackArgs {
    /// The Revision to go back to, by number, ID or ID prefix [default: the
    /// one that ran before]
    #[arg(value_name = "REVISION")]
    revision: Option<Written<RevisionRef>>,
    #[command(flatten)]
    on: OnInstallation,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE")]
    restart: Vec<LogicalName>,
    /// Also print what the checks that passed printed
    #[arg(short = 'v', long)]
    pub(crate) verbose: bool,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
pub(crate) struct ControlArgs {
    #[command(flatten)]
    on: OnAddress,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
pub(crate) struct LogsArgs {
    #[command(flatten)]
    on: OnAddress,
    /// Only this service, repeatable [default: every service of the active
    /// Plan]
    #[arg(long = "service", value_name = "SERVICE")]
    services: Vec<LogicalName>,
    /// Newest lines to print that the filter selects (1 to 10000)
    #[arg(long, value_name = "COUNT", default_value_t = LogLines::DEFAULT.get())]
    lines: u32,
    #[command(flatten)]
    detail: LogDetailArgs,
    #[command(flatten)]
    stream: LogStreamArgs,
    /// From this long ago (10m, 1h30m) or this UTC time (2026-11-24T18:45:00Z)
    #[arg(long, value_name = "TIME")]
    since: Option<LogTime>,
    /// Up to this long ago or this UTC time
    #[arg(long, value_name = "TIME")]
    until: Option<LogTime>,
    /// Only lines whose message matches (PCRE2; case-insensitive unless it
    /// has an upper case letter)
    #[arg(long, value_name = "PATTERN")]
    grep: Option<LogPattern>,
    /// Keep printing new lines as they come, about once a second, until
    /// Ctrl-C
    #[arg(short = 'f', long, conflicts_with = "until")]
    follow: bool,
}

/// How much `logs` shows besides the application's output.
#[derive(clap::Args)]
pub(crate) struct LogDetailArgs {
    /// More detail: -v adds every start, stop, restart and health change;
    /// -vv every journal line as it is
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count)]
    verbose: u8,
    /// Only what went wrong: failed exits, kills, timeouts, failing health
    /// checks
    #[arg(long, conflicts_with_all = ["verbose", "stdout", "stderr"])]
    failures: bool,
}

/// One output stream of the application.
#[derive(clap::Args)]
pub(crate) struct LogStreamArgs {
    /// Only what the application wrote to stdout
    #[arg(long, conflicts_with = "stderr")]
    stdout: bool,
    /// Only what the application wrote to stderr
    #[arg(long)]
    stderr: bool,
}

impl LogsArgs {
    /// `--follow`: the text as it comes, so no other output format.
    pub(crate) fn follows(&self) -> bool {
        self.follow
    }

    fn filter(&self) -> Result<LogFilter> {
        let stream = if self.stream.stdout {
            Some(LogStream::Stdout)
        } else if self.stream.stderr {
            Some(LogStream::Stderr)
        } else {
            None
        };
        let sources = match (self.detail.failures, self.detail.verbose) {
            (true, _) => LogSources::Failures,
            (false, 0) => LogSources::Application { stream },
            (false, 1) => LogSources::Events { stream },
            (false, 2) if stream.is_none() => LogSources::Raw,
            (false, 2) => {
                return Err(CliError::Usage(
                    "-vv shows every line as the journal has it; it takes no --stdout or --stderr"
                        .into(),
                ));
            }
            (false, _) => {
                return Err(CliError::Usage(
                    "logs know two levels of detail: -v and -vv".into(),
                ));
            }
        };
        Ok(LogFilter {
            sources,
            since: self.since,
            until: self.until,
            grep: self.grep.clone(),
        })
    }
}

pub(super) fn named(services: Vec<LogicalName>) -> BTreeSet<LogicalName> {
    services.into_iter().collect()
}

/// The Installation and the Revision a deploy or a Prepare takes: the one
/// named, else the newest.
async fn to_deploy(
    stage: &mut Stage<'_>,
    written: Option<&Written<RevisionRef>>,
    allow_unpushed: bool,
) -> Result<(BoundInstallation, Deployable, Origin)> {
    if let Some(chosen) = stage.place.revision(written, Unwritten::Default) {
        let origin = chosen.origin;
        let (installation, revision) = stage.revision(chosen).await?;
        return Ok((installation, Deployable::named(revision), origin));
    }
    let installation = stage.installation().await?;
    let copy = if allow_unpushed {
        None
    } else {
        stage.copy_here(&installation)?
    };
    let origin = Origin::Default;
    match Deployable::newest(&mut stage.link, &installation, copy.as_ref()).await {
        Ok(newest) => Ok((installation, newest, origin)),
        Err(error) => Err(stage.unresolved(error, origin)),
    }
}

/// The Revision a chain made before its question; one that is declined is
/// removed again.
#[derive(Clone, Copy)]
pub(super) enum Making {
    Nothing,
    /// `deploy` of a Release or a settings file.
    Next,
    /// `rollback`.
    Copy,
    /// `installation set` and `edit`.
    Change,
}

/// The one way to a Promote: the table of the Plan, then the question if the
/// command asks one. The table is shown also when nothing is asked, so a log
/// has it too; the JSON and ID forms show it only with a question. `command`
/// is its first word, `declined` what a refusal leaves.
async fn agreed_on(
    asking: &Asking,
    format: Format,
    (command, on): (&str, &InstallationOn),
    plan: &PlanView,
    declined: &str,
) -> vsdeploy_workspace::Result<()> {
    if matches!(format, Format::Text | Format::Wide) || asking.question != Question::None {
        let root = asking.root.as_deref();
        let earlier = root.is_some_and(|root| {
            deploy::of_earlier_commit(plan, |new, old| project::came_before(root, new, old))
        });
        eprintln!(
            "\n{}",
            render::plan::table((command, on), plan, earlier, output::canvas())
        );
    }
    asking.ask_after(declined).await
}

/// The question between Check and Promote of a chain: the Plan is known
/// and nothing runs differently yet.
pub(super) async fn consent(
    asking: &Asking,
    format: Format,
    on: &InstallationOn,
    making: Making,
    plan: &PlanView,
) -> vsdeploy_workspace::Result<()> {
    let command = match making {
        Making::Nothing | Making::Next => "Deploy",
        Making::Copy => "Rollback",
        Making::Change => "Change",
    };
    let declined = match making {
        Making::Nothing => render::unfinished::not_promoted(plan, on),
        Making::Next | Making::Copy | Making::Change => render::unfinished::REMOVED.to_owned(),
    };
    agreed_on(asking, format, (command, on), plan, &declined).await
}

/// A deploy of the newest Revision runs the code of its Release. When the
/// code in the directory is another one, say so and go on: it may be work
/// in progress, or a publish that was forgotten.
async fn unpublished_code_hint(stage: &mut Stage<'_>, label: &RevisionLabel) -> Result<()> {
    let Some(work) = &stage.site.work else {
        return Ok(());
    };
    let root = work.copy.root().to_path_buf();
    let release = releases::show(&mut stage.link, label.release)
        .await?
        .summary;
    match project::directory_digest(root.clone(), manifest_definitions()).await {
        Ok(Some(directory)) if releases::differs_from(&release, directory) == Some(true) => {
            eprintln!(
                "vsd: the code in {} is not the code of {}, which this deploys; `vsd release \
                 publish` publishes it, `vsd config push --release N` takes a Release that has it",
                root.display(),
                release_label(&label.release_label)
            );
        }
        Ok(_) => {}
        Err(error) => eprintln!("vsd: cannot tell whether the code here is published: {error}"),
    }
    Ok(())
}

/// Outside the Project's directory nothing tells whether its configuration
/// copy has changes a deploy would refuse to leave behind.
fn unseen_copy_hint(stage: &Stage<'_>, allow_unpushed: bool) {
    if stage.site.work.is_none() && !allow_unpushed {
        eprintln!(
            "vsd: this deploys the configs the server has; what was not pushed from the directory \
             of the Project is not seen here"
        );
    }
}

fn revision_option(revision: Option<&Written<RevisionRef>>) -> Option<String> {
    typed(revision).map(|revision| format!("--revision {revision}"))
}
fn plan_option(plan: Option<&IdPrefix>) -> Option<String> {
    plan.map(|plan| format!("--plan {plan}"))
}

pub(crate) async fn deploy(args: DeployArgs, ui: &Ui) -> Result<()> {
    let change = args.values.change()?;
    if args.revision.is_some() && !change.is_empty() {
        return Err(CliError::Usage(
            "--revision deploys that Revision as it is; it takes no --port, --network or --alias"
                .into(),
        ));
    }
    let makes = args.release.is_some() || args.settings.is_some() || !change.is_empty();
    if makes {
        let scope = Scope::installation(&args.on).object(at(args.release.as_ref()), Field::Release);
        let stage = Stage::reach(ui, scope, args.seeking()).await?;
        return deploy_next(stage, args, change).await;
    }
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let mut stage = Stage::reach(ui, scope, args.seeking()).await?;
    if args.revision.is_none() {
        let installation = stage.installation().await?.id;
        if config::needs_a_revision(&mut stage.link, installation).await? {
            return deploy_next(stage, args, change).await;
        }
    }
    let (installation, deployable, origin) =
        to_deploy(&mut stage, args.revision.as_ref(), args.allow_unpushed).await?;
    let revision = deployable.revision();
    let action = Action {
        command: "deploy",
        weight: Weight::Runs,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&revision.label),
            origin,
        }),
        yes: args.agreed.yes,
    };
    eprintln!("{}", stage.acting(&action));
    if args.revision.is_none() {
        unseen_copy_hint(&stage, args.allow_unpushed);
        unpublished_code_hint(&mut stage, &revision.label).await?;
        settings::other_file_hint(&mut stage, &installation).await?;
    }
    // The question comes after Prepare and Check: without a terminal the
    // chain must not start.
    let asking = stage.asking(&action);
    asking.possible()?;
    let context = stage.context(Some(&installation));
    stage
        .link
        .record(with_revision(context, revision.id, &revision.label));
    let on = stage.on(&installation);
    let format = stage.format();
    let consent =
        async |plan: &PlanView| consent(&asking, format, &on, Making::Nothing, plan).await;
    let options = args.promote_options();
    let link = &mut stage.link;
    let view = deploy::deploy(link, &deployable, options, consent).await?;
    if let Some(promote) = view.steps.last() {
        continue_hint(&promote.operation, &stage);
    }
    stage.finish(view).await
}

/// `deploy` of something the newest Revision is not: another Release, other
/// settings, or a Revision where there is none, from the newest Release.
async fn deploy_next(
    mut stage: Stage<'_>,
    args: DeployArgs,
    mut change: SettingsChange,
) -> Result<()> {
    let chosen = stage
        .place
        .release(args.release.as_ref(), Unwritten::Default);
    let (installation, release) = stage.release(chosen).await?;
    let copy = stage.copy_here(&installation)?;
    let checked = copy.as_ref().filter(|_| !args.allow_unpushed);
    let release_named = release.as_ref().map(|release| release.value.id);
    let basis = Basis::of_deploy(&mut stage.link, &installation, checked, release_named).await?;
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    if let Some(release) = release_named
        && args.settings.is_none()
        && !args.agreed.yes
    {
        settings::ask_new_networks(&mut stage, &installation, release, &mut change).await?;
    }
    let (file, overwrite) = (args.settings.as_deref(), args.overwrite);
    let input = settings::input(file, overwrite, change, &detail.settings)?;
    let action = Action {
        command: "deploy",
        weight: Weight::Runs,
        installation: Some(&installation),
        object: release.as_ref().map(|release| Chosen {
            value: release_label(&release.value.label),
            origin: release.origin,
        }),
        yes: args.agreed.yes,
    };
    eprintln!("{}", stage.acting(&action));
    unseen_copy_hint(&stage, args.allow_unpushed);
    let asking = stage.asking(&action);
    asking.possible()?;
    let context = stage.context(Some(&installation));
    stage.link.record(context);
    let next = NextRevision {
        basis,
        settings: input,
        then: Then::Deploy,
        options: args.promote_options(),
    };
    let (format, on) = (stage.format(), stage.on(&installation));
    let consent = async |plan: &PlanView| consent(&asking, format, &on, Making::Next, plan).await;
    let link = &mut stage.link;
    let of = (&installation, copy.as_ref());
    let view = deploy::configure(link, of, next, consent).await?;
    settings::changed(&mut stage, &installation, &view).await;
    stage.finish(view).await
}

pub(crate) async fn rollback(args: RollbackArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let seeking = Seeking::changes("rollback").with(typed(args.revision.as_ref()));
    let mut stage = Stage::reach(ui, scope, seeking.by("-i")).await?;
    let chosen = stage
        .place
        .revision(args.revision.as_ref(), Unwritten::Default)
        .unwrap_or_else(|| Chosen::default(RevisionLookup::Previous));
    let (installation, source, origin) = revision_to_copy(&mut stage, chosen).await?;
    let action = Action {
        command: "rollback",
        weight: Weight::Runs,
        installation: Some(&installation),
        object: Some(Chosen {
            value: format!("to {}", revision_label(&source.1)),
            origin,
        }),
        yes: args.agreed.yes,
    };
    eprintln!("{}", stage.acting(&action));
    // The question comes after the copy, Prepare and Check: without a
    // terminal the chain must not start.
    let asking = stage.asking(&action);
    asking.possible()?;
    // The Revision named is the source: the copy becomes the context's.
    let context = stage.context(Some(&installation));
    stage.link.record(context);
    let on = stage.on(&installation);
    let format = stage.format();
    let consent = async |plan: &PlanView| consent(&asking, format, &on, Making::Copy, plan).await;
    let restart = named(args.restart);
    let link = &mut stage.link;
    let view = deploy::rollback(link, installation.id, source.0, restart, consent).await?;
    if let Some(made) = view.copied() {
        let made = (made.id, made.number);
        copy_after_rollback(&mut stage, &installation, made).await;
    }
    stage.finish(view).await
}

/// The local configuration copy goes on from what runs, and says so. The
/// rollback is done, so a copy that cannot be read or written is no error of
/// it.
async fn copy_after_rollback(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    made: (RevisionId, RevisionNumber),
) {
    let on = render::advice::scope(&stage.on(installation));
    let name = &installation.name;
    let after = match stage.copy_here(installation) {
        Ok(None) => {
            eprintln!(
                "A configuration copy of {name} in the directory of its Project does not follow: \
                 there, `vsd config pull {on}` takes the files that run now"
            );
            return;
        }
        Ok(Some(copy)) => config::follow_rollback(&mut stage.link, &copy, made)
            .await
            .map_err(CliError::from),
        Err(error) => Err(error),
    };
    match after {
        Ok(AfterRollback::NoCopy) => {}
        Ok(AfterRollback::Follows(now)) => eprintln!(
            "The local configuration copy of {name} has the files of Revision #{} now; `vsd \
             config pull {on} --revision N` takes those of another one",
            now.base.get()
        ),
        Ok(AfterRollback::Kept(changed)) => eprintln!(
            "The local configuration copy of {name} keeps what was never pushed: {changed}. It is \
             still for the code before the rollback; `vsd config pull {on} --discard-local` takes \
             the files that run instead"
        ),
        Err(error) => eprintln!(
            "vsd: the local configuration copy of {name} does not follow the rollback: {error}; \
             `vsd config pull {on}` takes the files that run"
        ),
    }
}

/// A copied Revision is the newest now, and the local configuration copy
/// still has the files from before: say what continues from which.
pub(crate) fn keeps_files_hint(stage: &Stage<'_>, installation: &BoundInstallation) {
    let copy = stage.copy_here(installation);
    if copy.is_ok_and(|copy| copy.is_some_and(|copy| matches!(copy.load(), Ok(Some(_))))) {
        let on = render::advice::scope(&stage.on(installation));
        eprintln!(
            "The local configuration copy of {} was not changed: `vsd config pull {on}` takes \
             the files of the new Revision, `vsd config push {on}` sends the copy's own as the \
             next one",
            installation.name
        );
    }
}

/// The Installation and the Revision a copy repeats, with its label; the
/// newest Revision number seen is the base the copy names (D29, D36).
pub(crate) async fn revision_to_copy(
    stage: &mut Stage<'_>,
    chosen: Chosen<RevisionLookup>,
) -> Result<(BoundInstallation, (CopyOf, RevisionLabel), Origin)> {
    let origin = chosen.origin;
    let (installation, revision) = stage.revision(chosen).await?;
    let source = CopyOf::seen(&installation, &revision)?;
    Ok((installation, (source, revision.label), origin))
}

pub(crate) async fn prepare(args: PrepareArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let seeking = Seeking::changes("prepare").with(revision_option(args.revision.as_ref()));
    let mut stage = Stage::reach(ui, scope, seeking.by("-i")).await?;
    let (installation, deployable, origin) =
        to_deploy(&mut stage, args.revision.as_ref(), args.allow_unpushed).await?;
    if args.revision.is_none() {
        unseen_copy_hint(&stage, args.allow_unpushed);
    }
    let revision = deployable.revision();
    let action = Action {
        command: "prepare",
        weight: Weight::Changes,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&revision.label),
            origin,
        }),
        yes: args.agreed.yes,
    };
    let context = stage.context(Some(&installation));
    let context = with_revision(context, revision.id, &revision.label);
    stage.begin(&action, context).await?;
    let (wait, restart) = (!args.waiting.no_wait, named(args.restart));
    let choices = (&restart, args.allow_rolled_back);
    let link = &mut stage.link;
    let answer = deploy::prepare(link, &deployable, choices, wait).await?;
    stage.sent(answer, wait).await
}

/// The Installation and the Plan a Check or a Promote takes: the one named,
/// else the prepared one.
async fn planned(
    stage: &mut Stage<'_>,
    plan: Option<&IdPrefix>,
) -> Result<(BoundInstallation, BoundPlan, Origin)> {
    let (lookup, origin) = match plan {
        Some(prefix) => (PlanLookup::Named(prefix.clone()), Origin::Written),
        None => (PlanLookup::Prepared, Origin::Default),
    };
    let selector = stage.selector()?;
    let lookups = [
        Lookup::Installation(selector.clone()),
        Lookup::Plan {
            installation: selector,
            plan: lookup,
        },
    ];
    let [installation, plan] = stage.resolve(lookups, origin).await?;
    Ok((
        references::installation(installation)?,
        references::plan(plan)?,
        origin,
    ))
}

/// What a command of a Plan does, for its line and its question.
fn on_plan<'a>(
    (command, weight, yes): (&'static str, Weight, bool),
    installation: &'a BoundInstallation,
    (plan, origin): (&BoundPlan, Origin),
) -> Action<'a> {
    Action {
        command,
        weight,
        installation: Some(installation),
        object: Some(Chosen {
            value: format!("the Plan of {}", revision_label(&plan.of)),
            origin,
        }),
        yes,
    }
}

pub(crate) async fn check(args: PlanArgs, ui: &Ui) -> Result<()> {
    let seeking = Seeking::changes("check").with(plan_option(args.plan.as_ref()));
    let mut stage = Stage::reach(ui, Scope::installation(&args.on), seeking.by("-i")).await?;
    let (installation, plan, origin) = planned(&mut stage, args.plan.as_ref()).await?;
    let command = ("check", Weight::Changes, args.agreed.yes);
    let action = on_plan(command, &installation, (&plan, origin));
    let context = stage.context(Some(&installation));
    let context = with_revision(context, plan.revision, &plan.of);
    stage.begin(&action, context).await?;
    let wait = !args.waiting.no_wait;
    let answer = deploy::check(&mut stage.link, installation.id, plan.id, wait).await?;
    stage.sent(answer, wait).await
}

pub(crate) async fn promote(args: PromoteArgs, ui: &Ui) -> Result<()> {
    let seeking = Seeking::changes("promote").with(plan_option(args.plan.as_ref()));
    let mut stage = Stage::reach(ui, Scope::installation(&args.on), seeking.by("-i")).await?;
    let (installation, plan, origin) = planned(&mut stage, args.plan.as_ref()).await?;
    let command = ("promote", Weight::Runs, args.agreed.yes);
    let action = on_plan(command, &installation, (&plan, origin));
    eprintln!("{}", stage.acting(&action));
    let asking = stage.asking(&action);
    asking.possible()?;
    let view = deploy::plan(&mut stage.link, installation.id, plan.id).await?;
    deploy::no_downgrade(&view, args.allow_downgrade)?;
    let on = stage.on(&installation);
    agreed_on(&asking, stage.format(), ("Promote", &on), &view, UNCHANGED).await?;
    let context = stage.context(Some(&installation));
    let context = with_revision(context, plan.revision, &plan.of);
    stage.link.record(context);
    let wait = !args.waiting.no_wait;
    let options = PromoteOptions {
        allow_downgrade: args.allow_downgrade,
        allow_rolled_back: false,
        restart: named(args.restart),
    };
    let link = &mut stage.link;
    let answer = deploy::promote(link, installation.id, plan.id, options, wait).await?;
    continue_hint(&answer.operation, &stage);
    stage.sent(answer, wait).await
}

/// On a terminal's text forms, how to continue after an earlier Revision
/// was deployed by name (stderr, so the result on stdout stays one
/// document).
fn continue_hint(view: &OperationView, stage: &Stage<'_>) {
    let format = stage.format();
    if !matches!(format, Format::Text | Format::Wide) {
        return;
    }
    let style = output::presentation().style(format == Format::Wide);
    if let Some(hint) = render::operations::continuation(view, stage.link.target(), &style) {
        eprintln!("{hint}");
    }
}

/// The commands that run or stop what is already deployed.
#[derive(Clone, Copy)]
pub(crate) enum Control {
    Start,
    Stop,
    Restart,
}

pub(crate) async fn control(control: Control, args: ControlArgs, ui: &Ui) -> Result<()> {
    let command = match control {
        Control::Start => "start",
        Control::Stop => "stop",
        Control::Restart => "restart",
    };
    let seeking = Seeking::changes(command);
    let on = args.on.scope();
    let mut stage = Stage::reach(ui, Scope::installation(&on), seeking).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command,
        weight: Weight::Runs,
        installation: Some(&installation),
        object: None,
        yes: args.agreed.yes,
    };
    let context = stage.context(Some(&installation));
    stage.begin(&action, context).await?;
    let wait = !args.waiting.no_wait;
    let link = &mut stage.link;
    let answer = match control {
        Control::Start => deploy::start(link, installation.id, wait).await?,
        Control::Stop => deploy::stop(link, installation.id, wait).await?,
        Control::Restart => deploy::restart(link, installation.id, wait).await?,
    };
    stage.sent(answer, wait).await
}

pub(crate) async fn logs(args: LogsArgs, ui: &Ui) -> Result<()> {
    let selection = deploy::LogSelection {
        lines: LogLines::new(args.lines)?,
        filter: args.filter()?,
        services: named(args.services),
    };
    let seeking = Seeking::reads("logs");
    let on = args.on.scope();
    let mut stage = Stage::reach(ui, Scope::installation(&on), seeking).await?;
    let installation = stage.installation().await?;
    let link = &mut stage.link;
    let view = deploy::logs(link, installation.id, &selection, None).await?;
    if !args.follow {
        return stage.finish(view).await;
    }
    follow(&mut stage, installation.id, &selection, view).await
}

/// How often `logs --follow` asks for what came after its cursor (D21).
const FOLLOW_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// Print each answer of `logs --follow` as it comes, and read again after
/// its cursor, until the command is interrupted or the session ends.
async fn follow(
    stage: &mut Stage<'_>,
    installation: vsdeploy_domain::InstallationId,
    selection: &deploy::LogSelection,
    mut view: deploy::LogsView,
) -> Result<()> {
    use std::io::Write as _;
    loop {
        if view.lost {
            eprintln!(
                "vsd: lines may be missing here: the journal was rotated or the read started again"
            );
        } else if view.truncated {
            eprintln!("vsd: lines were skipped here to keep the newest 1 MiB");
        }
        {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(view.text.as_bytes())?;
            stdout.flush()?;
        }
        tokio::time::sleep(FOLLOW_POLL).await;
        let after = view.cursor.clone();
        let next = deploy::logs(&mut stage.link, installation, selection, after.clone()).await?;
        // A read with nothing new keeps the cursor it was given.
        view = deploy::LogsView {
            cursor: next.cursor.clone().or(after),
            ..next
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Logs {
        #[command(flatten)]
        args: LogsArgs,
    }

    fn sources(flags: &[&str]) -> Result<LogSources> {
        let mut command = vec!["logs", "-i", "staging"];
        command.extend_from_slice(flags);
        Ok(Logs::try_parse_from(command)
            .unwrap()
            .args
            .filter()?
            .sources)
    }

    #[test]
    fn each_v_shows_more_and_failures_shows_only_what_went_wrong() {
        let stderr = Some(LogStream::Stderr);
        assert_eq!(
            sources(&[]).unwrap(),
            LogSources::Application { stream: None }
        );
        assert_eq!(
            sources(&["--stderr"]).unwrap(),
            LogSources::Application { stream: stderr }
        );
        assert_eq!(
            sources(&["-v", "--stderr"]).unwrap(),
            LogSources::Events { stream: stderr }
        );
        assert_eq!(sources(&["-vv"]).unwrap(), LogSources::Raw);
        assert_eq!(sources(&["--failures"]).unwrap(), LogSources::Failures);
        assert!(sources(&["-vv", "--stdout"]).is_err(), "raw has no stream");
        assert!(sources(&["-vvv"]).is_err(), "two levels");
    }
}
