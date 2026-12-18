//! Handlers of the Installation and configuration family: create, remove,
//! `config push` (`RevisionCreate`) and `revision copy` (`RevisionCopy`).
//! Rules are the domain's; the handlers load, call them and store the result
//! in one transaction per step.
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{
        StoreError, StoreRoot, Tx, content, installations, payloads, projects, releases, revisions,
        scoped,
    },
};
use rusqlite::Connection;
use vsdeploy_backend::VolumeRef;
use vsdeploy_domain::{
    ConfigName, InstallationId, ReleaseId, ResourceId, RevisionId, RuleError,
    config_set::ConfigSet,
    installation::Installation,
    operation::{
        RemovalPhase, RemovedInstallation, RemovedRevision, Scope,
        command::{
            InstallationCreate, InstallationRemove, RevisionCopy, RevisionCreate, RevisionRemove,
        },
    },
    release::Release,
    resource::ResourceState,
    revision::{Base, NewCopy, NewRevision, Revision},
};

/// Create an empty Installation of a registered Project under a name no other
/// Installation of the Project uses (the unique index backs the check).
pub(super) fn create(
    command: &InstallationCreate,
    scope: Scope,
    steps: Steps<'_, '_, InstallationCreate>,
) -> Result<(), StepError> {
    let project = scope.project_id();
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
        let installation = Installation::create(id, project, command.name.clone(), by);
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
        deploy
            .lifecycle
            .remove(id, ports.work)
            .map_err(|error| StepError::backend(error, None))?;
    }
    steps.enter(RemovalPhase::RemovingData)?;
    if let Some(deploy) = deploy {
        let volumes = native_volumes(&installation);
        deploy
            .resources
            .remove(id, &volumes, ports.work)
            .map_err(|error| StepError::backend(error, None))?;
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
/// of an interrupted one.
pub(super) fn remove_revision(
    command: &RevisionRemove,
    scope: Scope,
    mut steps: Steps<'_, '_, RevisionRemove>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.installation;
    let by = steps.operation();
    let mut removed = None;
    steps.intend(|tx| {
        let mut current = load(tx, id)?;
        let revision = scoped::revision(tx, id, command.revision)?.ok_or_else(|| {
            StepError::Refused(format!(
                "Revision {} of Installation {id} does not exist",
                command.revision
            ))
        })?;
        let newest = revisions::newest_other(tx, id, revision.id())?;
        let release = releases::get(tx, revision.release_id())?
            .ok_or_else(|| StepError::Failed("the Revision's Release is missing".to_owned()))?;
        current.remove_revision(revision.id(), newest, by)?;
        installations::update(tx, &current)?;
        revisions::delete(tx, scope.project_id(), id, revision.id(), by)?;
        removed = Some(RemovedRevision {
            revision: revision.id(),
            release: release.id(),
            release_sequence: release.sequence(),
            release_version: release.definition().version().clone(),
            configs: 0,
        });
        Ok(())
    })?;
    let configs = retain_configs(&steps, id, ports)?;
    let removed = removed.ok_or_else(|| StepError::Failed("no Revision removed".to_owned()))?;
    steps.record(|_| {
        Ok(RemovedRevision {
            configs: super::count(configs),
            ..removed
        })
    })
}

/// Keep only the configuration files of the Installation's Revisions.
fn retain_configs(
    steps: &Steps<'_, '_, RevisionRemove>,
    id: InstallationId,
    ports: &mut Ports<'_>,
) -> Result<usize, StepError> {
    let remaining = steps.read(|db| revisions::of_installation(db, id))?;
    let digests = remaining
        .iter()
        .flat_map(|revision| revision.config().values().copied())
        .collect();
    let removed = payloads::retain_configs(steps.root(), id, &digests)?;
    ports.work.note(&format!(
        "removed {removed} configuration payloads no Revision uses"
    ));
    if let Some(deploy) = ports.deploy {
        let keep = super::configs::keyed_names(steps.root(), steps.key(), &remaining)?;
        deploy
            .lifecycle
            .retain_configs(id, &keep, ports.work)
            .map_err(|error| StepError::backend(error, None))?;
    }
    Ok(removed)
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

/// `config push`: store the received files under their digests, then create
/// the Revision by the one domain rule and record it with the Installation's
/// new resources and newest Revision in one transaction.
pub(super) fn push(
    command: &RevisionCreate,
    scope: Scope,
    steps: Steps<'_, '_, RevisionCreate>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let set = receive(command, steps.root())?;
    let id = command.installation;
    let revision = RevisionId::generate();
    let base = if command.allow_stale {
        Base::Unchecked
    } else {
        Base::Checked(command.base)
    };
    let pending = Pending {
        id: revision,
        config: set.digests(),
        settings: command.settings.clone(),
        base,
        at: steps.now(),
        operation: steps.operation(),
    };
    // Check every rule before any file is stored, so a refused push leaves
    // nothing on the server; the transaction below checks them again.
    steps.read(|db| {
        let mut installation = load(db, id)?;
        Ok(
            release(db, scope.project_id(), command.release)?.and_then(|release| {
                Revision::create(
                    pending.with(&release, &installation),
                    &mut installation,
                    ResourceId::generate,
                )
                .map(drop)
                .map_err(StepError::from)
            }),
        )
    })??;
    payloads::store_configs(steps.root(), steps.operation(), id, &set)?;
    let names: Vec<&str> = set.files().keys().map(ConfigName::as_str).collect();
    ports.work.note(&format!(
        "received configuration files: {}",
        names.join(", ")
    ));
    steps.record(|tx| {
        let mut installation = load(tx, id)?;
        let release = release(tx, scope.project_id(), command.release)??;
        let created = Revision::create(
            pending.with(&release, &installation),
            &mut installation,
            ResourceId::generate,
        )?;
        store(tx, scope.project_id(), &installation, &created)?;
        Ok(revision)
    })
}

/// `revision copy` (D36): a new Revision that repeats an earlier one of the
/// Installation, by the same domain rule as a push. No file moves:
/// configuration is addressed by digest within the Installation, and the
/// source uses the same payloads.
pub(super) fn copy(
    command: &RevisionCopy,
    scope: Scope,
    steps: Steps<'_, '_, RevisionCopy>,
) -> Result<(), StepError> {
    let id = command.installation;
    let revision = RevisionId::generate();
    let (at, operation) = (steps.now(), steps.operation());
    steps.record(|tx| {
        let mut installation = load(tx, id)?;
        let source = scoped::revision(tx, id, command.from)?.ok_or_else(|| {
            StepError::Refused(format!(
                "Revision {} of Installation {id} does not exist",
                command.from
            ))
        })?;
        let release = release(tx, scope.project_id(), source.release_id())??;
        let own = NewCopy {
            id: revision,
            newest: command.newest,
            derived_from: installation.latest_revision(),
            at,
            operation,
        };
        let created = Revision::create(
            NewRevision::copy_of(&source, &release, own)?,
            &mut installation,
            ResourceId::generate,
        )?;
        store(tx, scope.project_id(), &installation, &created)?;
        Ok(revision)
    })
}

/// Store a created Revision with its Installation. Bindings reference
/// resources and the Installation references its newest Revision: resources
/// first, the Installation's row last.
fn store(
    tx: &mut Tx<'_>,
    project: vsdeploy_domain::ProjectId,
    installation: &Installation,
    created: &Revision,
) -> Result<(), StoreError> {
    installations::save_resources(tx, installation)?;
    revisions::insert(tx, project, created)?;
    installations::update(tx, installation)
}

/// Decode the configuration set put for the push; its bytes were checked
/// against the announced size and SHA-256 when they were put (D28).
fn receive(command: &RevisionCreate, root: &StoreRoot) -> Result<ConfigSet, StepError> {
    let bytes = content::read_set(root, command.installation, command.configs.digest())
        .map_err(|_| StepError::Refused("the configuration set is not stored".to_owned()))?;
    ConfigSet::decode(&bytes).map_err(|error| StepError::Refused(error.to_string()))
}

/// A Revision a push creates, before its Release is loaded.
struct Pending {
    id: RevisionId,
    config: std::collections::BTreeMap<ConfigName, vsdeploy_domain::Digest>,
    settings: vsdeploy_domain::settings::InstallationSettings,
    base: Base,
    at: vsdeploy_domain::Timestamp,
    operation: vsdeploy_domain::OperationId,
}
impl Pending {
    /// The new Revision for `release`; its provenance is the Installation's
    /// newest Revision before it (D29).
    fn with<'a>(&self, release: &'a Release, installation: &Installation) -> NewRevision<'a> {
        NewRevision {
            id: self.id,
            release,
            config: self.config.clone(),
            settings: self.settings.clone(),
            base: self.base,
            derived_from: installation.latest_revision(),
            copied_from: None,
            at: self.at,
            operation: self.operation,
        }
    }
}

/// The Release of the Project a new Revision is for; the inner error
/// refuses a missing one.
fn release(
    db: &Connection,
    project: vsdeploy_domain::ProjectId,
    id: ReleaseId,
) -> Result<Result<Release, StepError>, StoreError> {
    Ok(scoped::release(db, project, id)?
        .ok_or_else(|| StepError::Refused(format!("Release {id} does not exist"))))
}

fn load(db: &Connection, id: InstallationId) -> Result<Installation, StoreError> {
    installations::get(db, id)?.ok_or_else(|| StoreError::Record {
        record: "installation",
        reason: format!("Installation {id} disappeared"),
    })
}

#[cfg(test)]
#[path = "installation_tests.rs"]
mod tests;
