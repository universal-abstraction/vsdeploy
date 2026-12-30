//! Run: a command once in a new container of a service of the active Plan.
//! It needs nothing of the application to run, and starts and stops none of
//! it.
use crate::pipeline::{Ports, StepError, Steps};
use std::collections::BTreeMap;
use vsdeploy_backend::{PlanInput, RunRequest};
use vsdeploy_domain::{
    RuleError,
    once::Ran,
    operation::{RunPhase, command::Run},
};

use super::{
    control::{Startable, startable},
    deploy,
};

pub(in crate::operations) fn run(
    command: &Run,
    mut steps: Steps<'_, '_, Run>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let Startable { active, files } = startable(&steps, command.installation, ports)?;
    if command
        .revision
        .is_some_and(|seen| seen != active.revision.id())
    {
        return Err(RuleError::AnotherActive.into());
    }
    let services = active.plan.services();
    if !services.contains_key(&command.service) {
        let service = command.service.clone();
        let has = services.keys().cloned().collect();
        return Err(RuleError::ServiceUnknown { service, has }.into());
    }
    let configs: BTreeMap<_, _> = files.keyed();
    let input = PlanInput {
        installation: command.installation,
        instance: active.plan.instance(),
        definition: active.release.definition(),
        artifacts: active.release.artifacts(),
        configs: &configs,
        volumes: active.revision.bindings(),
        published: &[],
        networks: active.plan.networks(),
        scratch: &steps.workspace(),
    };
    let request = RunRequest {
        operation: steps.operation(),
        plan: &active.plan,
        input: &input,
        configs: &files.refs(),
        service: &command.service,
        command: &command.command,
        limit: command.limit,
    };
    steps.enter(RunPhase::RunningCommand)?;
    let end = deploy(ports)?.plans.run_once(&request, ports.work)?;
    let ran = Ran {
        service: command.service.clone(),
        end,
    };
    steps.record(|_| Ok(ran))
}
