//! Prepare and Check: a new Plan of a Revision, and the checks of the prepared Plan.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{StoreError, Tx, checks, installations, operations, plans, revisions},
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use vsdeploy_backend::{BackendError, CheckProgress, CheckRequest, PlanInput, VolumeRef};
use vsdeploy_domain::{
    InstallationId, LogicalName, NetworkId, NetworkName, OperationId, PlanId, ProjectId,
    RevisionId, RuleError,
    attachment::{Attachment, attachments},
    check::{Check, CheckName, CheckRun},
    id::CheckId,
    installation::{Installation, Preparation},
    operation::{
        CheckOutcome, CheckPhase, PreparePhase, Prepared, RemovedRevision,
        command::{Check as CheckCommand, Prepare},
    },
    plan::{NewPlan, Plan, PublishedPort, ServicePlan, published_ports},
    release::Release,
    resource::NativeIdentity,
    revision::Revision,
};

use super::{
    Context, active_plan, context, deploy, gone, plan_of, promote::host_has_room, volumes,
};
use crate::operations::{
    configs::{Files, keyed_names},
    installation::{forget_revision, retain_payloads},
    sharing,
};

pub(in crate::operations) fn prepare(
    command: &Prepare,
    project: ProjectId,
    mut steps: Steps<'_, '_, Prepare>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = command.installation;
    let (found, active) = steps.read(|db| {
        let found = context(db, id, command.revision)?;
        let active = found.as_ref().ok().map(|found| &found.installation);
        let active = active.map_or(Ok(None), |installation| active_plan(db, installation))?;
        Ok((found, active))
    })?;
    let Context {
        installation,
        revision,
        release,
    } = found?;
    installation.ensure_active()?;
    admit(command, &revision, &release, &mut installation.clone())?;
    let (settings, definition) = (revision.settings(), release.definition());
    let networks = steps.read(|db| sharing::check(db, id, settings, definition))??;
    let attachments = attachments(&settings.membership(definition).networks, &networks)?;
    steps.enter(PreparePhase::Rendering)?;
    let files = Files::load(steps.root(), steps.key(), &revision)?;
    let plan = render(
        &steps,
        deploy,
        &Rendering {
            command,
            revision: &revision,
            release: &release,
            files: &files,
            installation: &installation,
            published: &published_ports(&revision, &release),
            networks: &networks,
            attachments: &attachments,
            active: active.as_ref(),
        },
        ports,
    )?;
    let created = create_resources(&mut steps, deploy, &installation, &revision, ports)?;
    let waited = steps.read(|db| waited(db, &installation, revision.id()))?;
    let settling = Settling {
        command,
        project,
        plan: &plan,
        revision: &revision,
        release: &release,
        networks: &networks,
        created,
        waited,
        by: steps.operation(),
    };
    settling.finish(steps, deploy, ports)
}

/// A Plan that is rendered and whose volumes exist: what is left to write.
struct Settling<'a> {
    command: &'a Prepare,
    project: ProjectId,
    plan: &'a Plan,
    revision: &'a Revision,
    release: &'a Release,
    networks: &'a BTreeMap<NetworkName, NetworkId>,
    created: Vec<(LogicalName, NativeIdentity)>,
    /// The Revision that waited and goes ([`waited`]).
    waited: Option<RevisionId>,
    by: OperationId,
}
impl Settling<'_> {
    /// Write the Plan with its outcome. When another version waited, its files
    /// go in between, while the Installation is still busy: nobody else
    /// stores files then that no Revision has yet.
    fn finish(
        self,
        mut steps: Steps<'_, '_, Prepare>,
        deploy: Deploy<'_>,
        ports: &mut Ports<'_>,
    ) -> Result<(), StepError> {
        let mut prepared = Prepared {
            plan: self.plan.id(),
            created: self.created.iter().map(|(name, _)| name.clone()).collect(),
            displaced: None,
        };
        let Some(waited) = self.waited else {
            return steps.record(|tx| self.store(tx).map(|_| prepared));
        };
        steps.progress(|tx| {
            prepared.displaced = self.store(tx)?;
            Ok(())
        })?;
        // The log says it also when the worker is stopped before the result.
        if let Some(number) = prepared.displaced.as_ref().and_then(|gone| gone.number) {
            ports.work.note(&format!(
                "Revision {number}, which was prepared and never started, was removed"
            ));
        }
        let id = self.command.installation;
        let configs = forget_files(&steps, deploy, (id, waited), ports);
        if let Some(displaced) = &mut prepared.displaced {
            displaced.configs = configs;
        }
        steps.record(|_| Ok(prepared))
    }

    /// Make the Plan the prepared one, in one transaction with the removal of
    /// the version that waited.
    fn store(&self, tx: &mut Tx<'_>) -> Result<Option<RemovedRevision>, StepError> {
        let id = self.command.installation;
        let (settings, definition) = (self.revision.settings(), self.release.definition());
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        // Another Installation may have been prepared since the first look,
        // or a network removed; an equal name made again is another network.
        if sharing::check(tx, id, settings, definition)?? != *self.networks {
            return Err(StepError::Refused(NETWORK_REPLACED.to_owned()));
        }
        admit(self.command, self.revision, self.release, &mut current)?;
        for (name, native) in &self.created {
            current.record_resource_created(name, native.clone(), self.by)?;
        }
        plans::insert(tx, self.project, self.plan)?;
        let preparation = Preparation {
            plan: self.plan,
            revision: self.revision,
        };
        current.prepare(preparation, self.by)?;
        installations::update(tx, &current)?;
        self.waited
            .map(|waited| forget_revision(tx, self.project, &mut current, (waited, false), self.by))
            .transpose()
    }
}

