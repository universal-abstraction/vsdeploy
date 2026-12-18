//! Handlers of the deploy family: Prepare, Check, Promote (replace), start and
//! stop. The rules are the domain's; the replace strategy decides which steps
//! of the backend port run, in which phase (docs/server.md, B8).
mod control;
mod prepare;
mod promote;

pub(super) use control::{restart, start, stop};
pub(super) use prepare::{check, prepare};
pub(super) use promote::promote;

use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{StoreError, installations, plans, releases, revisions, scoped},
};
use rusqlite::Connection;
use vsdeploy_backend::VolumeRef;
use vsdeploy_domain::{
    InstallationId, PlanId, installation::Installation, operation::Command, plan::Plan,
    release::Release, resource::ResourceState, revision::Revision,
};

/// The deploy capabilities, or a refusal before any effect (B1).
fn deploy<'a>(ports: &Ports<'a>) -> Result<Deploy<'a>, StepError> {
    ports.deploy.ok_or_else(|| {
        StepError::Refused("this server's backend cannot deploy Installations".to_owned())
    })
}

fn backend(
    error: vsdeploy_backend::BackendError,
    cancel: Option<vsdeploy_domain::OperationId>,
) -> StepError {
    StepError::backend(error, cancel)
}

/// What a deploy step of an Installation reads before it acts.
struct Context {
    installation: Installation,
    revision: Revision,
    release: Release,
}

fn missing(what: &str) -> StepError {
    StepError::Refused(format!("{what} does not exist"))
}

fn context(
    db: &Connection,
    installation: InstallationId,
    revision: vsdeploy_domain::RevisionId,
) -> Result<Result<Context, StepError>, StoreError> {
    let Some(found) = installations::get(db, installation)? else {
        return Ok(Err(missing(&format!("Installation {installation}"))));
    };
    let Some(revision) = scoped::revision(db, installation, revision)? else {
        return Ok(Err(missing("the Revision of this Installation")));
    };
    let Some(release) = releases::get(db, revision.release_id())? else {
        return Ok(Err(missing(&format!("Release {}", revision.release_id()))));
    };
    Ok(Ok(Context {
        installation: found,
        revision,
        release,
    }))
}

fn plan_of(
    db: &Connection,
    installation: InstallationId,
    id: PlanId,
) -> Result<Result<Plan, StepError>, StoreError> {
    Ok(scoped::plan(db, installation, id)?
        .ok_or_else(|| missing(&format!("Plan {id} of this Installation"))))
}

fn active_plan(db: &Connection, installation: &Installation) -> Result<Option<Plan>, StoreError> {
    installation
        .active()
        .map(|selection| plans::get(db, selection.plan()))
        .transpose()
        .map(Option::flatten)
}

/// The volumes a Revision binds, as the backend knows them.
fn volumes<'a>(installation: &'a Installation, revision: &Revision) -> Vec<VolumeRef<'a>> {
    installation
        .resources()
        .values()
        .filter(|resource| revision.bindings().get(resource.name()) == Some(&resource.id()))
        .map(|resource| VolumeRef {
            resource: resource.id(),
            name: resource.name(),
            native: match resource.state() {
                ResourceState::Created { native } => Some(native),
                ResourceState::Reserved | ResourceState::Creating { .. } => None,
            },
        })
        .collect()
}

fn gone(id: InstallationId) -> StoreError {
    StoreError::Record {
        record: "installation",
        reason: format!("Installation {id} disappeared"),
    }
}

fn every_service(plan: &Plan) -> std::collections::BTreeSet<vsdeploy_domain::LogicalName> {
    plan.services().keys().cloned().collect()
}

/// The active selection's Plan, Revision and configuration.
struct ActiveSelection {
    installation: Installation,
    revision: Revision,
    release: Release,
    plan: Plan,
}

fn active_selection<C: Command>(
    steps: &Steps<'_, '_, C>,
    id: InstallationId,
) -> Result<Option<ActiveSelection>, StepError> {
    steps.read(|db| {
        let Some(installation) = installations::get(db, id)? else {
            return Ok(Err(missing(&format!("Installation {id}"))));
        };
        let Some(selection) = installation.active() else {
            return Ok(Ok(None));
        };
        let revision = revisions::get(db, selection.revision())?;
        let release = match &revision {
            Some(revision) => releases::get(db, revision.release_id())?,
            None => None,
        };
        let plan = plans::get(db, selection.plan())?;
        Ok(match (revision, release, plan) {
            (Some(revision), Some(release), Some(plan)) => Ok(Some(ActiveSelection {
                installation,
                revision,
                release,
                plan,
            })),
            _ => Err(missing("the active selection")),
        })
    })?
}

#[cfg(test)]
mod tests;
