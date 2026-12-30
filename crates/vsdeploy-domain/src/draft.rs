//! The Draft aggregate: a configuration being edited on the server for one
//! Release. Not used by the first release (configuration arrives whole through
//! `RevisionCreate`); kept with its tests for the next stage, and its commit goes
//! through the same [`Revision::create`] rule (docs/extensions.md).
use crate::{
    id::{DraftId, InstallationId, OperationId, ReleaseId, ResourceId, RevisionId},
    installation::Installation,
    release::Release,
    revision::{Base, NewRevision, Revision},
    rule::RuleError,
    value::{ConfigName, Digest, DraftGeneration, Timestamp},
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftState {
    Open,
    Committed { revision: RevisionId },
    Discarded,
}

/// Facts a Commit needs besides the Draft and its Installation.
#[derive(Clone, Debug)]
pub struct Commit<'a> {
    pub expected: DraftGeneration,
    pub release: &'a Release,
    pub revision_id: RevisionId,
    /// The new Revision's settings; the Draft holds only files.
    pub settings: crate::settings::NextSettings,
    /// The settings of the newest Revision before it.
    pub settings_before: Option<crate::settings::InstallationSettings>,
    pub at: Timestamp,
    pub operation: OperationId,
}

/// The persisted form of a [`Draft`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRecord {
    pub id: DraftId,
    pub installation_id: InstallationId,
    pub release_id: ReleaseId,
    pub generation: DraftGeneration,
    pub derived_from: Option<RevisionId>,
    /// Config files by name; payloads are stored separately by digest.
    pub files: BTreeMap<ConfigName, Digest>,
    pub state: DraftState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft(DraftRecord);
impl Draft {
    /// Every combination of fields is a Draft that edits can produce.
    pub fn restore(record: DraftRecord) -> Self {
        Self(record)
    }
    pub fn to_record(&self) -> DraftRecord {
        self.0.clone()
    }
    /// An empty Draft at generation 0 for a Release of the Installation's Project.
    pub fn create(
        id: DraftId,
        installation: &Installation,
        release: &Release,
    ) -> Result<Self, RuleError> {
        installation.ensure_active()?;
        if release.project_id() != installation.project_id() {
            return Err(RuleError::WrongRelease(release.id()));
        }
        Ok(Self(DraftRecord {
            id,
            installation_id: installation.id(),
            release_id: release.id(),
            generation: DraftGeneration::INITIAL,
            derived_from: None,
            files: BTreeMap::new(),
            state: DraftState::Open,
        }))
    }
    /// A Draft that starts with the configuration of a Revision of the same
    /// Installation. Files the new Release does not declare are copied too:
    /// [`Draft::undeclared`] lists them, and Commit refuses until they are
    /// removed, so nothing disappears silently.
    pub fn copy_from(
        id: DraftId,
        installation: &Installation,
        release: &Release,
        revision: &Revision,
    ) -> Result<Self, RuleError> {
        if revision.installation_id() != installation.id() {
            return Err(RuleError::WrongInstallation(installation.id()));
        }
        let mut draft = Self::create(id, installation, release)?;
        draft.0.derived_from = Some(revision.id());
        draft.0.files.clone_from(revision.config());
        Ok(draft)
    }
    pub fn id(&self) -> DraftId {
        self.0.id
    }
    pub fn installation_id(&self) -> InstallationId {
        self.0.installation_id
    }
    pub fn release_id(&self) -> ReleaseId {
        self.0.release_id
    }
    pub fn generation(&self) -> DraftGeneration {
        self.0.generation
    }
    pub fn derived_from(&self) -> Option<RevisionId> {
        self.0.derived_from
    }
    pub fn files(&self) -> &BTreeMap<ConfigName, Digest> {
        &self.0.files
    }
    pub fn state(&self) -> &DraftState {
        &self.0.state
    }
    /// Files the Release does not declare; Commit refuses while any remain.
    pub fn undeclared<'a>(&'a self, release: &'a Release) -> impl Iterator<Item = &'a ConfigName> {
        let declared = release.definition().sections().configs();
        self.0
            .files
            .keys()
            .filter(move |name| !declared.contains_key(*name))
    }

    fn expect_open(&self, expected: DraftGeneration) -> Result<(), RuleError> {
        if self.0.state != DraftState::Open {
            return Err(RuleError::DraftNotOpen);
        }
        if expected != self.0.generation {
            return Err(RuleError::GenerationMismatch {
                expected,
                actual: self.0.generation,
            });
        }
        Ok(())
    }

    fn advance(&mut self) -> Result<DraftGeneration, RuleError> {
        self.0.generation = self
            .0
            .generation
            .next()
            .ok_or(RuleError::GenerationExhausted)?;
        Ok(self.0.generation)
    }

    /// Put one file the Release declares, at the expected generation; returns
    /// the new generation.
    pub fn put(
        &mut self,
        expected: DraftGeneration,
        release: &Release,
        name: ConfigName,
        content: Digest,
    ) -> Result<DraftGeneration, RuleError> {
        self.expect_open(expected)?;
        if release.id() != self.0.release_id {
            return Err(RuleError::WrongRelease(self.0.release_id));
        }
        if !release
            .definition()
            .sections()
            .configs()
            .contains_key(&name)
        {
            return Err(RuleError::ConfigNotDeclared(name));
        }
        let generation = self.advance()?;
        self.0.files.insert(name, content);
        Ok(generation)
    }

    /// Remove one file at the expected generation; returns the new generation.
    pub fn remove(
        &mut self,
        expected: DraftGeneration,
        name: &ConfigName,
    ) -> Result<DraftGeneration, RuleError> {
        self.expect_open(expected)?;
        if !self.0.files.contains_key(name) {
            return Err(RuleError::ConfigAbsent(name.clone()));
        }
        let generation = self.advance()?;
        self.0.files.remove(name);
        Ok(generation)
    }

    pub fn discard(&mut self, expected: DraftGeneration) -> Result<(), RuleError> {
        self.expect_open(expected)?;
        self.0.state = DraftState::Discarded;
        Ok(())
    }

    /// Check the configuration against the Release, reserve new resources,
    /// create the Revision and mark the Draft committed. The caller stores all
    /// of it in one transaction.
    pub fn commit(
        &mut self,
        commit: Commit<'_>,
        installation: &mut Installation,
        new_resource_id: impl FnMut() -> ResourceId,
    ) -> Result<Revision, RuleError> {
        self.expect_open(commit.expected)?;
        if installation.id() != self.0.installation_id {
            return Err(RuleError::WrongInstallation(installation.id()));
        }
        if commit.release.id() != self.0.release_id {
            return Err(RuleError::WrongRelease(self.0.release_id));
        }
        let revision = Revision::create(
            NewRevision {
                id: commit.revision_id,
                release: commit.release,
                config: self.0.files.clone(),
                settings: commit.settings,
                settings_before: commit.settings_before,
                base: Base::Unchecked,
                derived_from: self.0.derived_from,
                copied_from: None,
                at: commit.at,
                operation: commit.operation,
            },
            installation,
            new_resource_id,
        )?;
        self.0.state = DraftState::Committed {
            revision: commit.revision_id,
        };
        Ok(revision)
    }
}

#[cfg(test)]
#[path = "draft_tests.rs"]
pub(crate) mod tests;
