//! Project registration and immutable Releases.
use crate::{
    id::{OperationId, ProjectId, ReleaseId},
    manifest::ProjectDefinition,
    rule::RuleError,
    value::{Digest, LogicalName, ProjectName, ReleaseSequence, Timestamp, ValueError, Version},
};
use std::{collections::BTreeMap, fmt};

/// A Project in a Store: its first registered name and the numbers of its
/// Releases. Created by the first successful publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRegistration {
    project_id: ProjectId,
    name: ProjectName,
    registered_at: Timestamp,
    newest_sequence: ReleaseSequence,
}
impl ProjectRegistration {
    /// The registration a Project's first publish makes; that Release is
    /// number 1.
    pub fn new(project_id: ProjectId, name: ProjectName, registered_at: Timestamp) -> Self {
        Self {
            project_id,
            name,
            registered_at,
            newest_sequence: ReleaseSequence::FIRST,
        }
    }
    /// A stored registration with the newest Release number it gave.
    pub fn restore(
        project_id: ProjectId,
        name: ProjectName,
        registered_at: Timestamp,
        newest_sequence: ReleaseSequence,
    ) -> Self {
        Self {
            project_id,
            name,
            registered_at,
            newest_sequence,
        }
    }
    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }
    pub fn name(&self) -> &ProjectName {
        &self.name
    }
    pub fn registered_at(&self) -> Timestamp {
        self.registered_at
    }
    /// The newest Release number given; removing Releases never lowers it.
    pub fn newest_sequence(&self) -> ReleaseSequence {
        self.newest_sequence
    }
    /// The number of the Project's next Release. A number is given once and
    /// never again, also after the newest Release is removed (D35), so one
    /// number names one Release in every history.
    pub fn number_next(&mut self) -> Result<ReleaseSequence, RuleError> {
        let next = self
            .newest_sequence
            .next()
            .ok_or(RuleError::InvalidRecord("Project"))?;
        self.newest_sequence = next;
        Ok(next)
    }
    /// Renaming is a later feature: a request with another local name is refused.
    pub fn check_name(&self, requested: &ProjectName) -> Result<(), RuleError> {
        if &self.name == requested {
            return Ok(());
        }
        Err(RuleError::ProjectNameMismatch {
            registered: self.name.clone(),
            requested: requested.clone(),
        })
    }
}

/// What `git rev-parse --local-env-vars` lists: variables that point Git
/// at another repository, index or configuration than the one of the
/// directory it runs for. A command started from a Git hook or an editor
/// inherits them, and `git -C` alone does not override them, so whoever runs
/// Git removes them.
pub const GIT_REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// A Git commit ID: 40 (SHA-1) or 64 (SHA-256) lowercase hexadecimal characters.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GitCommit(String);
impl GitCommit {
    pub fn new(value: &str) -> Result<Self, ValueError> {
        let hex = value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
        if !hex || !matches!(value.len(), 40 | 64) {
            return Err(ValueError::new(
                "Git commit",
                "expected 40 or 64 lowercase hexadecimal characters",
            ));
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for GitCommit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Debug for GitCommit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GitCommit({})", self.0)
    }
}
impl std::str::FromStr for GitCommit {
    type Err = ValueError;
    fn from_str(value: &str) -> Result<Self, ValueError> {
        Self::new(value)
    }
}
impl serde::Serialize for GitCommit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("GitCommit", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for GitCommit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("GitCommit", deserializer)
    }
}

/// Where the published sources came from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SourceProvenance {
    Directory,
    Git { commit: GitCommit },
}

/// The identity of an artifact (D22): its content (layers and configuration
/// without vsd's labels) and the one native image of the Store that holds it.
/// Releases with the same content share that image; a Release records
/// identities, never where an image was built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactIdentity {
    image: Digest,
    content: Digest,
}
impl ArtifactIdentity {
    pub fn new(image: Digest, content: Digest) -> Self {
        Self { image, content }
    }
    /// The native image ID, which the backend runs.
    pub fn image_digest(&self) -> Digest {
        self.image
    }
    pub fn content(&self) -> Digest {
        self.content
    }
}

/// The persisted form of a [`Release`]; publication builds one as well.
#[derive(Clone, Debug)]
pub struct ReleaseRecord {
    pub id: ReleaseId,
    pub project_id: ProjectId,
    pub sequence: ReleaseSequence,
    pub source: SourceProvenance,
    pub package: Digest,
    pub definition: ProjectDefinition,
    pub artifacts: BTreeMap<LogicalName, ArtifactIdentity>,
    pub created_at: Timestamp,
    pub created_by: OperationId,
}