/// The prepared version that goes when `next` takes its place: one that
/// nobody ever switched to (D66).
fn waited(
    db: &Connection,
    installation: &Installation,
    next: RevisionId,
) -> Result<Option<RevisionId>, StoreError> {
    match installation.displaced_by(next) {
        Some(waited) if !operations::has_run(db, installation.id(), waited)? => Ok(Some(waited)),
        Some(_) | None => Ok(None),
    }
}

/// Remove the files only the displaced Revision used, while the Installation
/// is still busy. The new version is prepared, so what fails here is only
/// noted: the next removal of a Revision finishes it.
fn forget_files(
    steps: &Steps<'_, '_, Prepare>,
    deploy: Deploy<'_>,
    (id, waited): (InstallationId, RevisionId),
    ports: &mut Ports<'_>,
) -> u32 {
    let mut configs = 0;
    let mut forget = || -> Result<(), StepError> {
        let mut remaining = steps.read(|db| revisions::of_installation(db, id))?;
        remaining.retain(|revision| revision.id() != waited);
        let mounted = keyed_names(steps.root(), steps.key(), &remaining)?;
        configs = retain_payloads(steps.root(), id, &remaining, ports.work)?;
        deploy.lifecycle.retain_configs(id, &mounted, ports.work)?;
        Ok(())
    };
    if let Err(error) = forget() {
        ports.work.note(&format!(
            "not all files of the version that waited were removed: {error}"
        ));
    }
    crate::operations::count(configs)
}

/// Refuse code a rollback left, unless the command allows it. The copy a
/// rollback made says itself which code it brings back.
fn admit(
    command: &Prepare,
    revision: &Revision,
    release: &Release,
    installation: &mut Installation,
) -> Result<(), RuleError> {
    if revision.copied_from().is_some() {
        return Ok(());
    }
    installation.admit(release, command.allow_rolled_back)
}

const NETWORK_REPLACED: &str = "a network of the settings was replaced meanwhile; prepare again";

struct Rendering<'a> {
    command: &'a Prepare,
    installation: &'a Installation,
    revision: &'a Revision,
    release: &'a Release,
    files: &'a Files,
    published: &'a [PublishedPort],
    networks: &'a BTreeMap<NetworkName, NetworkId>,
    attachments: &'a [Attachment],
    /// The Plan active now: the new one records what its Promote does to
    /// each service after it, and is refused without the consent that needs
    /// (D23, D37).
    active: Option<&'a Plan>,
}

fn render(
    steps: &Steps<'_, '_, Prepare>,
    deploy: Deploy<'_>,
    rendering: &Rendering<'_>,
    ports: &mut Ports<'_>,
) -> Result<Plan, StepError> {
    let scratch = steps.workspace().join("render");
    std::fs::create_dir_all(&scratch)
        .map_err(|error| StepError::Failed(format!("cannot prepare the workspace: {error}")))?;
    let configs = rendering.files.keyed();
    let input = PlanInput {
        installation: rendering.installation.id(),
        instance: vsdeploy_domain::InstanceIndex::FIRST,
        definition: rendering.release.definition(),
        artifacts: rendering.release.artifacts(),
        configs: &configs,
        volumes: rendering.revision.bindings(),
        published: rendering.published,
        networks: rendering.attachments,
        scratch: &scratch,
    };
    let rendered = deploy.plans.render(&input, ports.work)?;
    let declared = rendering.release.definition().sections().services();
    let services = rendered
        .services
        .into_iter()
        .filter_map(|(name, parts)| {
            let plan = ServicePlan::new(declared.get(&name)?, parts);
            Some((name, plan))
        })
        .collect();
    let new = NewPlan {
        id: PlanId::generate(),
        strategy: rendering.command.strategy.clone(),
        services,
        networks: rendering.networks.clone(),
        backend: rendered.backend,
        created_at: steps.now(),
        created_by: steps.operation(),
    };
    Ok(Plan::new(
        new,
        rendering.revision,
        rendering.release,
        rendering.active,
    )?)
}

