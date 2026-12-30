//! The deploy family: Prepare, Check and Promote
//! as separate operations, start, stop, restart and bounded logs, and the
//! chains of them that a person runs as one command (D11): `deploy`, and
//! `rollback`, which deploys a copy of an earlier Revision (D36). A chain
//! takes one confirmation, asked between Check and Promote, so the
//! CLI's question and a later TUI's dialog are the same step (D33).
use crate::{
    config::{self, Carried},
    error::{Result, WorkspaceError},
    installations,
    interrupt::Interrupt,
    link::Link,
    operations::{Mutation, OperationAnswer, into_outcome},
    references::{self, BoundInstallation, BoundRevision},
    releases::{self, Publication, Publish},
    settings,
    target::InstallationOn,
    workdir::copy::LocalCopy,
};
use serde::Serialize;
use std::collections::BTreeSet;
pub use vsdeploy_domain::operation::Chain;
use vsdeploy_domain::{
    InstallationId, InstallationName, LogicalName, PlanId, ReleaseId, RevisionId, RevisionNumber,
    RuleError,
    installation::RunIntent,
    logs::{LogCursor, LogFilter},
    operation::{
        Configured, OperationKind, OperationRequest, OperationResult, OperationState,
        command::{
            Check, InstallationConfigure, Prepare, Promote, Restart, RevisionCopy, RevisionCreate,
            RevisionRemove, Start, Stop,
        },
    },
    payload::Payload,
    plan::Strategy,
    release::{GitCommit, SourceProvenance},
    settings::SettingsInput,
    status::RunState,
};
use vsdeploy_protocol::{
    InstallationDetail, InstallationLogs, InstallationSelector, InstallationSummary, LogLines,
    LogsDownload, OperationDetail, PlanShow, PlanView, RevisionSummary, RuntimeView,
    selector::{Lookup, RevisionLookup},
    selector::{ReleaseLabel, RevisionLabel},
};

/// Choices of a Promote and of the chains.
#[derive(Clone, Debug, Default)]
pub struct PromoteOptions {
    /// Allow a Release older than the Installation's baseline (D36).
    pub allow_downgrade: bool,
    /// Allow a Release a rollback left.
    pub allow_rolled_back: bool,
    /// Services with `on_change = "confirm"` the deploy may stop (D23).
    pub restart: BTreeSet<LogicalName>,
}

/// The error of a chain whose `steps` succeeded and that `error` then
/// ended; the operation the error carries is its last step.
pub(crate) fn stopped(
    chain: Chain,
    target: &crate::target::Target,
    mut steps: Vec<OperationAnswer>,
    withdrawn: bool,
    (error, standing): (WorkspaceError, Option<Standing>),
) -> WorkspaceError {
    if let Some(view) = error.operation() {
        steps.push(OperationAnswer {
            operation: view.clone(),
        });
    }
    WorkspaceError::ChainStopped {
        chain,
        target: target.clone(),
        steps,
        withdrawn,
        standing: standing.map(Box::new),
        source: Box::new(error),
    }
}

/// How an Installation stands: what the records of a Plan do not say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// The services of the active Plan that do not run; empty also when the
    /// server could not observe them.
    pub down: BTreeSet<LogicalName>,
    /// The Revision `vsd rollback` goes back to, looked for while the
    /// Installation needs attention.
    pub back: Option<RevisionNumber>,
}
impl Standing {
    /// How it stands before the Promote of `plan`.
    pub async fn before(link: &mut Link, installation: InstallationId, plan: &PlanView) -> Self {
        if plan.prepared_against.is_none() {
            return Self::default();
        }
        Self::of(link, installation).await.unwrap_or_default()
    }

    /// `None` when the server does not answer: it only makes what is shown
    /// more exact, so it never ends a chain.
    async fn of(link: &mut Link, installation: InstallationId) -> Option<Self> {
        let detail = installations::show(link, installation).await.ok()?;
        let down = match detail.runtime {
            Some(RuntimeView::Observed { services, .. }) => services
                .into_iter()
                .filter(|(_, service)| {
                    !matches!(service.state, RunState::Running | RunState::Unknown)
                })
                .map(|(name, _)| name)
                .collect(),
            Some(RuntimeView::NothingActive | RuntimeView::Unavailable { .. }) | None => {
                BTreeSet::new()
            }
        };
        Some(Self {
            down,
            back: detail.fallback,
        })
    }
}

