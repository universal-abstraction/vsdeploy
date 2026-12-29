//! Start, restart and stop of the active selection.
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{installations, releases},
};
use vsdeploy_domain::{
    InstallationId, RuleError,
    installation::Selection,
    operation::{
        Command, ControlPhase,
        command::{Restart, Start, Stop},
    },
};

use super::{
    ActiveSelection, active_selection, deploy, every_service, gone, promote::as_installed, volumes,
};
use crate::operations::configs::Files;

pub(in crate::operations) fn start(
    command: &Start,
    steps: Steps<'_, '_, Start>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let startable = startable(&steps, id, ports)?;
    let altered = deploy(ports)?
        .lifecycle
        .altered(&startable.active.plan, ports.work)?;
    as_installed(altered.into_iter().collect())?;
    start_and_wait(&startable, steps, ports)
}

/// Stop every service of the active Plan, then start them again and wait
/// for readiness; autostart stays as it is until the start is ready.
pub(in crate::operations) fn restart(
    command: &Restart,
    mut steps: Steps<'_, '_, Restart>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let startable = startable(&steps, id, ports)?;
    let plan = &startable.active.plan;
    steps.enter(ControlPhase::Stopping)?;
    let mut killed = Vec::new();
    let lifecycle = deploy(ports)?.lifecycle;
    let stopped = lifecycle.stop(plan, &every_service(plan), &mut killed, ports.work);
    steps.notice(killed)?;
    stopped?;
    start_and_wait(&startable, steps, ports)
}

/// The active selection with everything its start needs, read before anything
/// stops.
pub(super) struct Startable {
    pub(super) active: ActiveSelection,
    pub(super) files: Files,
}

/// The active selection of an Installation that may start: not being
/// removed, every recorded volume present (invariant 6), its networks usable,
/// its configuration readable.
pub(super) fn startable<C: Command>(
    steps: &Steps<'_, '_, C>,
    id: InstallationId,
    ports: &mut Ports<'_>,
) -> Result<Startable, StepError> {
    let Some(active) = active_selection(steps, id)? else {
        return Err(RuleError::NothingActive.into());
    };
    active.installation.ensure_active()?;
    let volumes = volumes(&active.installation, &active.revision);
    let deploy = deploy(ports)?;
    deploy.resources.verify(id, &volumes, ports.work)?;
    deploy.lifecycle.networks_usable(&active.plan, ports.work)?;
    let files = Files::load(steps.root(), steps.key(), &active.revision)?;
    Ok(Startable { active, files })
}

/// Start every service of the active Plan, wait for readiness, turn
/// autostart on and record the start; the output names what started.
fn start_and_wait<C: Command<Phase = ControlPhase, Output = Selection>>(
    Startable { active, files }: &Startable,
    mut steps: Steps<'_, '_, C>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = active.installation.id();
    steps.enter(ControlPhase::Starting)?;
    let lifecycle = deploy.lifecycle;
    let mut ran = Vec::new();
    let started = lifecycle.start(&active.plan, &files.refs(), &mut ran, ports.work);
    steps.notice(ran)?;
    started?;
    steps.enter(ControlPhase::WaitingForReadiness)?;
    lifecycle.ready(&active.plan, ports.work)?;
    lifecycle.autostart(id, active.plan.instance(), true, ports.work)?;
    let by = steps.operation();
    let now = steps.now();
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.record_started(by)?;
        installations::update(tx, &current)?;
        releases::record_start(tx, &active.release, now, by)?;
        Ok(current.active().ok_or(RuleError::NothingActive)?)
    })
}

pub(in crate::operations) fn stop(
    command: &Stop,
    mut steps: Steps<'_, '_, Stop>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = command.installation;
    let active = active_selection(&steps, id)?;
    steps.enter(ControlPhase::Stopping)?;
    if let Some(active) = &active {
        active.installation.ensure_active()?;
        let lifecycle = deploy.lifecycle;
        lifecycle.autostart(id, active.plan.instance(), false, ports.work)?;
        let plan = &active.plan;
        let mut killed = Vec::new();
        let stopped = lifecycle.stop(plan, &every_service(plan), &mut killed, ports.work);
        steps.notice(killed)?;
        stopped?;
    }
    let by = steps.operation();
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.record_stopped(by)?;
        installations::update(tx, &current)?;
        Ok(())
    })
}
