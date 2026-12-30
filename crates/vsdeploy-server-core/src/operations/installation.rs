//! Handlers that create and remove an Installation and remove its Revisions;
//! [`super::revise`] makes them. Rules are the domain's; the handlers load, call them and store the result
//! in one transaction per step.
use super::sharing;
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{
        StoreError, StoreRoot, Tx, installations, payloads, projects, releases, revisions, scoped,
    },
};
use rusqlite::Connection;
use std::collections::BTreeSet;
use vsdeploy_backend::{VolumeRef, Work};
use vsdeploy_domain::{
    InstallationId, OperationId, ProjectId, RevisionId, RuleError,
    installation::Installation,
    operation::{
        RemovalPhase, RemovedInstallation, RemovedRevision,
        command::{InstallationCreate, InstallationRemove, RevisionRemove},
    },
    resource::ResourceState,
    revision::Revision,
};

/// Create an Installation of a registered Project under a name no other
/// Installation of the Project uses (the unique index backs the check). It
/// has no Revision yet, only the settings its first one starts with; they
/// fit the Project's newest Release, so nothing about them is left to ask
/// later.
pub(super) fn create(
    command: &InstallationCreate,
    project: ProjectId,
    steps: Steps<'_, '_, InstallationCreate>,
) -> Result<(), StepError> {
    let id = InstallationId::generate();
    let by = steps.operation();
    steps.record(|tx| {
        if projects::get(tx, project)?.is_none() {
            return Err(StepError::Refused(format!(
                "Project {project} has no published Release yet; publish one first"
            )));
        }
        if installations::by_name(tx, project, &command.name)?.is_some() {
            return Err(RuleError::InstallationNameTaken(command.name.clone()).into());
        }
        let mut installation = Installation::create(id, project, command.name.clone(), by);
        if let Some(release) = releases::newest(tx, project)? {
            let definition = release.definition();
            let next = installation
                .settings()
                .next(None, &command.settings, definition)?;
            sharing::check(tx, id, &next.settings, definition)??;
            installation.begin_settings(&next, by)?;
        } else if !command.settings.is_empty() {
            return Err(StepError::Refused(format!(
                "Project {project} has no Release that declares ports or networks; publish one \
                 first"
            )));
        }
        installations::insert(tx, &installation)?;
        Ok(id)
    })
}

