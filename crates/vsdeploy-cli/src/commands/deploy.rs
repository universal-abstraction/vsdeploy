//! The deploy and run commands at the top level of `vsd`: the chains
//! `deploy` and `rollback`, the single steps `prepare`, `check` and
//! `promote`, `start`, `stop`, `restart`, and `logs`. Each acts on one
//! Installation.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use super::{
    at,
    code::Code,
    config::{files_follow, no_example_values, say_carried, say_refreshed},
    first, settings,
};
use crate::{
    confirm::{Asking, Question, UNCHANGED, Weight},
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnAddress, OnInstallation, Values, Waiting, Written},
    output::{self, Format},
    progress::Ui,
    render,
    run::{Action, Stage, release_label, revision_label, with_revision},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use std::{collections::BTreeSet, path::PathBuf};
use vsdeploy_domain::{
    IdPrefix, LogicalName, ReleaseId, ReleaseRef, RevisionId, RevisionRef,
    logs::{LogFilter, LogPattern, LogSources, LogStream, LogTime},
    settings::SettingsInput,
};
use vsdeploy_project as project;
use vsdeploy_protocol::{
    InstallationDetail, LogLines, PlanView, WaitingView,
    selector::{Lookup, PlanLookup, RevisionLabel, RevisionLookup},
};
use vsdeploy_workspace::{
    WorkspaceError,
    config::{self, Carried},
    deploy::{self, CopyOf, DeployView, Deployable, NextRevision, PromoteOptions, Standing, Then},
    operations::{self, OperationAnswer},
    pruning,
    references::{self, BoundInstallation, BoundPlan, BoundRelease},
    target::InstallationOn,
};

/// What a new version is made of, for `deploy` and `prepare`.
#[derive(clap::Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an option of its own on the command line"
)]
pub(crate) struct Content {
    /// Take this Revision again, by number, ID or ID prefix
    #[arg(long, value_name = "REVISION")]
    revision: Option<Written<RevisionRef>>,
    /// Take this Release, by number, ID or ID prefix [default: the code in the
    /// directory]
    #[arg(long, value_name = "RELEASE", conflicts_with = "revision")]
    pub(super) release: Option<Written<ReleaseRef>>,
    /// Take the code in the directory; needed where nobody is asked
    #[arg(long, conflicts_with_all = ["revision", "release"])]
    publish: bool,
    #[command(flatten)]
    pub(super) values: Values,
    /// Take ports and networks from this file. A value somebody changed on
    /// the server since stops the command
    #[arg(long, value_name = "FILE", conflicts_with = "revision")]
    pub(super) settings: Option<PathBuf>,
    /// Take the file's values also over changes made on the server
    #[arg(long, requires = "settings")]
    overwrite: bool,
    /// Take the config files edited here along; needed where nobody is asked
    #[arg(long, conflicts_with_all = ["revision", "allow_unpushed"])]
    with_edits: bool,
    /// Go on without the config files edited here; they stay as they are
    #[arg(long, conflicts_with = "revision")]
    allow_unpushed: bool,
    /// Take config files along that still have the word CHANGEME of an example
    #[arg(long, conflicts_with_all = ["revision", "allow_unpushed"])]
    allow_changeme: bool,
    /// Take a Release whose code a rollback left
    #[arg(long)]
    allow_rolled_back: bool,
}
impl Content {
    /// `--revision` alone, or everything else.
    fn revision(&self) -> Result<Option<&Written<RevisionRef>>> {
        if self.revision.is_some() && !self.values.change()?.is_empty() {
            return Err(CliError::Usage(
                "--revision takes that Revision as it is: no --port, --network or --alias".into(),
            ));
        }
        Ok(self.revision.as_ref())
    }
}

#[derive(clap::Args)]
pub(crate) struct PrepareArgs {
    #[command(flatten)]
    on: OnInstallation,
    #[command(flatten)]
    content: Content,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE")]
    restart: Vec<LogicalName>,
    /// Remove the version that is prepared, with its Revision, and prepare
    /// none
    #[arg(long, conflicts_with_all = [
        "revision", "release", "publish", "ports", "networks", "aliases", "settings", "with_edits",
        "allow_unpushed", "allow_changeme", "allow_rolled_back", "restart",
    ])]
    drop: bool,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}
