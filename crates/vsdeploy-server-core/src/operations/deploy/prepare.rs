//! Prepare and Check: a new Plan of a Revision, and the checks of the prepared Plan.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{checks, installations, plans},
};
use std::collections::BTreeMap;
use vsdeploy_backend::{BackendError, CheckProgress, CheckRequest, PlanInput, VolumeRef};
use vsdeploy_domain::{
    NetworkId, NetworkName, PlanId, ProjectId, RuleError,
    attachment::{Attachment, attachments},
    check::{Check, CheckName, CheckRun},
    id::CheckId,
    installation::{Installation, Preparation},
    operation::{
        CheckOutcome, CheckPhase, PreparePhase, Prepared,
        command::{Check as CheckCommand, Prepare},
    },
    plan::{NewPlan, Plan, PublishedPort, ServicePlan, published_ports},
    release::Release,
    revision::Revision,
};

use super::{
    Context, active_plan, context, deploy, gone, plan_of, promote::host_has_room, volumes,
};
use crate::operations::{configs::Files, sharing};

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
    let by = steps.operation();
    let prepared = Prepared {
        plan: plan.id(),
        created: created.iter().map(|(name, _)| name.clone()).collect(),
    };
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        // Another Installation may have been prepared since the first look,
        // or a network removed; an equal name made again is another network.
        if sharing::check(tx, id, settings, definition)?? != networks {
            return Err(StepError::Refused(NETWORK_REPLACED.to_owned()));
        }
        admit(command, &revision, &release, &mut current)?;
        for (name, native) in created {
            current.record_resource_created(&name, native, by)?;
        }
        plans::insert(tx, project, &plan)?;
        let preparation = Preparation {
            plan: &plan,
            revision: &revision,
        };
        current.prepare(preparation, by)?;
        installations::update(tx, &current)?;
        Ok(prepared)
    })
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
) -> Result<
    Vec<(
        vsdeploy_domain::LogicalName,
        vsdeploy_domain::resource::NativeIdentity,
    )>,
    StepError,
> {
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
