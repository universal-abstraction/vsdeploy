//! The deploy and run commands at the top level of `vsd`: the chains
//! `deploy` and `rollback`, the single steps `prepare`, `check` and
//! `promote`, `start`, `stop`, `restart`, and `logs`. Each acts on one
//! Installation.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use super::at;
use crate::{
    confirm::{Asking, Weight},
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Waiting, Written},
    output::{self, Format},
    progress::Ui,
    render,
    run::{Action, Stage, revision_label, with_revision},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use std::collections::BTreeSet;
use vsdeploy_domain::{
    IdPrefix, LogicalName, RevisionRef,
    logs::{LogFilter, LogPattern, LogSources, LogStream, LogTime},
};
use vsdeploy_protocol::{
    LogLines, OperationView, PlanView,
    selector::{Lookup, PlanLookup, RevisionLabel, RevisionLookup},
};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::{self, Chain, CopyOf, PromoteOptions},
    references::{self, BoundInstallation, BoundPlan, BoundRevision},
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
pub(crate) struct DeployArgs {
    #[command(flatten)]
    on: OnInstallation,
    /// The Revision to deploy, by number, ID or ID prefix [default: the newest]
    #[arg(long, value_name = "REVISION")]
    revision: Option<Written<RevisionRef>>,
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
    on: OnInstallation,
    #[command(flatten)]
    waiting: Waiting,
    #[command(flatten)]
    agreed: Agreed,
}