/// An immutable published version of a Project. It exists only after a
/// complete publish and never changes; `release remove` deletes it in one
/// transaction.
#[derive(Clone, Debug)]
pub struct Release(ReleaseRecord);
impl Release {
    /// Every artifact the definition declares has exactly one built identity.
    /// Publication and loading both go through this check.
    pub fn restore(record: ReleaseRecord) -> Result<Self, RuleError> {
        if !record
            .artifacts
            .keys()
            .eq(record.definition.sections().artifacts().keys())
        {
            return Err(RuleError::ArtifactIdentities);
        }
        Ok(Self(record))
    }
    pub fn to_record(&self) -> ReleaseRecord {
        self.0.clone()
    }
    pub fn id(&self) -> ReleaseId {
        self.0.id
    }
    pub fn project_id(&self) -> ProjectId {
        self.0.project_id
    }
    pub fn sequence(&self) -> ReleaseSequence {
        self.0.sequence
    }
    /// Display only; the downgrade guard uses [`Release::sequence`].
    pub fn version(&self) -> &Version {
        self.0.definition.version()
    }
    pub fn source(&self) -> &SourceProvenance {
        &self.0.source
    }
    pub fn package(&self) -> Digest {
        self.0.package
    }
    pub fn definition(&self) -> &ProjectDefinition {
        &self.0.definition
    }
    pub fn artifacts(&self) -> &BTreeMap<LogicalName, ArtifactIdentity> {
        &self.0.artifacts
    }
    pub fn created_at(&self) -> Timestamp {
        self.0.created_at
    }
    pub fn created_by(&self) -> OperationId {
        self.0.created_by
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_release_needs_one_identity_per_declared_artifact() {
        let definition = testing::definition();
        let mut new = testing::new_release(&definition);
        assert_eq!(
            Release::restore(new.clone()).unwrap().version().as_str(),
            "1.0.0"
        );
        new.artifacts.clear();
        assert_eq!(
            Release::restore(new.clone()).unwrap_err(),
            RuleError::ArtifactIdentities
        );
        new.artifacts.insert(
            LogicalName::new("other").unwrap(),
            ArtifactIdentity::new(Digest::of(b"other"), Digest::of(b"content")),
        );
        assert_eq!(
            Release::restore(new).unwrap_err(),
            RuleError::ArtifactIdentities
        );
    }

    #[test]
    fn the_registered_name_must_match_until_rename_exists() {
        let name = ProjectName::new("app").unwrap();
        let registration = ProjectRegistration::new(
            ProjectId::generate(),
            name.clone(),
            Timestamp::from_unix_millis(1),
        );
        assert!(registration.check_name(&name).is_ok());
        let other = ProjectName::new("renamed").unwrap();
        assert!(matches!(
            registration.check_name(&other),
            Err(RuleError::ProjectNameMismatch { .. })
        ));
    }

    /// D35: a Project numbers its own Releases and gives no number twice.
    #[test]
    fn a_project_numbers_its_releases_and_never_gives_a_number_again() {
        let mut registration = ProjectRegistration::new(
            ProjectId::generate(),
            ProjectName::new("app").unwrap(),
            Timestamp::from_unix_millis(1),
        );
        assert_eq!(registration.newest_sequence(), ReleaseSequence::FIRST);
        assert_eq!(registration.number_next().unwrap(), ReleaseSequence::new(2));
        // Removing Release 2 changes nothing here: the next one is 3.
        assert_eq!(registration.number_next().unwrap(), ReleaseSequence::new(3));
        let mut last = ProjectRegistration::restore(
            registration.project_id(),
            registration.name().clone(),
            registration.registered_at(),
            ReleaseSequence::new(u64::MAX),
        );
        assert!(last.number_next().is_err());
    }

    #[test]
    fn git_commits_are_full_object_ids() {
        assert!(GitCommit::new(&"a".repeat(40)).is_ok());
        assert!(GitCommit::new(&"a".repeat(64)).is_ok());
        for invalid in ["", "abc", &"A".repeat(40), &"a".repeat(41)] {
            assert!(GitCommit::new(invalid).is_err(), "{invalid}");
        }
    }
}