impl PrepareArgs {
    /// Whether a new Revision comes before the Prepare; `--revision` names
    /// one that is there.
    pub(crate) fn makes_a_version(&self) -> bool {
        self.content.revision.is_none()
    }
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
pub(crate) struct DeployArgs {
    #[command(flatten)]
    on: OnInstallation,
    #[command(flatten)]
    content: Content,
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

/// The Revision a chain made before its question; one that is declined is
/// removed again.
#[derive(Clone, Copy)]
pub(super) enum Making {
    Nothing,
    /// `deploy` of another Release, edited files or other settings.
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
    ui: &Ui,
    (command, on): (&str, &InstallationOn),
    (plan, now): (&PlanView, &Standing),
    declined: &str,
) -> vsdeploy_workspace::Result<()> {
    if matches!(ui.format, Format::Text | Format::Wide) || asking.question != Question::None {
        let root = asking.root.as_deref();
        let earlier = root.is_some_and(|root| {
            deploy::of_earlier_commit(plan, |new, old| project::came_before(root, new, old))
        });
        let known = render::plan::Known {
            down: Some(&now.down),
            earlier,
            code: asking.code.as_deref(),
            unedited: Some(&asking.unedited),
        };
        let table = render::plan::table((command, on), plan, known, output::canvas());
        ui.progress.plan(&table);
    }
    asking.ask_after(declined).await?;
    if asking.question != Question::None {
        ui.progress.answered();
    }
    Ok(())
}

/// The question between Check and Promote of a chain: the Plan is known
/// and nothing runs differently yet.
pub(super) async fn consent(
    asking: &Asking,
    ui: &Ui,
    on: &InstallationOn,
    making: Making,
    (plan, now): (&PlanView, &Standing),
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
    agreed_on(asking, ui, (command, on), (plan, now), &declined).await
}

/// Outside the Project's directory nothing tells whether there are edits a
/// deploy would take along.
fn unseen_edits_hint(stage: &Stage<'_>, allow_unpushed: bool) {
    if stage.site.work.is_none() && !allow_unpushed {
        eprintln!(
            "vsd: this takes the config files the server has; what was edited in the directory of \
             the Project is not seen here"
        );
    }
}

/// How `deploy` and `prepare` go on with a new version.
pub(super) struct Going {
    command: &'static str,
    pub(super) then: Then,
    options: PromoteOptions,
    yes: bool,
}

impl Going {
    pub(super) fn action<'a>(
        &self,
        installation: Option<&'a BoundInstallation>,
        named: Option<&Chosen<BoundRelease>>,
    ) -> Action<'a> {
        Action {
            command: self.command,
            weight: match self.then {
                Then::Deploy => Weight::Runs,
                Then::Prepare { .. } | Then::DeployChange | Then::PrepareChange | Then::Keep => {
                    Weight::Changes
                }
            },
            installation,
            object: named.map(|release| Chosen {
                value: release_label(&release.value.label),
                origin: release.origin,
            }),
            yes: self.yes,
        }
    }
}

/// Edits go along only when a person sees it or said it.
fn nothing_unsent(on: InstallationOn, files: Option<&Carried>) -> Result<()> {
    match files {
        Some(files) => Err(WorkspaceError::Unsent {
            copy: Box::new(on),
            files: files.edited.clone(),
        }
        .into()),
        None => Ok(()),
    }
}

impl Going {
    /// What a person is asked before anything is made. A deploy asks after
    /// Prepare and Check, so without a terminal its chain must not start; its
    /// table says what is easy to regret, so an answer allows that too.
    /// `left` says what is there already when the answer is no.
    async fn before(&mut self, asking: &Asking, left: &str) -> Result<()> {
        match self.then {
            Then::Deploy => {
                asking.possible()?;
                self.options.allow_downgrade |= asking.asks();
                self.options.allow_rolled_back |= asking.asks();
                Ok(())
            }
            Then::Prepare { .. } | Then::DeployChange | Then::PrepareChange | Then::Keep => {
                Ok(asking.ask_after(left).await?)
            }
        }
    }
}

