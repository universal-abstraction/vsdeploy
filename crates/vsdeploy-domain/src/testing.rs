//! Shared fixtures of the unit tests.
use crate::{
    Digest, InstallationName, LogicalName, OperationId, ProjectId, ReleaseId, ReleaseSequence,
    Timestamp,
    installation::Installation,
    manifest::{ProjectDefinition, ProjectManifest},
    release::{ArtifactIdentity, Release, ReleaseRecord, SourceProvenance},
};

pub(crate) const MANIFEST: &str = r#"schema = 4

[project]
name = "fixture"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
pull = "pinned"
memory = "1G"
cpus = 0.5

[services.app]
artifact = "app"
configs = { "settings.json" = "/config/settings.json" }
volumes = { data = "/data" }
depends_on = ["db"]
limits = { memory = "128m" }

[services.db]
on_change = "confirm"
artifact = "app"
limits = { memory = "128m" }

[configs."settings.json"]
example = "config/settings.json.example"

[configs."optional.env"]
example = "config/optional.env.example"
required = false

[resources.data]
storage = { type = "volume" }
"#;

pub(crate) fn definition() -> ProjectDefinition {
    ProjectManifest::parse(MANIFEST.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap()
}

pub(crate) fn at(millis: u64) -> Timestamp {
    Timestamp::from_unix_millis(millis)
}

pub(crate) fn new_release(definition: &ProjectDefinition) -> ReleaseRecord {
    ReleaseRecord {
        id: ReleaseId::generate(),
        project_id: PROJECT,
        sequence: ReleaseSequence::new(1),
        source: SourceProvenance::Directory,
        package: Digest::of(b"package"),
        definition: definition.clone(),
        artifacts: [(
            LogicalName::new("app").unwrap(),
            ArtifactIdentity::new(Digest::of(b"image"), Digest::of(b"content")),
        )]
        .into(),
        created_at: at(1),
        created_by: OperationId::generate(),
    }
}

pub(crate) const PROJECT: ProjectId = ProjectId::from_uuid(uuid::Uuid::from_u128(
    0x0123_4567_89ab_4def_8123_4567_89ab_cdef,
));

pub(crate) fn release(sequence: u64, manifest: &str) -> Release {
    let definition = ProjectManifest::parse(manifest.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let mut new = new_release(&definition);
    new.sequence = ReleaseSequence::new(sequence);
    Release::restore(new).unwrap()
}

pub(crate) fn installation() -> Installation {
    Installation::create(
        crate::InstallationId::generate(),
        PROJECT,
        InstallationName::new("main").unwrap(),
        OperationId::generate(),
    )
}

pub(crate) fn name(value: &str) -> LogicalName {
    LogicalName::new(value).unwrap()
}