/// Record the intent, then create each volume the Revision binds that does
/// not exist yet (invariant 6); the caller records them as created.
fn create_resources(
    steps: &mut Steps<'_, '_, Prepare>,
    deploy: Deploy<'_>,
    installation: &Installation,
    revision: &Revision,
    ports: &mut Ports<'_>,
) -> Result<Vec<(LogicalName, NativeIdentity)>, StepError> {
    let pending: Vec<_> = volumes(installation, revision)
        .into_iter()
        .filter(|volume| volume.native.is_none())
        .map(|volume| (volume.resource, volume.name.clone()))
        .collect();
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let id = installation.id();
    let by = steps.operation();
    steps.enter_with(PreparePhase::CreatingResources, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        for (_, name) in &pending {
            current.begin_resource_creation(name, by)?;
        }
        installations::update(tx, &current)?;
        Ok(())
    })?;
    let mut created = Vec::new();
    for (resource, name) in pending {
        let volume = VolumeRef {
            resource,
            name: &name,
            native: None,
        };
        let native = deploy.resources.create(id, volume, ports.work)?;
        created.push((name, native));
    }
    Ok(created)
}

pub(in crate::operations) fn check(
    command: &CheckCommand,
    mut steps: Steps<'_, '_, CheckCommand>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = command.installation;
    let (plan, context, runs) = steps.read(|db| {
        let plan = match plan_of(db, id, command.plan)? {
            Ok(plan) => plan,
            Err(error) => return Ok(Err(error)),
        };
        let context = match context(db, id, plan.revision_id())? {
            Ok(context) => context,
            Err(error) => return Ok(Err(error)),
        };
        let runs = active_plan(db, &context.installation)?;
        Ok(Ok((plan, context, runs)))
    })??;
    if context.installation.prepared().map(|s| s.plan()) != Some(plan.id()) {
        return Err(RuleError::NotPrepared(plan.id()).into());
    }
    host_has_room(deploy.lifecycle, (&plan, runs.as_ref()), ports.work)?;
    steps.enter(CheckPhase::RunningChecks)?;
    let volumes = volumes(&context.installation, &context.revision);
    deploy.resources.verify(id, &volumes, ports.work)?;
    let files = Files::load(steps.root(), steps.key(), &context.revision)?;
    let request = CheckRequest {
        operation: steps.operation(),
        plan: &plan,
        configs: &files.refs(),
    };
    let mut progress = Progress {
        steps: &mut steps,
        stopped: None,
    };
    let checked = deploy.plans.check(&request, ports.work, &mut progress);
    if let Some(stopped) = progress.stopped.take() {
        return Err(stopped);
    }
    let result = checked?;
    let check_id = CheckId::from_operation(steps.operation());
    let operation = steps.operation();
    let now = steps.now();
    steps.record(|tx| {
        let current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let check = Check::new(check_id, &current, &plan, result, now)?;
        checks::insert(tx, &check)?;
        checks::forget_runs(tx, operation)?;
        Ok(CheckOutcome {
            check: check_id,
            passed: check.passed(),
        })
    })
}

/// Records a Check as it runs (D40): the phase names the check that runs,
/// and each run is written when it ends. A step that cannot be written (a
/// cancel, a Store error) stops the backend and is the operation's error.
struct Progress<'s, 'p, 'a> {
    steps: &'s mut Steps<'p, 'a, CheckCommand>,
    stopped: Option<StepError>,
}
impl Progress<'_, '_, '_> {
    fn stop(&mut self, error: StepError) -> BackendError {
        let cancelled = matches!(error, StepError::Cancelled);
        self.stopped = Some(error);
        if cancelled {
            BackendError::Cancelled
        } else {
            BackendError::failed("recording the check")
        }
    }
}
impl CheckProgress for Progress<'_, '_, '_> {
    fn starting(&mut self, index: u16, total: u16, name: CheckName) -> Result<(), BackendError> {
        self.steps
            .enter(CheckPhase::RunningCheck { index, total, name })
            .map_err(|error| self.stop(error))
    }
    fn finished(&mut self, index: u16, run: &CheckRun) -> Result<(), BackendError> {
        let operation = self.steps.operation();
        self.steps
            .progress(|tx| Ok(checks::record_run(tx, operation, index, run)?))
            .map_err(|error| self.stop(error))
    }
}
