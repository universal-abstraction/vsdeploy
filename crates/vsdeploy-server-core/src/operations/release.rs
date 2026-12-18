//! Handlers of the Release family.
use crate::{
    intake::{self, IntakeError, Snapshot},
    pipeline::{Ports, StepError, Steps},
    store::{StoreError, images, payloads, projects, releases, revisions},
};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_backend::{BuildRequest, Built};
use vsdeploy_domain::operation::RemovedRelease;
use vsdeploy_domain::{
    Digest, LogicalName, OperationId, ReleaseId, RuleError,
    operation::{
        PublishPhase, Scope,
        command::{ReleasePublish, ReleaseRemove},
    },
    release::{ArtifactIdentity, ProjectRegistration, Release, ReleaseRecord},
};

/// Publication refuses when the Store's file system has less free space:
/// sources, the build and the new images all need room.
pub(crate) const PUBLISH_MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Publish a Release: collect the images no record names, check and extract
/// the received archive, build every artifact, then store the Release
/// (registering its Project on the first publish) in one transaction. An
/// artifact whose build key is recorded and whose image the host has is not
/// built again (D24); one whose content the Store already has uses the
/// recorded image (D22), and the new copy is collected later. An interrupted
/// publish leaves no Release; images built for it are removed again unless
/// the outcome is unknown, and otherwise by a later collection.
pub(super) fn publish(
    command: &ReleasePublish,
    scope: Scope,
    mut steps: Steps<'_, '_, ReleasePublish>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    check_free_space(steps.root().available_bytes()?)?;
    let host = super::images::collect(&steps, ports)?;
    steps.enter(PublishPhase::ReceivingSources)?;
    let snapshot = receive(command, scope, &steps, ports)?;
    steps.enter(PublishPhase::BuildingImages)?;
    let reuse = if command.no_cache {
        ports.work.note("no cache: every artifact is built again");
        BTreeMap::new()
    } else {
        super::images::reusable(&steps, &host)?
    };
    let mut built = BTreeMap::new();
    let building = Building {
        snapshot: &snapshot,
        reuse: &reuse,
        host: &host,
        no_cache: command.no_cache,
    };
    let result = build(&building, &steps, ports, &mut built).and_then(|()| {
        let missing = super::images::missing(&built, &steps, ports)?;
        let publication = Publication {
            release: ReleaseId::generate(),
            snapshot,
            artifacts: built.clone(),
            missing,
        };
        record(command, scope, publication, steps)
    });
    let new: Vec<Digest> = built
        .values()
        .filter(|built| !built.reused)
        .map(|built| built.identity.image_digest())
        .collect();
    if let Err(error) = &result
        && !matches!(error, StepError::Store(StoreError::OutcomeUnknown(_)))
    {
        super::images::discard(&new, ports);
    }
    result
}