/// The config files edited here that go into a version with this `code`;
/// `None` for none. When a person is asked (`asks`), a file the code needs and
/// nobody has starts from its example.
async fn edits(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    code: &Code,
    (asks, allow_changeme): (bool, bool),
) -> Result<Option<Carried>> {
    let Some(copy) = stage.copy_here(installation)? else {
        return Ok(None);
    };
    let mut files = config::refresh(&mut stage.link, &copy).await?;
    say_refreshed(installation, &files.standing);
    let declared = code.declared(stage).await?;
    if asks {
        for file in config::start_missing(&copy, &mut files, &declared)? {
            eprintln!("{file} starts from its example");
        }
    }
    for (file, line) in files.installed_placeholders(&declared) {
        eprintln!("vsd: {file}, which is installed, has CHANGEME in line {line}");
    }
    if files.standing.edits().is_empty() {
        return Ok(None);
    }
    let carried = config::carry(&copy, &files, &declared)?;
    say_carried(&carried);
    no_example_values(stage.on(installation), &carried, allow_changeme)?;
    Ok(Some(carried).filter(|carried| !carried.edited.is_empty()))
}

/// The settings a new version gets, as far as the command says them. Read
/// before anything is published: a mistake here is found first.
async fn input(
    stage: &mut Stage<'_>,
    content: &Content,
    installation: &BoundInstallation,
    detail: &InstallationDetail,
) -> Result<SettingsInput> {
    let change = content.values.change()?;
    let (file, overwrite) = (content.settings.as_deref(), content.overwrite);
    let input = settings::input(file, overwrite, change, &detail.settings)?;
    unseen_edits_hint(stage, content.allow_unpushed);
    if file.is_none() {
        settings::other_file_hint(stage, installation).await?;
    }
    Ok(input)
}

/// Ask for each network that `release` declares and nobody named: they are
/// known once it is published. An interrupt ends the question.
async fn networks(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    release: ReleaseId,
    (asks, input): (bool, &mut SettingsInput),
) -> Result<()> {
    if !asks {
        return Ok(());
    }
    let interrupt = &stage.ui.interrupt;
    let asked = settings::ask_new_networks(stage, installation, release, &mut input.change);
    match interrupt.or(asked).await {
        Some(asked) => asked,
        None => Err(stage.link.interrupted().into()),
    }
}

/// What a "no" leaves after the steps in `made`.
fn left(made: &[OperationAnswer]) -> &'static str {
    if made.is_empty() {
        UNCHANGED
    } else {
        "what was made so far stays"
    }
}

/// A version nobody switched to goes when another one is prepared: said
/// before anything is made, for it may be another person's. `next` is the
/// Revision the command names; prepared again, it displaces nothing.
pub(super) fn say_displaced(detail: &InstallationDetail, next: Option<RevisionId>) {
    let goes = |waits: &&WaitingView| waits.unswitched && Some(waits.revision) != next;
    if let Some(waits) = detail.waiting.as_ref().filter(goes) {
        eprintln!(
            "This replaces the prepared version: {}",
            render::status::prepared(waits, &output::presentation().style(false))
        );
    }
}

/// The Installation a new version is for, with the Release the command names;
/// the first one of the Project is made here.
async fn installed_or_first(
    stage: &mut Stage<'_>,
    (content, going): (&Content, &Going),
    made: &mut Vec<OperationAnswer>,
) -> Result<(
    BoundInstallation,
    Option<Chosen<BoundRelease>>,
    Option<Code>,
)> {
    let (named, missing) = if stage.place.installation.is_some() {
        let chosen = stage
            .place
            .release(content.release.as_ref(), Unwritten::Default);
        match stage.release(chosen).await {
            Ok((installation, release)) => return Ok((installation, release, None)),
            Err(error) => match first::unknown(&error) {
                Some(name) => (Some(name), Some(error)),
                None => return Err(error),
            },
        }
    } else {
        (None, None)
    };
    let code = first::make(stage, named, missing, (content, going), made).await?;
    let chosen = stage
        .place
        .release(content.release.as_ref(), Unwritten::Default);
    let (installation, release) = stage.release(chosen).await?;
    Ok((installation, release, Some(code)))
}

/// What a new version is made for and of.
struct Subject {
    installation: BoundInstallation,
    /// The Release the command names.
    named: Option<Chosen<BoundRelease>>,
    detail: InstallationDetail,
    code: Code,
}