/// Refuse a Plan its Promote would refuse for the age of its Release (D36),
/// so that nobody agrees to something that then does not happen.
pub fn no_downgrade(plan: &PlanView, allowed: bool) -> Result<()> {
    match plan.baseline {
        Some(baseline) if !allowed => Err(RuleError::Downgrade {
            baseline,
            requested: plan.release_sequence,
        }
        .into()),
        Some(_) | None => Ok(()),
    }
}

/// Refuse code a rollback left, unless somebody says that it comes back. The
/// server does not refuse a copy of a Revision, which says itself what it
/// brings back; here nobody was shown it.
fn no_return(plan: &PlanView, allowed: bool) -> Result<()> {
    if plan.rolled_back && !allowed {
        return Err(RuleError::RolledBack(plan.release_sequence).into());
    }
    Ok(())
}

/// The Revision a Prepare or a `deploy` takes: one a person named, taken as it
/// is, or the newest, which only a chain of this module chooses.
#[derive(Clone, Debug)]
pub struct Deployable(BoundRevision);
impl Deployable {
    pub fn named(revision: BoundRevision) -> Self {
        Self(revision)
    }

    async fn latest(link: &mut Link, installation: &BoundInstallation) -> Result<Self> {
        let lookup = Lookup::Revision {
            installation: InstallationSelector::Id(installation.id),
            revision: RevisionLookup::Newest,
        };
        let [found] = link.resolve([lookup]).await?;
        Ok(Self(references::revision(found)?))
    }

    pub fn revision(&self) -> &BoundRevision {
        &self.0
    }
}

/// The Revision a new version is made over, if it is of `release`: there is
/// nothing to make for a deploy of that alone.
fn standing_with(detail: &InstallationDetail, release: ReleaseId) -> Option<RevisionId> {
    let active = detail.summary.active.as_ref();
    let newest = detail.latest_revision.as_ref();
    let (revision, of) = active
        .map(|active| (active.selection.revision(), active.release))
        .or(newest.map(|newest| (newest.id, newest.release)))?;
    (of == release).then_some(revision)
}

/// Whether this Revision is installed or waits as the prepared version: a
/// deploy of it needs no copy.
pub fn stands(detail: &InstallationDetail, revision: RevisionId) -> bool {
    let active = detail.summary.active.as_ref();
    active.is_some_and(|active| active.selection.revision() == revision)
        || detail
            .summary
            .prepared
            .is_some_and(|prepared| prepared.revision() == revision)
}

/// Whether the Installation had this Revision as its installed or newest one
/// when it was read: a Plan of any other is of a Revision made since.
pub fn had(detail: &InstallationDetail, revision: RevisionId) -> bool {
    let active = detail.summary.active.as_ref();
    active.is_some_and(|active| active.selection.revision() == revision)
        || detail
            .latest_revision
            .as_ref()
            .is_some_and(|newest| newest.id == revision)
}

/// The prepared version that can be dropped: nobody switched to it, so its
/// Revision goes with it.
pub fn droppable(detail: &InstallationDetail) -> Result<(RevisionId, RevisionLabel)> {
    let Some(waits) = &detail.waiting else {
        return Err(WorkspaceError::Input(
            "nothing is prepared, so there is nothing to drop".into(),
        ));
    };
    if !waits.unswitched {
        return Err(WorkspaceError::Input(format!(
            "Revision {} is prepared and has run before, so it stays in the history; the next \
             deploy replaces the preparation",
            waits.revision_number
        )));
    }
    let label = RevisionLabel {
        number: waits.revision_number,
        release: waits.release,
        release_label: ReleaseLabel {
            sequence: waits.release_sequence,
            version: waits.release_version.clone(),
        },
    };
    Ok((waits.revision, label))
}

/// What a Promote of the Installation's prepared Plan does.
pub async fn plan(link: &mut Link, installation: InstallationId, plan: PlanId) -> Result<PlanView> {
    let (view, _) = link.ask(PlanShow { installation, plan }).await?;
    Ok(*view)
}

/// Asked once the Plan is prepared and checked and nothing runs differently
/// yet: go on to the Promote, or stop the chain with an error
/// (`NotConfirmed`). The Plan says what the Promote does to each service, and
/// the [`Standing`] what runs before it. The chain stops waiting for the answer when it is interrupted.
pub trait Consent: AsyncFnMut(&PlanView, &Standing) -> Result<()> {}
impl<F: AsyncFnMut(&PlanView, &Standing) -> Result<()>> Consent for F {}

