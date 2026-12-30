use super::release::check_free_space;
use crate::{
    pipeline::{Accepted, Pipeline, Ports, RunOutcome, StepError},
    store::{
        changes, projects, releases,
        testing::{Fixture, MANIFEST, PROJECT, registration},
    },
    testing::{FakeArtifacts, FakeDefinitions, FakeWork, FixedClock, source_archive},
};
use vsdeploy_backend::BackendError;
use vsdeploy_domain::{
    Digest, LogicalName, OperationId, ProjectId, ReleaseId, ReleaseSequence, Version,
    change::ChangedObject,
    operation::{OperationResult, OperationState, command::ReleasePublish},
    payload::Payload,
    release::ArtifactIdentity,
};
use vsdeploy_protocol::{PUBLISH_MIN_FREE_BYTES, Submission};

struct Publish {
    fixture: Fixture,
    artifacts: FakeArtifacts,
    definitions: FakeDefinitions,
    /// The next publishes build without recorded builds (D24).
    no_cache: bool,
}
impl Publish {
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            artifacts: FakeArtifacts::default(),
            definitions: FakeDefinitions::default(),
            no_cache: false,
        }
    }

    /// Store `archive` as the session does, accept the publish and run it.
    fn run(
        &mut self,
        project: ProjectId,
        name: &str,
        archive: Option<&[u8]>,
    ) -> (OperationId, OperationState) {
        let bytes = source_archive(project, MANIFEST);
        let archive = archive.unwrap_or(&bytes);
        let package = Payload::of(archive).unwrap();
        let operation = OperationId::generate();
        crate::store::testing::put(
            &mut self.fixture.store,
            vsdeploy_domain::payload::Content::SourceArchive(package),
            archive,
        );
        let submission = Submission {
            step_of: None,
            operation,
            expected_project: Some(PROJECT),
            request: ReleasePublish {
                project_name: name.parse().unwrap(),
                package,
                no_cache: self.no_cache,
            }
            .into(),
        };
        let mut pipeline = Pipeline::new(
            &mut self.fixture.store,
            &FixedClock,
            Version::new("0.8.0").unwrap(),
        );
        let Accepted::Launch { lock, .. } = pipeline.accept(&submission).unwrap() else {
            panic!("expected a launch");
        };
        drop(lock);
        let mut work = FakeWork::default();
        let mut ports = Ports {
            artifacts: &self.artifacts,
            definitions: &self.definitions,
            quiescence: &crate::testing::FakeQuiescence::default(),
            deploy: None,
            work: &mut work,
        };
        let RunOutcome::Finished(state) = pipeline.run(operation, &mut ports).unwrap() else {
            panic!("expected a finished run");
        };
        assert!(!self.fixture.store.root().workspace(operation).exists());
        (operation, state)
    }

    fn releases(&self) -> Vec<(ReleaseId, ReleaseSequence)> {
        let snapshot = self.fixture.store.read().unwrap();
        releases::page(&snapshot, PROJECT, None, 100)
            .unwrap()
            .iter()
            .map(|release| (release.id(), release.sequence()))
            .collect()
    }
}