/// Find it, and say what the command acts on. What had to be made for it is
/// added to `made`.
async fn subject(
    stage: &mut Stage<'_>,
    (content, going): (&Content, &Going),
    made: &mut Vec<OperationAnswer>,
) -> Result<Subject> {
    let (installation, named, first) = installed_or_first(stage, (content, going), made).await?;
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    let action = going.action(Some(&installation), named.as_ref());
    eprintln!("{}", stage.acting(&action));
    say_displaced(&detail, None);
    let code = if let Some(code) = first {
        code
    } else {
        let named = named.as_ref().map(|release| &release.value);
        let of = (going, content.publish);
        Code::of(stage, of, &installation, named, &detail).await?
    };
    Ok(Subject {
        installation,
        named,
        detail,
        code,
    })
}

/// Make a new version over the installed one, and go on with it.
async fn next_version(stage: &mut Stage<'_>, content: Content, going: Going) -> Result<DeployView> {
    let (then, mut made) = (going.then, Vec::new());
    let version = Box::pin(over_installed(stage, content, going, &mut made)).await;
    // What was made before an error is there, and the error names it.
    version.map_err(|error| error.after(&mut stage.link, then, made))
}

/// [`next_version`], with the steps in `made` until the chain has them.
async fn over_installed(
    stage: &mut Stage<'_>,
    mut content: Content,
    mut going: Going,
    made: &mut Vec<OperationAnswer>,
) -> Result<DeployView> {
    let Subject {
        installation,
        named,
        detail,
        mut code,
    } = Box::pin(subject(stage, (&content, &going), made)).await?;
    let action = going.action(Some(&installation), named.as_ref());
    let installed = detail.summary.active.as_ref().map(|active| active.release);
    let files = if content.allow_unpushed {
        None
    } else {
        let asks = stage.asking_about(&action, true).asks();
        let how = (asks, content.allow_changeme);
        edits(stage, &installation, &code, how).await?
    };
    let unnamed = named.is_none() && !content.publish && !code.is_of(installed);
    let mut asking = stage.asking_about(&action, unnamed || files.is_some());
    asking.code = code.described();
    let unedited = files.as_ref().map(|files| files.unedited.clone());
    asking.unedited = unedited.unwrap_or_default();
    if !content.with_edits && !asking.asks() {
        nothing_unsent(stage.on(&installation), files.as_ref())?;
    }
    let asks = content.settings.is_none() && !going.yes;
    if !made.is_empty() {
        // The first Installation was made with them; a pipe has them once.
        content.settings = None;
    }
    let mut input = input(stage, &content, &installation, &detail).await?;
    let copy = stage.copy_here(&installation)?;
    going.before(&asking, left(made)).await?;
    let recorded = stage.context(Some(&installation));
    stage.link.record(recorded);
    let (release, published) = code.published(stage, going.then).await?;
    made.extend(published);
    networks(stage, &installation, release, (asks, &mut input)).await?;
    let next = NextRevision {
        before: std::mem::take(made),
        release: Some(release),
        files,
        settings: input.clone(),
        then: going.then,
        options: going.options,
    };
    let (ui, on) = (stage.ui, stage.on(&installation));
    let agreed = async |plan: &PlanView, now: &Standing| {
        // With nothing to change the Revision is one that was there.
        let making = if deploy::had(&detail, plan.revision) {
            Making::Nothing
        } else {
            Making::Next
        };
        consent(&asking, ui, &on, making, (plan, now)).await
    };
    let of = (&installation, copy.as_ref());
    let view = deploy::configure(&mut stage.link, of, next, agreed).await?;
    ui.progress.outcome();
    settings::changed(stage, &installation, (&view, Some(&input))).await;
    Ok(view)
}

pub(crate) async fn deploy(args: DeployArgs, ui: &Ui) -> Result<()> {
    let options = PromoteOptions {
        allow_downgrade: args.allow_downgrade,
        allow_rolled_back: args.content.allow_rolled_back,
        restart: named(args.restart),
    };
    if let Some(revision) = args.content.revision()? {
        return deploy_revision(&args.on, revision, (options, args.agreed.yes), ui).await;
    }
    let object = at(args.content.release.as_ref());
    let mut stage = first::reach(ui, &args.on, object, args.agreed.yes).await?;
    let going = Going {
        command: "deploy",
        then: Then::Deploy,
        options,
        yes: args.agreed.yes,
    };
    let view = next_version(&mut stage, args.content, going).await?;
    stage.finish(view).await
}