fn prepare_request(
    installation: InstallationId,
    revision: RevisionId,
    (restart, allow_rolled_back): (&BTreeSet<LogicalName>, bool),
) -> OperationRequest {
    Prepare {
        installation,
        revision,
        strategy: Strategy::replace(restart.clone()),
        allow_rolled_back,
    }
    .into()
}

/// Render a Plan for a Revision and make it the prepared one.
pub async fn prepare(
    link: &mut Link,
    deployable: &Deployable,
    choices: (&BTreeSet<LogicalName>, bool),
    wait: bool,
) -> Result<OperationAnswer> {
    let revision = &deployable.0;
    let request = prepare_request(revision.installation, revision.id, choices);
    link.run(request, wait).await
}

/// Run the Release's checks against a Plan.
pub async fn check(
    link: &mut Link,
    installation: InstallationId,
    plan: PlanId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(Check { installation, plan }, wait).await
}

/// Activate a checked Plan.
pub async fn promote(
    link: &mut Link,
    installation: InstallationId,
    plan: PlanId,
    options: PromoteOptions,
    wait: bool,
) -> Result<OperationAnswer> {
    let request = Promote {
        installation,
        plan,
        allow_downgrade: options.allow_downgrade,
        restart: options.restart,
    };
    link.run(request, wait).await
}

/// The Revision a copy repeats, with the newest Revision number of its
/// Installation the caller saw: a Revision created since refuses the copy
/// (D29, D36).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyOf {
    pub revision: RevisionId,
    pub newest: RevisionNumber,
}
impl CopyOf {
    /// `source` as the next Revision after the ones `installation` was seen
    /// with.
    pub fn seen(installation: &BoundInstallation, source: &BoundRevision) -> Result<Self> {
        let newest = installation.newest_number.ok_or_else(|| {
            WorkspaceError::Transport(
                "the server found a Revision of an Installation without one".into(),
            )
        })?;
        Ok(Self {
            revision: source.id,
            newest,
        })
    }
    fn request(self, installation: InstallationId) -> RevisionCopy {
        RevisionCopy {
            installation,
            from: self.revision,
            newest: self.newest,
        }
    }
}

/// Start the active Plan again and wait for readiness.
pub async fn start(
    link: &mut Link,
    installation: InstallationId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(Start { installation }, wait).await
}

/// Stop every service; the Installation stays down after a reboot too.
pub async fn stop(
    link: &mut Link,
    installation: InstallationId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(Stop { installation }, wait).await
}

/// Stop and start the active Plan again and wait for readiness.
pub async fn restart(
    link: &mut Link,
    installation: InstallationId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(Restart { installation }, wait).await
}

/// What a chain ran, in order; it stops at the first step that does not
/// succeed, which is then also an error.
#[derive(Debug, Serialize)]
pub struct DeployView {
    pub installation: InstallationId,
    pub steps: Vec<OperationAnswer>,
    /// The Revision the chain made for itself is removed again.
    #[serde(skip)]
    withdrawn: bool,
}

/// Whether a chain ended before anything ran differently: a person said no or
/// interrupted it while none of its operations was sent or running, or the
/// server refused a step or ended it before it touched what runs.
fn nothing_of_it_ran(error: &WorkspaceError) -> bool {
    if let WorkspaceError::OperationFailed { operation, .. } = error {
        return operation.state.left_what_runs(operation.kind);
    }
    matches!(
        error,
        WorkspaceError::NotConfirmed(_)
            | WorkspaceError::Interrupted { .. }
            | WorkspaceError::NotAccepted { .. }
            | WorkspaceError::Rule(_)
    )
}

/// Whether the chain leaves its version prepared, for a person to check or
/// promote again: the server refused or ended a step after the Prepare. A
/// chain that a person ended leaves nothing.
fn stays_prepared(error: &WorkspaceError, steps: &[OperationAnswer]) -> bool {
    let prepared = steps.iter().any(|step| {
        matches!(
            step.operation.state,
            OperationState::Succeeded {
                result: OperationResult::Prepared(_)
            }
        )
    });
    prepared
        && nothing_of_it_ran(error)
        && matches!(
            error,
            WorkspaceError::OperationFailed { .. } | WorkspaceError::NotAccepted { .. }
        )
}