pub(crate) fn check_free_space(available: u64) -> Result<(), StepError> {
    if available < PUBLISH_MIN_FREE_BYTES {
        return Err(StepError::Refused(format!(
            "the Store's file system has {} MiB free; publishing needs at least {} MiB",
            available / (1024 * 1024),
            PUBLISH_MIN_FREE_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Extract and check the archive; it must belong to the operation's Project
/// under its registered name.
fn receive(
    command: &ReleasePublish,
    scope: Scope,
    steps: &Steps<'_, '_, ReleasePublish>,
    ports: &mut Ports<'_>,
) -> Result<Snapshot, StepError> {
    let archive = payloads::open_source(steps.root(), command.package.digest())
        .map_err(|_| StepError::Refused("the source archive was not received".to_owned()))?;
    let snapshot = intake::receive(
        archive,
        &steps.workspace().join("sources"),
        ports.definitions,
    )
    .map_err(|error| intake_error(&error))?;
    let project = snapshot.inventory.project_id();
    if project != scope.project_id() {
        return Err(StepError::Refused(format!(
            "the archive belongs to Project {project}, not to {}",
            scope.project_id()
        )));
    }
    let name = snapshot.definition.sections().name();
    if name != &command.project_name {
        return Err(StepError::Refused(format!(
            "the manifest names the Project {name:?}, the request {:?}",
            command.project_name
        )));
    }
    if let Some(registered) = steps.read(|db| projects::get(db, project))? {
        registered.check_name(name)?;
    }
    ports.work.note(&format!(
        "received Project {project}, version {}",
        snapshot.definition.version()
    ));
    Ok(snapshot)
}

fn intake_error(error: &IntakeError) -> StepError {
    match error {
        IntakeError::Io(_) => StepError::Failed(error.to_string()),
        IntakeError::Archive(_)
        | IntakeError::Inventory(_)
        | IntakeError::Mismatch(_)
        | IntakeError::Manifest(_)
        | IntakeError::Backend(_) => StepError::Refused(error.to_string()),
    }
}

/// What every build of one publish shares.
struct Building<'a> {
    snapshot: &'a Snapshot,
    reuse: &'a BTreeMap<Digest, ArtifactIdentity>,
    /// The Store's images on the host, with the operations that built them.
    host: &'a BTreeMap<Digest, OperationId>,
    no_cache: bool,
}

/// Build every artifact in its own scratch directory into `built`; a cancel
/// request stops before the next build.
fn build(
    building: &Building<'_>,
    steps: &Steps<'_, '_, ReleasePublish>,
    ports: &mut Ports<'_>,
    built: &mut BTreeMap<LogicalName, Built>,
) -> Result<(), StepError> {
    let snapshot = building.snapshot;
    for (name, artifact) in snapshot.definition.sections().artifacts() {
        if let Some(cancel) = steps.cancel_requested()? {
            return Err(StepError::Cancelled(cancel));
        }
        let scratch = steps.workspace().join("build").join(name.as_str());
        std::fs::create_dir_all(&scratch).map_err(|error| {
            StepError::Failed(format!("cannot create {}: {error}", scratch.display()))
        })?;
        let request = BuildRequest {
            operation: steps.operation(),
            artifact: name,
            source: artifact.source(),
            sources: &snapshot.directory,
            inventory: &snapshot.inventory,
            reuse: building.reuse,
            no_cache: building.no_cache,
            scratch: &scratch,
        };
        let outcome = ports
            .artifacts
            .build(&request, ports.work)
            .map_err(|error| StepError::backend(error, steps.cancel_requested().ok().flatten()))?;
        let image = outcome.identity.image_digest();
        ports.work.note(&if outcome.reused {
            let by = building.host.get(&image).map_or_else(
                || "an earlier publish".to_owned(),
                |op| format!("operation {op}"),
            );
            format!("artifact {name}: unchanged; image {image}, built by {by}")
        } else {
            format!(
                "artifact {name}: built image {image}, content {}",
                outcome.identity.content()
            )
        });
        built.insert(name.clone(), outcome);
    }
    Ok(())
}

/// What a publish built before it records the Release.
struct Publication {
    release: ReleaseId,
    snapshot: Snapshot,
    artifacts: BTreeMap<LogicalName, Built>,
    /// Recorded images of these contents that the host no longer has.
    missing: BTreeSet<Digest>,
}

/// Store the Release with the next sequence, and the Project's registration
/// on its first publish, together with the outcome.
fn record(
    command: &ReleasePublish,
    scope: Scope,
    publication: Publication,
    steps: Steps<'_, '_, ReleasePublish>,
) -> Result<(), StepError> {
    let Publication {
        release,
        snapshot,
        artifacts,
        missing,
    } = publication;
    let now = steps.now();
    let by = steps.operation();
    let project = scope.project_id();
    steps.record(|tx| {
        // The Project numbers its own Releases and gives no number twice
        // (D35); its first publish registers it with number 1.
        let sequence = if let Some(mut registration) = projects::get(tx, project)? {
            let sequence = registration.number_next()?;
            projects::save_numbering(tx, &registration)?;
            sequence
        } else {
            let registration = ProjectRegistration::new(project, command.project_name.clone(), now);
            projects::insert(tx, &registration)?;
            registration.newest_sequence()
        };
        let mut used = BTreeMap::new();
        for (name, built) in artifacts {
            let identity = super::images::identity_of(tx, &name, built, &missing, by)?;
            used.insert(name, identity);
        }
        let record = ReleaseRecord {
            id: release,
            project_id: project,
            sequence,
            source: snapshot.inventory.source().clone(),
            package: command.package.digest(),
            definition: snapshot.definition,
            artifacts: used,
            created_at: now,
            created_by: by,
        };
        releases::insert(tx, &Release::restore(record)?)?;
        Ok(release)
    })
}

/// Remove a Release that no Revision uses, in the transaction that checks
/// the use, with the images no other Release references (invariant 7, D22);
/// then remove those images natively. An interruption after the transaction
/// leaves them to the next collection.
pub(super) fn remove(
    command: &ReleaseRemove,
    mut steps: Steps<'_, '_, ReleaseRemove>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let by = steps.operation();
    let mut removed = None;
    steps.intend(|tx| {
        let release = releases::get(tx, command.release)?.ok_or_else(|| {
            StepError::Refused(format!("Release {} no longer exists", command.release))
        })?;
        if !revisions::users(tx, release.id())?.is_empty() {
            return Err(RuleError::ReleaseInUse(release.id()).into());
        }
        releases::delete(tx, &release, by)?;
        let images = images::delete_unreferenced(tx)?;
        removed = Some(RemovedRelease {
            release: release.id(),
            sequence: release.sequence(),
            version: release.definition().version().clone(),
            images: super::count(images),
        });
        Ok(())
    })?;
    let removed = removed.ok_or_else(|| StepError::Failed("no Release removed".to_owned()))?;
    super::images::collect(&steps, ports)?;
    steps.record(|_| Ok(removed))
}
