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

use super::{ActiveSelection, active_selection, backend, deploy, every_service, gone, volumes};
use crate::operations::configs::Files;

pub(in crate::operations) fn start(
    command: &Start,
    steps: Steps<'_, '_, Start>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let active = startable(&steps, id, ports)?;
    start_and_wait(&active, steps, ports)
}

/// Stop every service of the active Plan, then start them again and wait
/// for readiness; autostart stays as it is until the start is ready.
pub(in crate::operations) fn restart(
    command: &Restart,
    mut steps: Steps<'_, '_, Restart>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let active = startable(&steps, id, ports)?;
    steps.enter(ControlPhase::Stopping)?;
    let cancel = steps.cancel_requested()?;
    deploy(ports)?
        .lifecycle
        .stop(&active.plan, &every_service(&active.plan), ports.work)
        .map_err(|error| backend(error, cancel))?;
    start_and_wait(&active, steps, ports)
}

/// The active selection of an Installation that may start: not being
/// removed, every recorded volume present (invariant 6).
fn startable<C: Command>(
    steps: &Steps<'_, '_, C>,
    id: InstallationId,
    ports: &mut Ports<'_>,
) -> Result<ActiveSelection, StepError> {
    let Some(active) = active_selection(steps, id)? else {
        return Err(RuleError::NothingActive.into());
    };
    active.installation.ensure_active()?;
    let volumes = volumes(&active.installation, &active.revision);
    deploy(ports)?
        .resources
        .verify(id, &volumes, ports.work)
        .map_err(|error| backend(error, None))?;
    Ok(active)
}

/// Start every service of the active Plan, wait for readiness, turn
/// autostart on and record the start; the output names what started.
fn start_and_wait<C: Command<Phase = ControlPhase, Output = Selection>>(
    active: &ActiveSelection,
    mut steps: Steps<'_, '_, C>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let id = active.installation.id();
    steps.enter(ControlPhase::Starting)?;
    let files = Files::load(steps.root(), steps.key(), &active.revision)?;
    let cancel = steps.cancel_requested()?;
    let lifecycle = deploy.lifecycle;
    lifecycle
        .start(&active.plan, &files.refs(), ports.work)
        .map_err(|error| backend(error, cancel))?;
    steps.enter(ControlPhase::WaitingForReadiness)?;
    lifecycle
        .ready(&active.plan, ports.work)
        .map_err(|error| backend(error, None))?;
    lifecycle
        .autostart(id, active.plan.instance(), true, ports.work)
        .map_err(|error| backend(error, None))?;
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
        let cancel = steps.cancel_requested()?;
        let lifecycle = deploy.lifecycle;
        lifecycle
            .autostart(id, active.plan.instance(), false, ports.work)
            .map_err(|error| backend(error, cancel))?;
        lifecycle
            .stop(&active.plan, &every_service(&active.plan), ports.work)
            .map_err(|error| backend(error, cancel))?;
    }
    let by = steps.operation();
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.record_stopped(by)?;
        installations::update(tx, &current)?;
        Ok(())
    })
}
