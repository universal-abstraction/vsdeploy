//! One handler per command of `commands!` (D8). `dispatch` is the only place
//! that maps a request to its handler; it matches every command, so a new
//! command does not compile until it has one.
mod configs;
mod deploy;
mod images;
mod installation;
mod network;
mod release;
mod revise;
mod sharing;

pub(crate) use release::PUBLISH_MIN_FREE_BYTES;

#[cfg(test)]
mod tests;

use crate::pipeline::{Pipeline, Ports, StepError, Steps};
use vsdeploy_domain::{
    ProjectId,
    operation::{Operation, OperationRequest},
};

/// Run the handler of an accepted operation.
pub(crate) fn dispatch(
    pipeline: &mut Pipeline<'_>,
    operation: &Operation,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = operation.id();
    match operation.request() {
        OperationRequest::ReleaseRemove(command) => {
            release::remove(command, Steps::new(pipeline, id), ports)
        }
        // Accepted and finished at once by the pipeline; never run.
        OperationRequest::Cancel(_) => Err(StepError::Refused("a Cancel has no worker".to_owned())),
        OperationRequest::ReleasePublish(command) => release::publish(
            command,
            project(operation)?,
            Steps::new(pipeline, id),
            ports,
        ),
        OperationRequest::InstallationCreate(command) => {
            installation::create(command, project(operation)?, Steps::new(pipeline, id))
        }
        OperationRequest::InstallationRemove(command) => {
            installation::remove(command, Steps::new(pipeline, id), ports)
        }
        OperationRequest::RevisionCreate(command) => revise::push(
            command,
            project(operation)?,
            Steps::new(pipeline, id),
            ports,
        ),
        OperationRequest::RevisionCopy(command) => {
            revise::copy(command, project(operation)?, Steps::new(pipeline, id))
        }
        OperationRequest::InstallationConfigure(command) => {
            revise::configure(command, project(operation)?, Steps::new(pipeline, id))
        }
        OperationRequest::RevisionRemove(command) => installation::remove_revision(
            command,
            project(operation)?,
            Steps::new(pipeline, id),
            ports,
        ),
        OperationRequest::Prepare(command) => deploy::prepare(
            command,
            project(operation)?,
            Steps::new(pipeline, id),
            ports,
        ),
        OperationRequest::Check(command) => deploy::check(command, Steps::new(pipeline, id), ports),
        OperationRequest::Promote(command) => {
            deploy::promote(command, Steps::new(pipeline, id), ports)
        }
        OperationRequest::Start(command) => deploy::start(command, Steps::new(pipeline, id), ports),
        OperationRequest::Stop(command) => deploy::stop(command, Steps::new(pipeline, id), ports),
        OperationRequest::Restart(command) => {
            deploy::restart(command, Steps::new(pipeline, id), ports)
        }
        OperationRequest::Run(command) => deploy::run(command, Steps::new(pipeline, id), ports),
        OperationRequest::NetworkCreate(command) => {
            network::create(command, Steps::new(pipeline, id))
        }
        OperationRequest::NetworkRemove(command) => {
            network::remove(command, Steps::new(pipeline, id), ports)
        }
    }
}

/// The Project an operation acts in; the operation's record has one wherever
/// its command acts on an object of a Project.
fn project(operation: &Operation) -> Result<ProjectId, StepError> {
    operation
        .scope()
        .project_id()
        .ok_or_else(|| StepError::Failed(format!("operation {} names no Project", operation.id())))
}

/// A number of removed objects as an operation result records it.
fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}