/// The Installation and the Revision a command names.
async fn named_revision(
    stage: &mut Stage<'_>,
    written: &Written<RevisionRef>,
) -> Result<(BoundInstallation, Deployable, Origin)> {
    let chosen = stage.place.revision(Some(written), Unwritten::Default);
    let chosen = stage.place.required(chosen, "Revision")?;
    let origin = chosen.origin;
    let (installation, revision) = stage.revision(chosen).await?;
    Ok((installation, Deployable::named(revision), origin))
}

/// `deploy --revision`: a copy of that one, or itself when it is installed or
/// waits as the prepared version.
async fn deploy_revision(
    on: &OnInstallation,
    written: &Written<RevisionRef>,
    (mut options, yes): (PromoteOptions, bool),
    ui: &Ui,
) -> Result<()> {
    let scope = Scope::installation(on).object(at(Some(written)), Field::Revision);
    let mut stage = Stage::reach(ui, scope, Effect::Changes).await?;
    let (installation, deployable, origin) = named_revision(&mut stage, written).await?;
    let revision = deployable.revision();
    let action = Action {
        command: "deploy",
        weight: Weight::Runs,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&revision.label),
            origin,
        }),
        yes,
    };
    eprintln!("{}", stage.acting(&action));
    // The question comes after Prepare and Check: without a terminal the
    // chain must not start.
    let asking = stage.asking(&action);
    asking.possible()?;
    let context = stage.context(Some(&installation));
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    let on = stage.on(&installation);
    let ui = stage.ui;
    options.allow_downgrade |= asking.asks();
    options.allow_rolled_back |= asking.asks();
    say_displaced(&detail, Some(revision.id));
    let view = if deploy::stands(&detail, revision.id) {
        let context = with_revision(context, revision.id, &revision.label);
        stage.link.record(context);
        let consent = async |plan: &PlanView, now: &Standing| {
            consent(&asking, ui, &on, Making::Nothing, (plan, now)).await
        };
        deploy::deploy(&mut stage.link, &deployable, options, consent).await?
    } else {
        stage.link.record(context);
        let source = CopyOf::seen(&installation, revision)?;
        let consent = async |plan: &PlanView, now: &Standing| {
            consent(&asking, ui, &on, Making::Next, (plan, now)).await
        };
        deploy::again(&mut stage.link, installation.id, source, options, consent).await?
    };
    ui.progress.outcome();
    files_follow(&mut stage, &installation).await;
    stage.finish(view).await
}

pub(crate) async fn rollback(args: RollbackArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let mut stage = Stage::reach(ui, scope, Effect::Changes).await?;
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
    say_displaced(
        &vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?,
        None,
    );
    // The Revision named is the source: the copy becomes the context's.
    let context = stage.context(Some(&installation));
    stage.link.record(context);
    let on = stage.on(&installation);
    let ui = stage.ui;
    let consent = async |plan: &PlanView, now: &Standing| {
        consent(&asking, ui, &on, Making::Copy, (plan, now)).await
    };
    let restart = named(args.restart);
    let link = &mut stage.link;
    let view = deploy::rollback(link, installation.id, source.0, restart, consent).await?;
    ui.progress.outcome();
    files_follow(&mut stage, &installation).await;
    stage.finish(view).await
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
    let wait = !args.waiting.no_wait;
    if args.drop {
        return Box::pin(drop_prepared(args, ui)).await;
    }
    if args.content.revision()?.is_some() {
        return Box::pin(prepare_revision(args, ui)).await;
    }
    let object = at(args.content.release.as_ref());
    let mut stage = first::reach(ui, &args.on, object, args.agreed.yes).await?;
    let going = Going {
        command: "prepare",
        then: Then::Prepare { wait },
        options: PromoteOptions {
            allow_downgrade: false,
            allow_rolled_back: args.content.allow_rolled_back,
            restart: named(args.restart),
        },
        yes: args.agreed.yes,
    };
    let mut view = next_version(&mut stage, args.content, going).await?;
    match view.steps.pop() {
        Some(prepared) => stage.sent(prepared, wait).await,
        None => stage.finish(view).await,
    }
}

