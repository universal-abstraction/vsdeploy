//! Promote with the replace strategy (D23): stop what the Plan's effects say
//! (D37), start the new Plan, wait until it is ready.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{checks, installations, releases},
};
use vsdeploy_domain::{
    InstallationId, Reason, RuleError,
    check::Check,
    installation::{Promotion, Selection},
    operation::{Phase, PromotePhase, Promoted, command::Promote},
    plan::Plan,
};

use super::{Context, active_plan, backend, context, deploy, gone, plan_of, volumes};
use crate::operations::configs::Files;

/// Everything a Promote reads before it begins, with what its command
/// allows.
struct Promoting {
    context: Context,
    plan: Plan,
    checks: Vec<Check>,
    old: Option<Plan>,
    allow_downgrade: bool,
}

fn promoting(steps: &Steps<'_, '_, Promote>, command: &Promote) -> Result<Promoting, StepError> {
    let id = command.installation;
    steps.read(|db| {
        let plan = match plan_of(db, id, command.plan)? {
            Ok(plan) => plan,
            Err(error) => return Ok(Err(error)),
        };
        let context = match context(db, id, plan.revision_id())? {
            Ok(context) => context,
            Err(error) => return Ok(Err(error)),
        };
        let old = active_plan(db, &context.installation)?;
        let checks = checks::of_plan(db, plan.id())?;
        Ok(Ok(Promoting {
            context,
            plan,
            checks,
            old,
            allow_downgrade: command.allow_downgrade,
        }))
    })?
}

pub(in crate::operations) fn promote(
    command: &Promote,
    mut steps: Steps<'_, '_, Promote>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let promoting = promoting(&steps, command)?;
    if promoting.plan.strategy().restart() != &command.restart {
        return Err(RuleError::StrategyMismatch(promoting.plan.id()).into());
    }
    let id = command.installation;
    let volumes = volumes(&promoting.context.installation, &promoting.context.revision);
    deploy
        .resources
        .verify(id, &volumes, ports.work)
        .map_err(|error| backend(error, None))?;
    let by = steps.operation();
    steps.enter_with(PromotePhase::StoppingApplication, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let promotion = Promotion {
            checks: &promoting.checks,
            plan: &promoting.plan,
            revision: &promoting.context.revision,
            release: &promoting.context.release,
            allow_downgrade: promoting.allow_downgrade,
        };
        current.begin_promotion(promotion, by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    if let Err(error) = replace(&mut steps, deploy, &promoting, ports) {
        explain(&mut steps, id, &error);
        return Err(error);
    }
    let promoted = Promoted {
        selection: Selection::new(promoting.context.revision.id(), promoting.plan.id()),
        effects: promoting.plan.effects().clone(),
    };
    let now = steps.now();
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.complete_promotion(&promoting.context.release, promoting.allow_downgrade, by)?;
        installations::update(tx, &current)?;
        releases::record_start(tx, &promoting.context.release, now, by)?;
        Ok(promoted)
    })
}

/// The replace strategy after its first phase: autostart off, the services
/// the Plan's effects stop are stopped ([`Plan::stopped`], D23), the new
/// selection becomes active, every service of it starts (the kept ones keep
/// running) and must become ready, autostart on.
fn replace(
    steps: &mut Steps<'_, '_, Promote>,
    deploy: Deploy<'_>,
    promoting: &Promoting,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = promoting.plan.installation_id();
    let instance = promoting.plan.instance();
    let cancel = steps.cancel_requested()?;
    let lifecycle = deploy.lifecycle;
    lifecycle
        .autostart(id, instance, false, ports.work)
        .map_err(|error| backend(error, cancel))?;
    let stopped = promoting.plan.stopped();
    let names: Vec<&str> = stopped
        .iter()
        .map(vsdeploy_domain::LogicalName::as_str)
        .collect();
    ports.work.note(&format!(
        "stopping {}",
        if names.is_empty() {
            "no service".to_owned()
        } else {
            names.join(", ")
        }
    ));
    if let Some(old) = &promoting.old {
        lifecycle
            .stop(old, &stopped, ports.work)
            .map_err(|error| backend(error, cancel))?;
    }
    let by = steps.operation();
    let release = &promoting.context.release;
    steps.enter_with(PromotePhase::StartingApplication, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.switch_promotion(release, promoting.allow_downgrade, by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    let files = Files::load(steps.root(), steps.key(), &promoting.context.revision)?;
    lifecycle
        .start(&promoting.plan, &files.refs(), ports.work)
        .map_err(|error| backend(error, None))?;
    steps.enter(PromotePhase::WaitingForReadiness)?;
    lifecycle
        .ready(&promoting.plan, ports.work)
        .map_err(|error| backend(error, None))?;
    lifecycle
        .autostart(id, instance, true, ports.work)
        .map_err(|error| backend(error, None))?;
    Ok(())
}

/// Leave why a Promote stopped in its attention; the phase is the one it was in.
fn explain(steps: &mut Steps<'_, '_, Promote>, id: InstallationId, error: &StepError) {
    let by = steps.operation();
    let reason = Reason::lossy(&error.to_string());
    let phase = steps
        .phase()
        .ok()
        .flatten()
        .unwrap_or(Phase::Promote(PromotePhase::StoppingApplication));
    let _ = steps.intend(|tx| {
        if let Some(mut current) = installations::get(tx, id)? {
            current.explain_attention(by, phase, reason);
            installations::update(tx, &current)?;
        }
        Ok(())
    });
}