/// Prepare a Revision, check the Plan and, once `consent` agrees, promote
/// it; each step is waited for.
pub async fn deploy(
    link: &mut Link,
    deployable: &Deployable,
    options: PromoteOptions,
    consent: impl Consent,
) -> Result<DeployView> {
    let revision = &deployable.0;
    let mut view = DeployView {
        installation: revision.installation,
        steps: Vec::new(),
        withdrawn: false,
    };
    link.begin_chain(Chain::Deploy);
    let result = view.run(link, revision.id, options, consent).await;
    view.finish(link, Chain::Deploy, result).await
}

/// Publish the code of a directory as the first step of a chain, which
/// [`configure`] goes on with. What was built stays when the chain ends
/// before it.
pub async fn publish(
    link: &mut Link,
    then: Then,
    publication: Publication<'_>,
) -> Result<(ReleaseId, OperationAnswer)> {
    let chain = then.chain();
    link.begin_chain(chain);
    let publish = Publish {
        no_cache: false,
        wait: true,
    };
    let published = match releases::publish(link, publication, publish).await {
        Ok(answer) => into_outcome(link.target(), answer),
        Err(error) => Err(error),
    };
    let error = match published {
        Ok(answer) => match answer.operation.state {
            OperationState::Succeeded {
                result: OperationResult::Release(release),
            } => return Ok((release, answer)),
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Succeeded { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. } => {
                WorkspaceError::Transport("the publish answered without a Release".into())
            }
        },
        Err(error) => error,
    };
    link.end_chain();
    Err(stopped(
        chain,
        link.target(),
        Vec::new(),
        false,
        (error, None),
    ))
}

/// Make the Installation a chain deploys to, after its `steps`, and go on with
/// [`configure`]; the answer is the Installation with every step. It stays
/// when the chain ends before that.
pub async fn install(
    link: &mut Link,
    then: Then,
    mut steps: Vec<OperationAnswer>,
    (name, settings): (InstallationName, SettingsInput),
) -> Result<(InstallationId, Vec<OperationAnswer>)> {
    let chain = then.chain();
    // A publish began it.
    if steps.is_empty() {
        link.begin_chain(chain);
    }
    let made = match installations::create(link, name, settings, true).await {
        Ok(answer) => into_outcome(link.target(), answer),
        Err(error) => Err(error),
    };
    let error = match made {
        Ok(answer) => {
            if let Some(installation) = answer.installation_made() {
                steps.push(answer);
                return Ok((installation, steps));
            }
            WorkspaceError::Transport("the server made no Installation".into())
        }
        Err(error) => error,
    };
    link.end_chain();
    Err(stopped(chain, link.target(), steps, false, (error, None)))
}

/// A new Revision over the installed one: another Release, edited files,
/// other settings, or any of them together.
#[derive(Clone, Debug)]
pub struct NextRevision {
    /// The steps the chain made already: [`publish`], [`install`].
    pub before: Vec<OperationAnswer>,
    /// The one that runs afterwards, also when it is installed already;
    /// `None`: the one of the installed Revision.
    pub release: Option<ReleaseId>,
    /// The edits it takes along; `None` leaves the files
    /// to the server.
    pub files: Option<Carried>,
    pub settings: SettingsInput,
    pub then: Then,
    pub options: PromoteOptions,
}

/// What a chain does with the Revision it made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Deploy it, and the installed one when there was nothing to change.
    Deploy,
    /// Deploy it if there was something to change.
    DeployChange,
    /// Prepare it, for a `check` and a `promote` later; the installed one when
    /// there was nothing to change.
    Prepare { wait: bool },
    /// [`Then::Prepare`], if there was something to change.
    PrepareChange,
    /// Nothing is installed: the first deploy takes the values.
    Keep,
}
impl Then {
    /// After a change of the files or the settings alone: it is deployed,
    /// unless a person wants to `hold` it. An application that is stopped is
    /// started only when a person is asked (`asked`): a script that changes a
    /// port does not mean to start it.
    pub fn after_change(
        on: &InstallationOn,
        installation: &InstallationSummary,
        (hold, asked): (bool, bool),
    ) -> Result<Self> {
        if installation.active.is_none() {
            return Ok(Self::Keep);
        }
        if hold {
            return Ok(Self::PrepareChange);
        }
        if installation.run_intent == RunIntent::Stopped && !asked {
            return Err(WorkspaceError::WouldStart(Box::new(on.clone())));
        }
        Ok(Self::DeployChange)
    }