fn failure(state: &OperationState) -> &str {
    match state {
        OperationState::Failed { error, .. } => error.as_str(),
        other @ (OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. }) => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn a_publish_builds_every_artifact_and_records_the_release_with_its_project() {
    let mut publish = Publish::new();
    let (operation, state) = publish.run(PROJECT, "fixture", None);
    let OperationState::Succeeded {
        result: OperationResult::Release(id),
    } = state
    else {
        panic!("expected a Release, got {state:?}");
    };
    assert_eq!(publish.releases(), [(id, ReleaseSequence::new(1))]);
    let app = LogicalName::new("app").unwrap();
    assert_eq!(
        *publish.artifacts.built.borrow(),
        [(operation, app.clone())]
    );
    let snapshot = publish.fixture.store.read().unwrap();
    let release = releases::get(&snapshot, id).unwrap().unwrap();
    assert_eq!(release.created_by(), operation);
    assert_eq!(
        release.artifacts()[&app],
        ArtifactIdentity::new(publish.artifacts.on_host()[0], Digest::of(b"app"))
    );
    assert_eq!(
        projects::get(&snapshot, PROJECT)
            .unwrap()
            .unwrap()
            .name()
            .as_str(),
        "fixture"
    );
    let objects: Vec<_> = changes::page(&snapshot, PROJECT, 0, 500)
        .unwrap()
        .into_iter()
        .map(|record| record.object)
        .collect();
    let op = ChangedObject::Operation(operation);
    assert_eq!(objects, [op, op, op, op, ChangedObject::Release(id), op]);
    drop(snapshot);

    let (_, second) = publish.run(PROJECT, "fixture", None);
    assert!(matches!(second, OperationState::Succeeded { .. }));
    assert_eq!(publish.releases()[0].1, ReleaseSequence::new(2));
}

#[test]
fn refusals_before_the_build_leave_nothing_behind() {
    let mut publish = Publish::new();
    let (_, state) = publish.run(PROJECT, "other", None);
    assert!(
        failure(&state).contains("the manifest names the Project"),
        "{state:?}"
    );
    let foreign = source_archive(ProjectId::generate(), MANIFEST);
    let (_, state) = publish.run(PROJECT, "fixture", Some(&foreign));
    assert!(failure(&state).contains("belongs to Project"), "{state:?}");
    let (_, state) = publish.run(PROJECT, "fixture", Some(b"not a tar archive"));
    assert!(failure(&state).contains("source"), "{state:?}");
    publish.definitions.refuse = true;
    let (_, state) = publish.run(PROJECT, "fixture", None);
    assert_eq!(failure(&state), "FROM must name a pinned image");
    assert!(publish.artifacts.built.borrow().is_empty());
    let left = publish.releases();
    assert!(left.is_empty(), "{left:?}");
    let snapshot = publish.fixture.store.read().unwrap();
    assert!(projects::get(&snapshot, PROJECT).unwrap().is_none());
}

#[test]
fn a_registered_project_keeps_its_name() {
    let mut publish = Publish::new();
    let mut tx = publish.fixture.store.write().unwrap();
    projects::insert(&mut tx, &registration()).unwrap();
    tx.commit().unwrap();
    let renamed = MANIFEST.replace("name = \"fixture\"", "name = \"renamed\"");
    let archive = source_archive(PROJECT, &renamed);
    let (_, state) = publish.run(PROJECT, "renamed", Some(&archive));
    assert!(failure(&state).contains("registered as"), "{state:?}");
}

#[test]
fn a_failed_build_records_no_release() {
    let mut publish = Publish::new();
    publish
        .artifacts
        .fail
        .set(Some(BackendError::failed("building an image")));
    let (_, state) = publish.run(PROJECT, "fixture", None);
    assert_eq!(
        failure(&state),
        "building an image failed; see the operation log"
    );
    let left = publish.releases();
    assert!(left.is_empty(), "{left:?}");
    let left = publish.artifacts.on_host();
    assert!(left.is_empty(), "{left:?}");
}

impl Publish {
    fn image(&self, release: ReleaseId) -> Digest {
        let snapshot = self.fixture.store.read().unwrap();
        let release = releases::get(&snapshot, release).unwrap().unwrap();
        release.artifacts()[&LogicalName::new("app").unwrap()].image_digest()
    }
    fn release(state: &OperationState) -> ReleaseId {
        let OperationState::Succeeded {
            result: OperationResult::Release(id),
        } = state
        else {
            panic!("expected a Release, got {state:?}");
        };
        *id
    }
}

/// D24: a publish whose build inputs did not change reuses the recorded
/// image without a build; `no_cache` builds again.
#[test]
fn unchanged_build_inputs_reuse_the_recorded_image() {
    let mut publish = Publish::new();
    let first = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    let second = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    assert_eq!(publish.image(second), publish.image(first));
    let protected = publish.artifacts.protected.borrow().clone();
    assert_eq!(protected, [publish.image(first)], "also one built before");
    assert_eq!(publish.artifacts.built.borrow().len(), 1, "built once");
    assert_eq!(publish.artifacts.reused.borrow().len(), 1);
    assert_eq!(publish.artifacts.on_host().len(), 1);
    let snapshot = publish.fixture.store.read().unwrap();
    assert_eq!(crate::store::images::builds(&snapshot).unwrap().len(), 1);
    drop(snapshot);
    publish.no_cache = true;
    publish.run(PROJECT, "fixture", None);
    assert_eq!(publish.artifacts.built.borrow().len(), 2, "no cache builds");
    // Other sources make another key, so the artifact is built.
    publish.no_cache = false;
    let changed = MANIFEST.replace("version = \"1.0.0\"", "version = \"1.0.1\"");
    assert_ne!(changed, MANIFEST);
    let archive = source_archive(PROJECT, &changed);
    publish.run(PROJECT, "fixture", Some(&archive));
    assert_eq!(publish.artifacts.built.borrow().len(), 3);
}

/// D22: the same content is one image; the copy a later publish built is
/// collected by the next publish, once its operation has finished.
#[test]
fn releases_with_the_same_content_share_one_image() {
    let mut publish = Publish::new();
    publish.no_cache = true;
    let first = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    let shared = publish.image(first);
    let second = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    assert_eq!(publish.image(second), shared);
    let duplicate = publish.artifacts.on_host()[1];
    assert_ne!(duplicate, shared);
    publish.run(PROJECT, "fixture", None);
    assert_eq!(*publish.artifacts.removed.borrow(), [duplicate]);
    assert_eq!(publish.artifacts.on_host()[0], shared);
}

/// A recorded image the host lost is replaced by the new build, for every
/// Release of that content.
#[test]
fn a_lost_image_is_replaced_by_the_next_build_of_its_content() {
    let mut publish = Publish::new();
    let first = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    publish.artifacts.host.borrow_mut().clear();
    let second = Publish::release(&publish.run(PROJECT, "fixture", None).1);
    let rebuilt = publish.artifacts.on_host()[0];
    assert_eq!(publish.image(second), rebuilt);
    assert_eq!(publish.image(first), rebuilt);
}

/// A Release removal may delete the image a publish chose to reuse before
/// the publish records; the publish then fails instead of naming a missing
/// image.
#[test]
fn a_reused_image_must_still_be_recorded() {
    let mut fixture = Fixture::new();
    let identity = ArtifactIdentity::new(Digest::of(b"image"), Digest::of(b"content"));
    let reused = vsdeploy_backend::Built {
        identity,
        key: Some(Digest::of(b"key")),
        reused: true,
    };
    let app = LogicalName::new("app").unwrap();
    let none = std::collections::BTreeSet::new();
    let operation = crate::store::testing::publish(&fixture.info());
    let by = operation.id();
    let mut tx = fixture.store.write().unwrap();
    crate::store::operations::insert(&mut tx, &operation).unwrap();
    let error = super::images::identity_of(&mut tx, &app, reused, &none, by).unwrap_err();
    assert!(
        error.to_string().contains("removed while this publish ran"),
        "{error}"
    );
    crate::store::images::put(&mut tx, identity, by).unwrap();
    assert_eq!(
        super::images::identity_of(&mut tx, &app, reused, &none, by).unwrap(),
        identity
    );
    assert_eq!(
        crate::store::images::made_by(&tx, identity.content()).unwrap(),
        Some(by)
    );
    let builds = crate::store::images::builds(&tx).unwrap();
    assert_eq!(builds.get(&Digest::of(b"key")), Some(&identity));
}

#[test]
fn publication_needs_free_space() {
    assert!(check_free_space(PUBLISH_MIN_FREE_BYTES).is_ok());
    let error = check_free_space(PUBLISH_MIN_FREE_BYTES - 1).unwrap_err();
    assert!(matches!(error, StepError::Refused(text) if text.contains("2048 MiB")));
}