/// `prepare --drop`: the version nobody switched to goes, with its Revision.
async fn drop_prepared(args: PrepareArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).unattended(args.agreed.yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let installation = stage.installation().await?;
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    let revision = deploy::droppable(&detail)?;
    let action = Action {
        command: "prepare --drop",
        weight: Weight::Removes,
        installation: Some(&installation),
        object: Some(Chosen {
            value: revision_label(&revision.1),
            origin: Origin::Default,
        }),
        yes: args.agreed.yes,
    };
    let context = stage.context(Some(&installation));
    stage.begin(&action, context).await?;
    let wait = !args.waiting.no_wait;
    let link = &mut stage.link;
    let answer = pruning::drop_prepared(link, installation.id, revision.0, wait).await?;
    stage.sent(answer, wait).await
}

/// `prepare --revision`: a copy of that one, or itself when it is installed
/// or prepared already.
async fn prepare_revision(args: PrepareArgs, ui: &Ui) -> Result<()> {
    let written = args.content.revision.as_ref();
    let scope = Scope::installation(&args.on).object(at(written), Field::Revision);
    let mut stage = Stage::reach(ui, scope, Effect::Changes).await?;
    let written = written.ok_or_else(|| CliError::Usage("name a Revision".into()))?;
    let (installation, deployable, origin) = named_revision(&mut stage, written).await?;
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
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    let (wait, restart) = (!args.waiting.no_wait, named(args.restart));
    say_displaced(&detail, Some(revision.id));
    if deploy::stands(&detail, revision.id) {
        let context = with_revision(context, revision.id, &revision.label);
        stage.begin(&action, context).await?;
        let choices = (&restart, args.content.allow_rolled_back);
        let link = &mut stage.link;
        let answer = deploy::prepare(link, &deployable, choices, wait).await?;
        return stage.sent(answer, wait).await;
    }
    let source = CopyOf::seen(&installation, revision)?;
    // The Revision named is the source: the copy becomes the context's.
    stage.begin(&action, context).await?;
    let options = PromoteOptions {
        allow_downgrade: false,
        allow_rolled_back: args.content.allow_rolled_back,
        restart,
    };
    let link = &mut stage.link;
    let mut view = deploy::prepare_again(link, installation.id, source, &options, wait).await?;
    match view.steps.pop() {
        Some(prepared) => stage.sent(prepared, wait).await,
        None => stage.finish(view).await,
    }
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
    let mut stage = Stage::reach(ui, Scope::installation(&args.on), Effect::Changes).await?;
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
    let mut stage = Stage::reach(ui, Scope::installation(&args.on), Effect::Changes).await?;
    let (installation, plan, origin) = planned(&mut stage, args.plan.as_ref()).await?;
    let command = ("promote", Weight::Runs, args.agreed.yes);
    let action = on_plan(command, &installation, (&plan, origin));
    eprintln!("{}", stage.acting(&action));
    // The Plan that waits may be another one than a person thinks of.
    let asking = stage.asking_about(&action, args.plan.is_none());
    if args.plan.is_none() && !asking.asks() {
        let on = Box::new(stage.on(&installation));
        return Err(WorkspaceError::PlanNotNamed(on).into());
    }
    asking.possible()?;
    let view = deploy::plan(&mut stage.link, installation.id, plan.id).await?;
    deploy::no_downgrade(&view, args.allow_downgrade)?;
    let now = Standing::before(&mut stage.link, installation.id, &view).await;
    let on = stage.on(&installation);
    agreed_on(&asking, ui, ("Promote", &on), (&view, &now), UNCHANGED).await?;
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
    ui.progress.outcome();
    if wait && operations::succeeded(&answer.operation) {
        files_follow(&mut stage, &installation).await;
    }
    stage.sent(answer, wait).await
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
    let on = args.on.scope();
    let mut stage = Stage::reach(ui, Scope::installation(&on), Effect::Changes).await?;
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
    let on = args.on.scope();
    let mut stage = Stage::reach(ui, Scope::installation(&on), Effect::Reads).await?;
    let installation = stage.installation().await?;
    let link = &mut stage.link;
    let mut view = deploy::logs(link, installation.id, &selection, None).await?;
    if !args.follow {
        if matches!(ui.format, Format::Text | Format::Wide) {
            view.text = output::application_text(&view.text).into_owned();
        }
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
    loop {
        if view.lost {
            eprintln!(
                "vsd: lines may be missing here: the journal was rotated or the read started again"
            );
        } else if view.truncated {
            eprintln!("vsd: lines were skipped here to keep the newest 1 MiB");
        }
        output::write(output::application_text(&view.text).as_bytes())?;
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