    fn chain(self) -> Chain {
        match self {
            Self::Deploy => Chain::Deploy,
            Self::DeployChange | Self::PrepareChange | Self::Keep => Chain::Configure,
            Self::Prepare { .. } => Chain::Prepare,
        }
    }
}

/// Whether a Plan replaces what runs with the code of an earlier commit: a job
/// of an old commit publishes it again under a new number. `came_before` is
/// what the repository of the Project says of two commits.
pub fn of_earlier_commit(
    plan: &PlanView,
    came_before: impl FnOnce(&GitCommit, &GitCommit) -> bool,
) -> bool {
    let old = plan.replaces.as_ref().map(|old| &old.source);
    match (&plan.source, old) {
        (SourceProvenance::Git { commit: new }, Some(SourceProvenance::Git { commit: old })) => {
            came_before(new, old)
        }
        _ => false,
    }
}

/// The error of a chain that `error` ended after `steps`, before
/// [`configure`] went on with them.
pub fn ended_early(
    link: &mut Link,
    then: Then,
    steps: Vec<OperationAnswer>,
    error: WorkspaceError,
) -> WorkspaceError {
    if steps.is_empty() {
        return error;
    }
    link.end_chain();
    let error = (error, None);
    stopped(then.chain(), link.target(), steps, false, error)
}

/// Make a Revision and go on with it as `next.then` says. When `consent`
/// declines, the command is interrupted instead of an answer, or the server
/// refuses the Revision before anything stopped, the Revision is removed
/// again: an unwanted change waits for nobody. The edits are still in `copy`.
pub async fn configure(
    link: &mut Link,
    (installation, copy): (&BoundInstallation, Option<&LocalCopy>),
    mut next: NextRevision,
    consent: impl Consent,
) -> Result<DeployView> {
    let chain = if next.files.is_some() && next.then.chain() == Chain::Configure {
        Chain::Apply
    } else {
        next.then.chain()
    };
    let mut view = DeployView {
        installation: installation.id,
        steps: std::mem::take(&mut next.before),
        withdrawn: false,
    };
    // Its first step began it.
    if view.steps.is_empty() {
        link.begin_chain(chain);
    }
    let result = view
        .make_and_run(link, (installation, copy), next, consent)
        .await;
    if result.is_ok()
        && let Some(copy) = copy
    {
        // What was an edit is installed now. The deploy stands whatever this
        // finds; the next command compares again.
        drop(config::refresh(link, copy).await);
    }
    view.finish(link, chain, result).await
}

/// Go back to an earlier Revision (D36): [`again`] with everything allowed
/// that going back means.
pub async fn rollback(
    link: &mut Link,
    installation: InstallationId,
    source: CopyOf,
    restart: BTreeSet<LogicalName>,
    consent: impl Consent,
) -> Result<DeployView> {
    let options = PromoteOptions {
        allow_downgrade: true,
        allow_rolled_back: true,
        restart,
    };
    let command = (Chain::Rollback, options);
    copied(link, (installation, source), command, consent).await
}

/// Deploy an earlier Revision again: it is copied as the Installation's newest
/// Revision and the copy is prepared, checked and promoted, so what runs
/// afterwards is the newest one. A copy of which nothing ran is removed again,
/// unless it stays prepared.
pub async fn again(
    link: &mut Link,
    installation: InstallationId,
    source: CopyOf,
    options: PromoteOptions,
    consent: impl Consent,
) -> Result<DeployView> {
    let command = (Chain::Deploy, options);
    copied(link, (installation, source), command, consent).await
}

/// Prepare an earlier Revision again, as a copy of it.
pub async fn prepare_again(
    link: &mut Link,
    installation: InstallationId,
    source: CopyOf,
    options: &PromoteOptions,
    wait: bool,
) -> Result<DeployView> {
    let mut view = DeployView {
        installation,
        steps: Vec::new(),
        withdrawn: false,
    };
    link.begin_chain(Chain::Prepare);
    let result = view.prepare_copy(link, source, (options, wait)).await;
    view.finish(link, Chain::Prepare, result).await
}

