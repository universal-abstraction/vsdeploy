//! Prepare and Check: a new Plan of a Revision, and the checks of the prepared Plan.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{checks, installations, plans},
};
use vsdeploy_backend::{PlanInput, VolumeRef};
use vsdeploy_domain::{
    InstallationId, PlanId, RuleError,
    check::Check,
    id::CheckId,
    installation::{Installation, Preparation},
    operation::{
        CheckOutcome, CheckPhase, PreparePhase, Prepared, Scope,
        command::{Check as CheckCommand, Prepare},
    },
    plan::{NewPlan, Plan, ServicePlan, published_ports},
    release::Release,
    revision::Revision,
};

use super::{Context, active_plan, backend, context, deploy, gone, missing, plan_of, volumes};
use crate::operations::configs::Files;

pub(in crate::operations) fn prepare(
    command: &Prepare,
    scope: Scope,
    mut steps: Steps<'_, '_, Prepare>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = command.installation;
    let (context, active, taken) = steps.read(|db| {
        let context = context(db, id, command.revision)?;
        let active = match &context {
            Ok(found) => active_plan(db, &found.installation)?,
            Err(_) => None,
        };
        Ok((context, active, plans::bindings_of_others(db, id)?))
    })?;
    let Context {
        installation,
        revision,
        release,
    } = context?;
    installation.ensure_active()?;
    let published = published_ports(&revision, &release);
    refuse_taken(&taken, &published)?;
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
            published: &published,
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
        for (name, native) in created {
            current.record_resource_created(&name, native, by)?;
        }
        plans::insert(tx, scope.project_id(), &plan)?;
        let preparation = Preparation {
            plan: &plan,
            revision: &revision,
        };
        current.prepare(preparation, by)?;
        installations::update(tx, &current)?;
        Ok(prepared)
    })
}

/// A host binding the active or prepared Plan of another Installation of
/// the Store publishes is refused.
fn refuse_taken(
    taken: &[(InstallationId, vsdeploy_domain::settings::HostBinding)],
    published: &[vsdeploy_domain::plan::PublishedPort],
) -> Result<(), StepError> {
    match taken
        .iter()
        .find(|(_, binding)| published.iter().any(|p| p.binding == *binding))
    {
        Some((by, binding)) => Err(RuleError::PortTaken {
            binding: *binding,
            by: Some(*by),
        }
        .into()),
        None => Ok(()),
    }
}

struct Rendering<'a> {
    command: &'a Prepare,
    installation: &'a Installation,
    revision: &'a Revision,
    release: &'a Release,
    files: &'a Files,
    published: &'a [vsdeploy_domain::plan::PublishedPort],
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
        scratch: &scratch,
    };
    let rendered = deploy
        .plans
        .render(&input, ports.work)
        .map_err(|error| backend(error, None))?;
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
        let native = deploy
            .resources
            .create(id, volume, ports.work)
            .map_err(|error| backend(error, None))?;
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
    let (plan, context) = steps.read(|db| {
        let plan = plan_of(db, id, command.plan)?;
        let context = match &plan {
            Ok(plan) => context(db, id, plan.revision_id())?,
            Err(_) => Err(missing("the Plan")),
        };
        Ok((plan, context))
    })?;
    let (plan, context) = (plan?, context?);
    if context.installation.prepared().map(|s| s.plan()) != Some(plan.id()) {
        return Err(RuleError::NotPrepared(plan.id()).into());
    }
    steps.enter(CheckPhase::RunningChecks)?;
    let cancel = steps.cancel_requested()?;
    let volumes = volumes(&context.installation, &context.revision);
    deploy
        .resources
        .verify(id, &volumes, ports.work)
        .map_err(|error| backend(error, cancel))?;
    let files = Files::load(steps.root(), steps.key(), &context.revision)?;
    let result = deploy
        .plans
        .check(&plan, &files.refs(), ports.work)
        .map_err(|error| backend(error, cancel))?;
    let check_id = CheckId::from_operation(steps.operation());
    let now = steps.now();
    steps.record(|tx| {
        let current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let check = Check::new(check_id, &current, &plan, result, now)?;
        checks::insert(tx, &check)?;
        Ok(CheckOutcome {
            check: check_id,
            passed: check.passed(),
        })
    })
}
