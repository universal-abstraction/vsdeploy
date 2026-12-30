//! The Store's images on the host (D22, D24): which recorded image a built
//! artifact uses, which recorded builds can be reused, and the collection
//! that removes what no record names. Publish and Release removal use these
//! and nothing else to decide which images go.
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{StoreError, Tx, images, operations},
};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_backend::{Built, StoredImage};
use vsdeploy_domain::{
    Digest, LogicalName, OperationId,
    operation::{Command, command::ReleasePublish},
    release::ArtifactIdentity,
};

/// Remove the Store's images that no record names and no unfinished
/// operation built (D22): what a failed, interrupted or deduplicated publish
/// or a removed Release left. The native list is read first, so an image
/// recorded meanwhile is in the records read after it. The images that
/// records do name are protected from other cleanups. Answers the images
/// left on the host with the operations that built them.
pub(super) fn collect<C: Command>(
    steps: &Steps<'_, '_, C>,
    ports: &mut Ports<'_>,
) -> Result<BTreeMap<Digest, OperationId>, StepError> {
    let listed = ports.artifacts.list(ports.work)?;
    let (recorded, running) =
        steps.read(|db| Ok((images::all(db)?, operations::unfinished_ids(db)?)))?;
    let (unused, kept): (Vec<&StoredImage>, Vec<&StoredImage>) = listed
        .iter()
        .partition(|image| !recorded.contains(&image.image) && !running.contains(&image.operation));
    let used: Vec<Digest> = kept
        .iter()
        .map(|image| image.image)
        .filter(|image| recorded.contains(image))
        .collect();
    ports.artifacts.protect(&used, ports.work)?;
    let kept = kept
        .into_iter()
        .map(|image| (image.image, image.operation))
        .collect();
    if unused.is_empty() {
        return Ok(kept);
    }
    let unused: Vec<Digest> = unused.into_iter().map(|image| image.image).collect();
    ports
        .work
        .note(&format!("removing {} images no Release uses", unused.len()));
    ports.artifacts.remove(&unused, ports.work)?;
    Ok(kept)
}

/// Remove the images a publish built and did not record because it failed;
/// a failure to remove them is only noted, the next collection retries.
pub(super) fn discard(images: &[Digest], ports: &mut Ports<'_>) {
    if images.is_empty() {
        return;
    }
    ports.work.note("removing the images built by this publish");
    if let Err(removal) = ports.artifacts.remove(images, ports.work) {
        ports.work.note(&format!("cannot remove them: {removal}"));
    }
}

/// The recorded build keys whose image the host has.
pub(super) fn reusable(
    steps: &Steps<'_, '_, ReleasePublish>,
    host: &BTreeMap<Digest, OperationId>,
) -> Result<BTreeMap<Digest, ArtifactIdentity>, StepError> {
    let mut builds = steps.read(|db| images::builds(db))?;
    builds.retain(|_, identity| host.contains_key(&identity.image_digest()));
    Ok(builds)
}

/// Recorded images of the built contents that are no longer on the host:
/// the new image replaces them.
pub(super) fn missing(
    built: &BTreeMap<LogicalName, Built>,
    steps: &Steps<'_, '_, ReleasePublish>,
    ports: &mut Ports<'_>,
) -> Result<BTreeSet<Digest>, StepError> {
    let recorded: Vec<Digest> = steps.read(|db| {
        let mut recorded = Vec::new();
        for built in built.values().filter(|built| !built.reused) {
            recorded.extend(images::get(db, built.identity.content())?);
        }
        Ok(recorded)
    })?;
    if recorded.is_empty() {
        return Ok(BTreeSet::new());
    }
    let present: BTreeSet<Digest> = ports
        .artifacts
        .list(ports.work)?
        .iter()
        .map(|image| image.image)
        .collect();
    Ok(recorded
        .into_iter()
        .filter(|image| !present.contains(image))
        .collect())
}

/// The identity a Release records for one artifact, and its build key. A
/// reused image must still be recorded: a Release removal may have deleted
/// it after the publish chose it.
pub(in crate::operations) fn identity_of(
    tx: &mut Tx<'_>,
    name: &LogicalName,
    built: Built,
    missing: &BTreeSet<Digest>,
    by: OperationId,
) -> Result<ArtifactIdentity, StepError> {
    let identity = if built.reused {
        let image = built.identity.image_digest();
        if images::get(tx, built.identity.content())? != Some(image) {
            return Err(StepError::Failed(format!(
                "image {image} of artifact {name} was removed while this publish ran; publish again"
            )));
        }
        built.identity
    } else {
        adopt(tx, built.identity, missing, by)?
    };
    if let Some(key) = built.key {
        images::put_build(tx, key, identity.content())?;
    }
    Ok(identity)
}

/// The image a Release uses for `built`'s content: the recorded one while
/// the host has it, otherwise `built`, which is recorded (D22).
fn adopt(
    tx: &mut Tx<'_>,
    built: ArtifactIdentity,
    missing: &BTreeSet<Digest>,
    by: OperationId,
) -> Result<ArtifactIdentity, StoreError> {
    match images::get(tx, built.content())? {
        Some(image) if !missing.contains(&image) => {
            Ok(ArtifactIdentity::new(image, built.content()))
        }
        Some(_) | None => {
            images::put(tx, built, by)?;
            Ok(built)
        }
    }
}