async fn copied(
    link: &mut Link,
    (installation, source): (InstallationId, CopyOf),
    (chain, options): (Chain, PromoteOptions),
    consent: impl Consent,
) -> Result<DeployView> {
    let mut view = DeployView {
        installation,
        steps: Vec::new(),
        withdrawn: false,
    };
    link.begin_chain(chain);
    let result = view.roll_back(link, source, options, consent).await;
    view.finish(link, chain, result).await
}

impl DeployView {
    /// What came of the change of the settings the chain began with.
    pub fn configured(&self) -> Option<&Configured> {
        self.steps.iter().find_map(|step| {
            if let OperationState::Succeeded {
                result: OperationResult::Configured(configured),
            } = &step.operation.state
            {
                Some(configured)
            } else {
                None
            }
        })
    }

    /// Whether the chain ended with a prepared version.
    pub fn prepared(&self) -> bool {
        let last = self.steps.last();
        last.is_some_and(|step| step.operation.kind == OperationKind::Prepare)
    }

    /// The Revision a rollback made, which runs once the chain succeeded.
    pub fn copied(&self) -> Option<&RevisionSummary> {
        self.steps.iter().find_map(|step| {
            if let Some(OperationDetail::RevisionCreated(entry)) = step.operation.detail.as_deref()
            {
                Some(&entry.revision)
            } else {
                None
            }
        })
    }

    /// A step that did not succeed is the chain's last step and its error.
    /// One that changed nothing that runs does not make its context the current
    /// one, also when its version stays prepared.
    async fn finish(self, link: &mut Link, chain: Chain, result: Result<()>) -> Result<Self> {
        link.end_chain();
        let Err(error) = result else {
            return Ok(self);
        };
        if let Some(last) = self.steps.last()
            && nothing_of_it_ran(&error)
        {
            link.left_nothing(last.operation.operation);
        }
        // After these the session still answers.
        let answered = matches!(
            &error,
            WorkspaceError::OperationFailed { .. }
                | WorkspaceError::NotAccepted { .. }
                | WorkspaceError::Rule(_)
        );
        let standing = if answered {
            Standing::of(link, self.installation).await
        } else {
            None
        };
        Err(stopped(
            chain,
            link.target(),
            self.steps,
            self.withdrawn,
            (error, standing),
        ))
    }

    /// One waited-for step; a step that does not succeed ends the chain.
    async fn step(
        &mut self,
        link: &mut Link,
        step: impl Into<Mutation<'_>>,
    ) -> Result<&OperationAnswer> {
        let answer = link.run(step, true).await?;
        let answer = into_outcome(link.target(), answer)?;
        self.steps.push(answer);
        self.steps
            .last()
            .ok_or_else(|| WorkspaceError::Transport("a step left no answer".into()))
    }

    /// Copy the Revision, then deploy the copy.
    async fn roll_back(
        &mut self,
        link: &mut Link,
        source: CopyOf,
        options: PromoteOptions,
        consent: impl Consent,
    ) -> Result<()> {
        let revision = self.copy(link, source).await?;
        let run = self.run(link, revision, options, consent).await;
        self.unless_it_ran(link, revision, run).await
    }

    async fn prepare_copy(
        &mut self,
        link: &mut Link,
        source: CopyOf,
        (options, wait): (&PromoteOptions, bool),
    ) -> Result<()> {
        let revision = self.copy(link, source).await?;
        let run = self.only_prepare(link, revision, options, wait).await;
        self.unless_it_ran(link, revision, run).await
    }

    async fn copy(&mut self, link: &mut Link, source: CopyOf) -> Result<RevisionId> {
        let copy = source.request(self.installation);
        let copied = self.step(link, copy).await?;
        let OperationState::Succeeded {
            result: OperationResult::Revision(revision),
        } = copied.operation.state
        else {
            return Err(WorkspaceError::Transport(
                "the copy answered without a Revision".into(),
            ));
        };
        Ok(revision)
    }