#[derive(clap::Args)]
pub(crate) struct LogsArgs {
    #[command(flatten)]
    on: OnInstallation,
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

fn named(services: Vec<LogicalName>) -> BTreeSet<LogicalName> {
    services.into_iter().collect()
}

/// The Installation and the Revision a deploy or a Prepare takes: the one
/// named, else the newest, which is refused while the local copy has
/// changes that were not pushed (D30): they would not be deployed.
async fn revision_to_prepare(
    stage: &mut Stage<'_>,
    written: Option<&Written<RevisionRef>>,
    allow_unpushed: bool,
) -> Result<(BoundInstallation, BoundRevision, Origin)> {
    let chosen = stage
        .place
        .revision(written, Unwritten::Default)
        .unwrap_or_else(|| Chosen::default(RevisionLookup::Newest));
    let origin = chosen.origin;
    let (installation, revision) = stage.revision(chosen).await?;
    if origin == Origin::Default && !allow_unpushed {
        let changed = stage.copy(&installation)?.unpushed()?;
        if !changed.is_empty() {
            return Err(WorkspaceError::UnpushedChanges {
                installation: installation.name,
                changed,
            }
            .into());
        }
    }
    Ok((installation, revision, origin))
}

/// The question between Check and Promote of a chain: the Plan is known
/// and nothing runs differently yet.
fn consent(asking: &Asking, chain: Chain, plan: &PlanView) -> vsdeploy_workspace::Result<()> {
    let shown = format!(
        "Promote of Revision {}: {}",
        plan.revision_number,
        render::operations::effects(&plan.effects, false, true)
    );
    asking.ask_after(Some(&shown), &declined(chain, plan))
}

/// What a chain leaves when its Promote is declined. What runs is as it
/// was, but the steps before the question are done: a Plan is prepared and
/// checked, and a rollback has made its copy the newest Revision, which a
/// plain `vsd deploy` would take. The prepared Revision cannot be removed,
/// so the copy goes only once a Prepare of another Revision replaced its
/// Plan.
fn declined(chain: Chain, plan: &PlanView) -> String {
    let number = plan.revision_number;
    let head = "the Promote was not run and nothing runs differently";
    match chain {
        Chain::Deploy => format!(
            "{head}; the Plan of Revision {number} stays prepared and checked: `vsd promote` \
             runs it"
        ),
        Chain::Rollback => format!(
            "{head}; Revision {number}, the copy, is now the newest Revision and its Plan stays \
             prepared and checked: `vsd promote` runs it. To drop the copy instead, prepare \
             another Revision (`vsd prepare --revision N`), then `vsd revision rm {}`",
            number.get()
        ),
    }
}

pub(crate) async fn deploy(args: DeployArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let mut stage = Stage::open(ui, scope).await?;
    let (installation, revision, origin) =
        revision_to_prepare(&mut stage, args.revision.as_ref(), args.allow_unpushed).await?;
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
    // The question comes after Prepare and Check: without a terminal the
    // chain must not start.
    let asking = stage.asking(&action);
    asking.possible()?;
    let context = stage.context(Some(&installation));
    stage.record(with_revision(context, revision.id, &revision.label));
    let mut consent = |plan: &PlanView| consent(&asking, Chain::Deploy, plan);
    let options = PromoteOptions {
        allow_downgrade: args.allow_downgrade,
        restart: named(args.restart),
    };
    let link = &mut stage.link;
    let view = deploy::deploy(link, installation.id, revision.id, options, &mut consent).await?;
    if let Some(promote) = view.steps.last() {
        continue_hint(&promote.operation, &stage);
    }
    stage.finish(view).await
}

pub(crate) async fn rollback(args: RollbackArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let mut stage = Stage::open(ui, scope).await?;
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
    stage.record(stage.context(Some(&installation)));
    let mut consent = |plan: &PlanView| consent(&asking, Chain::Rollback, plan);
    let restart = named(args.restart);
    let link = &mut stage.link;
    let view = deploy::rollback(link, installation.id, source.0, restart, &mut consent).await?;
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
    let newest = installation.newest_number.ok_or_else(|| {
        WorkspaceError::Transport(
            "the server found a Revision of an Installation without one".into(),
        )
    })?;
    let source = CopyOf {
        revision: revision.id,
        newest,
    };
    Ok((installation, (source, revision.label), origin))
}

pub(crate) async fn prepare(args: PrepareArgs, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(&args.on).object(at(args.revision.as_ref()), Field::Revision);
    let mut stage = Stage::open(ui, scope).await?;
    let (installation, revision, origin) =
        revision_to_prepare(&mut stage, args.revision.as_ref(), args.allow_unpushed).await?;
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
    stage.begin(
        &action,
        with_revision(context, revision.id, &revision.label),
    )?;
    let (wait, restart) = (!args.waiting.no_wait, named(args.restart));
    let link = &mut stage.link;
    let answer = deploy::prepare(link, installation.id, revision.id, &restart, wait).await?;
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

/// Say what a command of a Plan acts on, ask and record: the Plan's
/// Revision is the context's.
fn begin_planned(
    stage: &Stage<'_>,
    command: (&'static str, Weight, bool),
    installation: &BoundInstallation,
    plan: (&BoundPlan, Origin),
) -> Result<()> {
    let (command, weight, yes) = command;
    let action = Action {
        command,
        weight,
        installation: Some(installation),
        object: Some(Chosen {
            value: format!("the Plan of {}", revision_label(&plan.0.of)),
            origin: plan.1,
        }),
        yes,
    };
    let context = stage.context(Some(installation));
    stage.begin(&action, with_revision(context, plan.0.revision, &plan.0.of))
}

pub(crate) async fn check(args: PlanArgs, ui: &Ui) -> Result<()> {
    let mut stage = Stage::open(ui, Scope::installation(&args.on)).await?;
    let (installation, plan, origin) = planned(&mut stage, args.plan.as_ref()).await?;
    let command = ("check", Weight::Changes, args.agreed.yes);
    begin_planned(&stage, command, &installation, (&plan, origin))?;
    let wait = !args.waiting.no_wait;
    let answer = deploy::check(&mut stage.link, installation.id, plan.id, wait).await?;
    stage.sent(answer, wait).await
}

pub(crate) async fn promote(args: PromoteArgs, ui: &Ui) -> Result<()> {
    let mut stage = Stage::open(ui, Scope::installation(&args.on)).await?;
    let (installation, plan, origin) = planned(&mut stage, args.plan.as_ref()).await?;
    let command = ("promote", Weight::Runs, args.agreed.yes);
    begin_planned(&stage, command, &installation, (&plan, origin))?;
    let wait = !args.waiting.no_wait;
    let options = PromoteOptions {
        allow_downgrade: args.allow_downgrade,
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
    let mut stage = Stage::open(ui, Scope::installation(&args.on)).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command: match control {
            Control::Start => "start",
            Control::Stop => "stop",
            Control::Restart => "restart",
        },
        weight: Weight::Runs,
        installation: Some(&installation),
        object: None,
        yes: args.agreed.yes,
    };
    stage.begin(&action, stage.context(Some(&installation)))?;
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
    let mut stage = Stage::open(ui, Scope::installation(&args.on)).await?;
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

    /// A Promote that a person declines leaves what the chain did before
    /// the question; the message must say so instead of "nothing was
    /// changed".
    #[test]
    fn a_declined_promote_says_what_the_chain_left() {
        use vsdeploy_domain::{PlanId, ReleaseId, ReleaseSequence, RevisionId, Timestamp, Version};
        let plan = PlanView {
            plan: crate::render::fixed_id::<PlanId>(60),
            revision: crate::render::fixed_id::<RevisionId>(61),
            revision_number: vsdeploy_domain::RevisionNumber::new(4),
            release: crate::render::fixed_id::<ReleaseId>(62),
            release_sequence: ReleaseSequence::new(2),
            release_version: Version::new("1.0.0").unwrap(),
            prepared_against: None,
            effects: std::collections::BTreeMap::new(),
            published: Vec::new(),
            restart: BTreeSet::new(),
            created: Vec::new(),
            created_at: Timestamp::from_unix_millis(0),
        };
        let deploy = declined(Chain::Deploy, &plan);
        assert_eq!(
            deploy,
            "the Promote was not run and nothing runs differently; the Plan of Revision #4 stays \
             prepared and checked: `vsd promote` runs it"
        );
        let rollback = declined(Chain::Rollback, &plan);
        assert!(
            rollback.contains("Revision #4, the copy, is now the newest Revision"),
            "{rollback}"
        );
        assert!(
            rollback.contains(
                "prepare another Revision (`vsd prepare --revision N`), then `vsd revision rm 4`"
            ),
            "{rollback}"
        );
        for text in [deploy, rollback] {
            assert!(!text.contains(crate::confirm::UNCHANGED), "{text}");
        }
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