/// Remove an Installation: `Deleting` is recorded first and blocks every
/// other operation; then what it runs, then its volumes and configuration
/// files go, and the last transaction deletes its Checks, Plans, Revisions
/// and resources and keeps it as `Removed`. The set is fixed by the records;
/// repeating the removal finishes an interrupted one (invariant 7).
pub(super) fn remove(
    command: &InstallationRemove,
    mut steps: Steps<'_, '_, InstallationRemove>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let by = steps.operation();
    let installation = steps.read(|db| load(db, id))?;
    let deploy = ports.deploy;
    if deploy.is_none() && has_native_objects(&installation) {
        return Err(StepError::Refused(
            "the Installation has native objects, which this server's backend cannot remove"
                .to_owned(),
        ));
    }
    steps.enter_with(RemovalPhase::RemovingRuntime, |tx| {
        let mut current = load(tx, id)?;
        current.begin_removal(by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    if let Some(deploy) = deploy {
        deploy.lifecycle.remove(id, ports.work)?;
    }
    steps.enter(RemovalPhase::RemovingData)?;
    if let Some(deploy) = deploy {
        let volumes = native_volumes(&installation);
        deploy.resources.remove(id, &volumes, ports.work)?;
    }
    payloads::remove_configs(steps.root(), id)?;
    ports.work.note(&format!(
        "removed the configuration files of Installation {id}"
    ));
    let now = steps.now();
    steps.record(|tx| {
        let mut current = load(tx, id)?;
        let removed = RemovedInstallation {
            installation: id,
            name: current.name().clone(),
            revisions: super::count(revisions::of_installation(tx, id)?.len()),
            resources: super::count(current.resources().len()),
        };
        current.complete_removal(now, by)?;
        installations::update(tx, &current)?;
        installations::delete_contents(tx, id)?;
        Ok(removed)
    })
}

/// The volumes of the Installation that may exist natively.
fn native_volumes(installation: &Installation) -> Vec<VolumeRef<'_>> {
    installation
        .resources()
        .values()
        .filter_map(|resource| match resource.state() {
            ResourceState::Reserved => None,
            ResourceState::Creating { .. } => Some((resource, None)),
            ResourceState::Created { native } => Some((resource, Some(native))),
        })
        .map(|(resource, native)| VolumeRef {
            resource: resource.id(),
            name: resource.name(),
            native,
        })
        .collect()
}

/// Remove a Revision: the rule, the Installation's newest Revision and the
/// rows change in one transaction; then the configuration files that no
/// remaining Revision uses go, from the Store and from the backend. What to
/// keep is computed from the records, so any later removal finishes the files
/// of an interrupted one. It is read first: a damaged file of another Revision
/// refuses the removal instead of failing it halfway.
pub(super) fn remove_revision(
    command: &RevisionRemove,
    project: ProjectId,
    mut steps: Steps<'_, '_, RevisionRemove>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let by = steps.operation();
    let mut remaining = steps.read(|db| revisions::of_installation(db, id))?;
    remaining.retain(|revision| revision.id() != command.revision);
    let mounted = match ports.deploy {
        Some(_) => super::configs::keyed_names(steps.root(), steps.key(), &remaining)?,
        None => BTreeSet::new(),
    };
    let mut removed = None;
    steps.intend(|tx| {
        let mut current = load(tx, id)?;
        if command.unswitched && !current.waits(command.revision) {
            return Err(StepError::Refused(
                "it is no longer the prepared version nobody switched to".to_owned(),
            ));
        }
        let forgotten = (command.revision, command.prepared);
        removed = Some(forget_revision(tx, project, &mut current, forgotten, by)?);
        Ok(())
    })?;
    let configs = retain_payloads(steps.root(), id, &remaining, ports.work)?;
    if let Some(deploy) = ports.deploy {
        deploy.lifecycle.retain_configs(id, &mounted, ports.work)?;
    }
    let removed = removed.ok_or_else(|| StepError::Failed("no Revision removed".to_owned()))?;
    steps.record(|_| {
        Ok(RemovedRevision {
            configs: super::count(configs),
            ..removed
        })
    })
}

/// Remove a Revision and its rows from an Installation, a prepared one only
/// with `prepared`; the files stay for the caller to clean.
pub(super) fn forget_revision(
    tx: &mut Tx<'_>,
    project: ProjectId,
    current: &mut Installation,
    (revision, prepared): (RevisionId, bool),
    by: OperationId,
) -> Result<RemovedRevision, StepError> {
    let id = current.id();
    let revision = scoped::revision(tx, id, revision)?.ok_or_else(|| {
        StepError::Refused(format!(
            "Revision {revision} of Installation {id} does not exist"
        ))
    })?;
    let newest = revisions::newest_other(tx, id, revision.id())?;
    let release = releases::get(tx, revision.release_id())?
        .ok_or_else(|| StepError::Failed("the Revision's Release is missing".to_owned()))?;
    current.remove_revision(&revision, newest, prepared, by)?;
    installations::update(tx, current)?;
    revisions::delete(tx, project, id, revision.id(), by)?;
    Ok(RemovedRevision {
        revision: revision.id(),
        number: Some(revision.number()),
        release: release.id(),
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        configs: 0,
    })
}

/// Remove the configuration payloads that no Revision of `remaining` uses.
pub(super) fn retain_payloads(
    root: &StoreRoot,
    id: InstallationId,
    remaining: &[Revision],
    work: &mut dyn Work,
) -> Result<usize, StoreError> {
    let stored = remaining
        .iter()
        .flat_map(|revision| revision.config().values().copied())
        .collect();
    let configs = payloads::retain_configs(root, id, &stored)?;
    work.note(&format!(
        "removed {configs} configuration payloads no Revision uses"
    ));
    Ok(configs)
}

/// Native objects exist only once Prepare created them.
fn has_native_objects(installation: &Installation) -> bool {
    installation.prepared().is_some()
        || installation.active().is_some()
        || installation
            .resources()
            .values()
            .any(|resource| !matches!(resource.state(), ResourceState::Reserved))
}

pub(super) fn load(db: &Connection, id: InstallationId) -> Result<Installation, StoreError> {
    installations::get(db, id)?.ok_or_else(|| StoreError::Record {
        record: "installation",
        reason: format!("Installation {id} disappeared"),
    })
}

#[cfg(test)]
#[path = "installation_tests.rs"]
mod tests;