    /// The Revision `next` is about and whether it was made for it; `None` when
    /// it is only about a change and there was none.
    async fn made_or_standing(
        &mut self,
        link: &mut Link,
        (installation, copy): (&BoundInstallation, Option<&LocalCopy>),
        next: &NextRevision,
    ) -> Result<Option<(RevisionId, bool)>> {
        let unchanged = next.files.is_none() && next.settings.is_empty();
        let stands = async |link: &mut Link, release| {
            let detail = settings::of(link, installation.id).await?;
            Ok::<_, WorkspaceError>(standing_with(&detail, release))
        };
        // Looked for now: somebody may have switched to another Release since
        // the command began.
        if unchanged && let Some(release) = next.release {
            if let Some(revision) = stands(link, release).await? {
                return Ok(Some((revision, false)));
            }
        } else if unchanged {
            return self.standing(link, installation, next.then).await;
        }
        if let Some(made) = self.make(link, copy, next).await? {
            return Ok(Some((made, true)));
        }
        let Some(release) = next.release else {
            return self.standing(link, installation, next.then).await;
        };
        match stands(link, release).await? {
            Some(revision) => Ok(Some((revision, false))),
            None => Err(WorkspaceError::Input(format!(
                "somebody switched {} to another Release meanwhile; run the command again",
                installation.name
            ))),
        }
    }

    /// The installed Revision, for a command that names no Release and
    /// changes nothing.
    async fn standing(
        &self,
        link: &mut Link,
        installation: &BoundInstallation,
        then: Then,
    ) -> Result<Option<(RevisionId, bool)>> {
        if matches!(then, Then::DeployChange | Then::PrepareChange | Then::Keep) {
            return Ok(None);
        }
        let summary = settings::of(link, installation.id).await?.summary;
        let revision = match summary.active {
            Some(active) => active.selection.revision(),
            // Where nothing can be deployed, the error says so.
            None => Deployable::latest(link, installation).await?.0.id,
        };
        Ok(Some((revision, false)))
    }

    /// Make the Revision `next` says; the answer is its ID, or `None` when
    /// there was nothing to change.
    async fn make(
        &mut self,
        link: &mut Link,
        copy: Option<&LocalCopy>,
        next: &NextRevision,
    ) -> Result<Option<RevisionId>> {
        let installation = self.installation;
        let allow_rolled_back = next.options.allow_rolled_back;
        let made = if let (Some(files), Some(copy)) = (&next.files, copy) {
            let encoded = files
                .set
                .encode()
                .map_err(|error| WorkspaceError::Input(error.to_string()))?;
            // Swept by a later command when this one is killed: it holds
            // secrets.
            let staging = copy.of(installation)?.staging()?;
            let upload = staging.file(&encoded)?;
            let release = next.release.or(files.release);
            let release = release
                .ok_or_else(|| WorkspaceError::Input("the first version needs a Release".into()))?;
            let request = RevisionCreate {
                installation,
                release,
                configs: Payload::of(&encoded)?,
                input: next.settings.clone(),
                base: files.base,
                allow_stale: false,
                allow_rolled_back,
            };
            let mutation = Mutation {
                request: request.into(),
                upload: Some(upload.path()),
            };
            self.step(link, mutation).await?
        } else {
            let request = InstallationConfigure {
                installation,
                release: next.release,
                settings: next.settings.clone(),
                allow_rolled_back,
            };
            self.step(link, request).await?
        };
        match &made.operation.state {
            OperationState::Succeeded {
                result: OperationResult::Revision(revision),
            } => Ok(Some(*revision)),
            OperationState::Succeeded {
                result: OperationResult::Configured(configured),
            } => Ok(configured.revision),
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Succeeded { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. } => Err(WorkspaceError::Transport(
                "the change answered without its result".into(),
            )),
        }
    }

    async fn make_and_run(
        &mut self,
        link: &mut Link,
        (installation, copy): (&BoundInstallation, Option<&LocalCopy>),
        next: NextRevision,
        consent: impl Consent,
    ) -> Result<()> {
        let found = self.made_or_standing(link, (installation, copy), &next);
        let Some((revision, made)) = found.await? else {
            return Ok(());
        };
        if next.then == Then::Keep {
            return Ok(());
        }
        let run = match next.then {
            Then::Prepare { wait } => self.only_prepare(link, revision, &next.options, wait).await,
            Then::PrepareChange => self.only_prepare(link, revision, &next.options, true).await,
            Then::Deploy | Then::DeployChange | Then::Keep => {
                self.run(link, revision, next.options, consent).await
            }
        };
        if !made {
            return run;
        }
        self.unless_it_ran(link, revision, run).await
    }

    async fn only_prepare(
        &mut self,
        link: &mut Link,
        revision: RevisionId,
        options: &PromoteOptions,
        wait: bool,
    ) -> Result<()> {
        let choices = (&options.restart, options.allow_rolled_back);
        let request = prepare_request(self.installation, revision, choices);
        if wait {
            self.step(link, request).await?;
        } else {
            let sent = link.run(request, false).await?;
            self.steps.push(sent);
        }
        Ok(())
    }

    /// Remove the Revision the chain made when nothing of it ran and it does
    /// not wait as the prepared version ([`stays_prepared`]). The removal is none of
    /// its reported steps. One that fails is the error of a chain that was
    /// declined or interrupted; a refusal stays the chain's error, and the
    /// Revision stays.
    async fn unless_it_ran(
        &mut self,
        link: &mut Link,
        revision: RevisionId,
        run: Result<()>,
    ) -> Result<()> {
        let Err(error) = &run else { return run };
        if !nothing_of_it_ran(error) || stays_prepared(error, &self.steps) {
            return run;
        }
        let request = RevisionRemove {
            installation: self.installation,
            revision,
            prepared: true,
            unswitched: false,
        };
        // An interrupt that ended the chain does not end its cleanup.
        let interrupt = link.interrupt.clone();
        if interrupt.raised() {
            link.interrupt = Interrupt::default();
        }
        let removed = match link.run(request, true).await {
            Ok(answer) => into_outcome(link.target(), answer),
            Err(error) => Err(error),
        };
        link.interrupt = interrupt;
        self.withdrawn = removed.is_ok();
        match (removed, error) {
            (Err(failed), WorkspaceError::NotConfirmed(_) | WorkspaceError::Interrupted { .. }) => {
                Err(failed)
            }
            (Ok(_) | Err(_), _) => run,
        }
    }

    async fn run(
        &mut self,
        link: &mut Link,
        revision: RevisionId,
        options: PromoteOptions,
        mut consent: impl Consent,
    ) -> Result<()> {
        let installation = self.installation;
        let request = prepare_request(
            installation,
            revision,
            (&options.restart, options.allow_rolled_back),
        );
        let prepared = self.step(link, request).await?;
        let Some(OperationDetail::Prepared(plan)) = prepared.operation.detail.as_deref() else {
            return Err(WorkspaceError::Transport(
                "Prepare answered without a Plan".into(),
            ));
        };
        let plan = plan.clone();
        no_downgrade(&plan, options.allow_downgrade)?;
        no_return(&plan, options.allow_rolled_back)?;
        let check = Check {
            installation,
            plan: plan.plan,
        };
        self.step(link, check).await?;
        let standing = Standing::before(link, installation, &plan).await;
        // Nothing runs differently yet, and the Plan says what will.
        link.interrupt
            .or(consent(&plan, &standing))
            .await
            .unwrap_or_else(|| Err(link.interrupted()))?;
        let promote = Promote {
            installation,
            plan: plan.plan,
            allow_downgrade: options.allow_downgrade,
            restart: options.restart,
        };
        self.step(link, promote).await?;
        Ok(())
    }
}

/// Bounded logs of the active Plan.
#[derive(Debug, Serialize)]
pub struct LogsView {
    pub installation: InstallationId,
    pub plan: PlanId,
    /// Older lines were dropped to keep the newest 1 MiB.
    pub truncated: bool,
    /// Where the read ended: what the next read of `logs --follow` names.
    pub cursor: Option<LogCursor>,
    /// Lines since the cursor given may be missing.
    pub lost: bool,
    pub text: String,
}

/// What a log read selects: the services (none: every service), the
/// newest lines of a first read, and the filter.
#[derive(Clone, Debug)]
pub struct LogSelection {
    pub services: BTreeSet<LogicalName>,
    pub lines: LogLines,
    pub filter: LogFilter,
}

/// The newest `lines` the selection names, or with `after` every line
/// since that cursor of an earlier read (D21); the server's backend
/// selects them.
pub async fn logs(
    link: &mut Link,
    installation: InstallationId,
    selection: &LogSelection,
    after: Option<LogCursor>,
) -> Result<LogsView> {
    let query = InstallationLogs {
        installation,
        services: selection.services.clone(),
        lines: selection.lines,
        filter: selection.filter.clone(),
        after,
    };
    let (download, bytes): (LogsDownload, _) = link.ask(query).await?;
    Ok(LogsView {
        installation: download.installation,
        plan: download.plan,
        truncated: download.truncated,
        cursor: download.cursor,
        lost: download.lost,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    })
}
