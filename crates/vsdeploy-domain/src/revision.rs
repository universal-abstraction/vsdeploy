//! Immutable Revisions: one Release with one configuration and its resource
//! bindings, for one Installation. [`Revision::create`] is the one rule that
//! makes them, whoever assembled the files (`config apply` now, a server Draft
//! later).
use crate::{
    attachment,
    id::{InstallationId, OperationId, ReleaseId, ResourceId, RevisionId},
    installation::Installation,
    release::Release,
    rule::RuleError,
    settings::{DeclaredSettings, InstallationSettings, NextSettings},
    value::{ConfigName, Digest, LogicalName, RevisionNumber, Timestamp},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The persisted form of a [`Revision`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionRecord {
    pub id: RevisionId,
    pub installation_id: InstallationId,
    /// Its number within the Installation (D29).
    pub number: RevisionNumber,
    pub release_id: ReleaseId,
    /// Config files by name; payloads are stored separately by digest.
    pub config: BTreeMap<ConfigName, Digest>,
    /// The resources this Release uses.
    pub bindings: BTreeMap<LogicalName, ResourceId>,
    /// What differs per Installation besides the files: published ports and
    /// the networks of the Store.
    pub settings: InstallationSettings,
    /// Weak provenance: the Revision that was newest when this one was pushed
    /// (or whose configuration a Draft copied); it may be removed since.
    pub derived_from: Option<RevisionId>,
    /// The Revision this one is a copy of (a rollback, D36).
    pub copied_from: Option<CopiedFrom>,
    pub created_at: Timestamp,
    pub created_by: OperationId,
}

/// The Revision a copy repeats (D36). It may be removed since; its number
/// still names it, because a number is given once (D29).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedFrom {
    pub revision: RevisionId,
    pub number: RevisionNumber,
}

/// What the new Revision must follow (D29).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// A push: the Revision its files started from, `None` for files that
    /// did not start from one, and the one a new Revision is made over now.
    Checked {
        base: Option<RevisionNumber>,
        now: Option<RevisionNumber>,
    },
    /// A push whose files started from a Revision that was made beside the
    /// one of now and lacks what that one brought, whatever the numbers.
    Beside {
        base: RevisionNumber,
        now: RevisionNumber,
    },
    /// A copy of an earlier Revision (D36): the newest Revision number the
    /// client saw when it chose what to copy.
    Newest(RevisionNumber),
    /// A push that allows a stale copy, or a Draft commit guarded by its own
    /// generation.
    Unchecked,
}

/// A complete configuration for one Release, ready to become a Revision.
#[derive(Clone, Debug)]
pub struct NewRevision<'a> {
    pub id: RevisionId,
    pub release: &'a Release,
    /// Config files by name; payloads are stored separately by digest.
    pub config: BTreeMap<ConfigName, Digest>,
    pub settings: NextSettings,
    /// The settings of the Revision it is made over.
    pub settings_before: Option<InstallationSettings>,
    pub base: Base,
    /// The Revision it is made over ([`Installation::base_revision`]).
    pub derived_from: Option<RevisionId>,
    pub copied_from: Option<CopiedFrom>,
    pub at: Timestamp,
    pub operation: OperationId,
}
impl<'a> NewRevision<'a> {
    /// A copy of `source` (D36): its configuration and settings for its
    /// Release, which `release` must be. [`Revision::create`] binds the same
    /// resources, which an Installation keeps by name.
    pub fn copy_of(
        source: &Revision,
        release: &'a Release,
        new: NewCopy,
    ) -> Result<Self, RuleError> {
        if source.release_id() != release.id() {
            return Err(RuleError::WrongRelease(release.id()));
        }
        Ok(Self {
            id: new.id,
            release,
            config: source.config().clone(),
            settings: source.settings().clone().into(),
            settings_before: new.settings_before,
            base: Base::Newest(new.newest),
            derived_from: new.derived_from,
            copied_from: Some(CopiedFrom {
                revision: source.id(),
                number: source.number(),
            }),
            at: new.at,
            operation: new.operation,
        })
    }
}

/// What a copy has of its own: its identity, what it follows and when.
#[derive(Clone, Debug)]
pub struct NewCopy {
    pub id: RevisionId,
    /// The newest Revision number the client saw (D29).
    pub newest: RevisionNumber,
    /// The Revision the Installation has before the copy.
    pub derived_from: Option<RevisionId>,
    /// Its settings.
    pub settings_before: Option<InstallationSettings>,
    pub at: Timestamp,
    pub operation: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision(RevisionRecord);
impl Revision {
    /// The one rule that creates a Revision: the Release belongs to the
    /// Installation's Project, every required config is present, every file is
    /// declared, resources for new names are reserved, and the base check holds.
    /// The caller stores everything in one transaction.
    pub fn create(
        new: NewRevision<'_>,
        installation: &mut Installation,
        new_resource_id: impl FnMut() -> ResourceId,
    ) -> Result<Self, RuleError> {
        installation.ensure_active()?;
        if new.release.project_id() != installation.project_id() {
            return Err(RuleError::WrongRelease(new.release.id()));
        }
        let declared = new.release.definition().sections().configs();
        if let Some(name) = new.config.keys().find(|name| !declared.contains_key(*name)) {
            return Err(RuleError::ConfigNotDeclared(name.clone()));
        }
        if let Some((name, _)) = declared
            .iter()
            .find(|(name, spec)| spec.required() && !new.config.contains_key(*name))
        {
            return Err(RuleError::RequiredConfigMissing(name.clone()));
        }
        let definition = new.release.definition();
        let settings = &new.settings.settings;
        let asked = DeclaredSettings::of(definition);
        settings.check(&asked)?;
        attachment::check_names(&settings.membership(definition), &[])?;
        let mut candidate = installation.clone();
        let resources = new.release.definition().sections().resources();
        let bindings = candidate.reserve_resources(resources, new_resource_id, new.operation)?;
        let number = candidate.record_revision(new.id, new.base, new.operation)?;
        candidate.record_settings(
            (new.id, new.derived_from),
            new.settings_before.as_ref(),
            &new.settings,
            &asked,
        );
        let revision = Self::restore(RevisionRecord {
            id: new.id,
            installation_id: installation.id(),
            number,
            release_id: new.release.id(),
            config: new.config,
            bindings,
            settings: new.settings.settings,
            derived_from: new.derived_from,
            copied_from: new.copied_from,
            created_at: new.at,
            created_by: new.operation,
        })?;
        *installation = candidate;
        Ok(revision)
    }
    /// A Revision cannot derive from itself, a copy is newer than its
    /// source, and two bindings never share a resource.
    pub fn restore(record: RevisionRecord) -> Result<Self, RuleError> {
        let mut resources: Vec<_> = record.bindings.values().collect();
        resources.sort_unstable();
        resources.dedup();
        let own_copy = record
            .copied_from
            .is_some_and(|source| source.revision == record.id || source.number >= record.number);
        if record.derived_from == Some(record.id)
            || own_copy
            || resources.len() != record.bindings.len()
        {
            return Err(RuleError::InvalidRecord("Revision"));
        }
        Ok(Self(record))
    }
    pub fn to_record(&self) -> RevisionRecord {
        self.0.clone()
    }
    pub fn id(&self) -> RevisionId {
        self.0.id
    }
    pub fn installation_id(&self) -> InstallationId {
        self.0.installation_id
    }
    pub fn number(&self) -> RevisionNumber {
        self.0.number
    }
    pub fn release_id(&self) -> ReleaseId {
        self.0.release_id
    }
    pub fn config(&self) -> &BTreeMap<ConfigName, Digest> {
        &self.0.config
    }
    pub fn bindings(&self) -> &BTreeMap<LogicalName, ResourceId> {
        &self.0.bindings
    }
    pub fn settings(&self) -> &InstallationSettings {
        &self.0.settings
    }
    /// Whether both run the same Release with the same config files, so that
    /// they differ in the settings at most.
    pub fn same_application(&self, other: &Self) -> bool {
        self.release_id() == other.release_id() && self.config() == other.config()
    }
    pub fn derived_from(&self) -> Option<RevisionId> {
        self.0.derived_from
    }
    /// The Revision this one copies, if it is a copy (D36).
    pub fn copied_from(&self) -> Option<CopiedFrom> {
        self.0.copied_from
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
    use crate::testing::{MANIFEST, at, installation, name, release};

    fn settings() -> BTreeMap<ConfigName, Digest> {
        [(ConfigName::new("settings.json").unwrap(), Digest::of(b"{}"))].into()
    }

    fn new(release: &Release, config: BTreeMap<ConfigName, Digest>, base: Base) -> NewRevision<'_> {
        NewRevision {
            id: RevisionId::generate(),
            release,
            config,
            settings: InstallationSettings::default().into(),
            settings_before: None,
            base,
            derived_from: None,
            copied_from: None,
            at: at(5),
            operation: OperationId::generate(),
        }
    }

    fn checked(base: Option<RevisionNumber>, now: Option<RevisionNumber>) -> Base {
        Base::Checked { base, now }
    }

    #[test]
    fn files_older_than_the_revision_of_now_are_refused_or_allowed() {
        let mut installation = installation();
        let release = release(1, MANIFEST);
        let first = Revision::create(
            new(&release, settings(), checked(None, None)),
            &mut installation,
            ResourceId::generate,
        )
        .unwrap();
        assert_eq!(installation.latest_revision(), Some(first.id()));
        assert!(installation.resources().contains_key(&name("data")));
        let stale = Revision::create(
            new(&release, settings(), checked(None, Some(first.number()))),
            &mut installation,
            ResourceId::generate,
        )
        .unwrap_err();
        assert_eq!(
            stale,
            RuleError::StaleBase {
                now: Some(RevisionNumber::FIRST),
                base: None
            }
        );
        assert_eq!(first.number(), RevisionNumber::FIRST);
        let second = Revision::create(
            new(
                &release,
                settings(),
                checked(Some(first.number()), Some(first.number())),
            ),
            &mut installation,
            ResourceId::generate,
        )
        .unwrap();
        assert_eq!(
            second.bindings(),
            first.bindings(),
            "resource IDs are reused"
        );
        let allowed = Revision::create(
            new(&release, settings(), Base::Unchecked),
            &mut installation,
            ResourceId::generate,
        )
        .unwrap();
        assert_eq!(installation.latest_revision(), Some(allowed.id()));
        assert_eq!(allowed.number(), RevisionNumber::new(3));
    }

    /// D36: a copy has its source's Release, configuration, settings and
    /// bindings, the next number, and follows the newest Revision seen.
    #[test]
    fn a_copy_repeats_its_source_as_the_newest_revision() {
        let mut installation = installation();
        let (old, new_release) = (release(1, MANIFEST), release(2, MANIFEST));
        let push = |installation: &mut Installation, release, base| {
            Revision::create(
                new(release, settings(), checked(base, None)),
                installation,
                ResourceId::generate,
            )
        };
        let source = push(&mut installation, &old, None).unwrap();
        let newer = push(&mut installation, &new_release, Some(source.number())).unwrap();
        let copy = |installation: &mut Installation, release, newest| {
            let own = NewCopy {
                id: RevisionId::generate(),
                newest,
                derived_from: installation.latest_revision(),
                settings_before: None,
                at: at(6),
                operation: OperationId::generate(),
            };
            let new = NewRevision::copy_of(&source, release, own)?;
            Revision::create(new, installation, ResourceId::generate)
        };
        assert_eq!(
            copy(&mut installation, &new_release, newer.number()).unwrap_err(),
            RuleError::WrongRelease(new_release.id()),
            "a copy keeps its source's Release"
        );
        let stale = copy(&mut installation, &old, source.number()).unwrap_err();
        assert_eq!(
            stale.to_string(),
            "Revision #2 of the Installation was created after Revision #1, the newest when \
             this copy was asked for; look at it and repeat the command"
        );
        let copied = copy(&mut installation, &old, newer.number()).unwrap();
        assert_eq!(copied.number(), RevisionNumber::new(3));
        assert_eq!(installation.latest_revision(), Some(copied.id()));
        let from = CopiedFrom {
            revision: source.id(),
            number: source.number(),
        };
        assert_eq!(copied.copied_from(), Some(from));
        assert_eq!(copied.derived_from(), Some(newer.id()));
        assert_eq!(
            (copied.release_id(), copied.config(), copied.settings()),
            (source.release_id(), source.config(), source.settings())
        );
        assert_eq!(copied.bindings(), source.bindings());
        assert_eq!(source.copied_from(), None);
    }

    /// D29: removing Revisions never makes a copy stale; another push does.
    #[test]
    fn removed_revisions_do_not_count_against_a_push() {
        let mut installation = installation();
        let release = release(1, MANIFEST);
        let mut now = None;
        let mut push = |installation: &mut Installation, base| {
            let made = Revision::create(
                new(&release, settings(), checked(base, now)),
                installation,
                ResourceId::generate,
            )?;
            now = Some(made.number());
            Ok::<_, RuleError>(made)
        };
        let first = push(&mut installation, None).unwrap();
        let second = push(&mut installation, Some(first.number())).unwrap();
        // A rollback and a prune remove the newest Revision.
        installation
            .remove_revision(&second, Some(first.id()), false, OperationId::generate())
            .unwrap();
        assert_eq!(installation.latest_revision(), Some(first.id()));
        assert_eq!(installation.newest_number(), Some(second.number()));
        let third = push(&mut installation, Some(second.number())).unwrap();
        assert_eq!(
            third.number(),
            RevisionNumber::new(3),
            "numbers are never reused"
        );
        let stale = push(&mut installation, Some(second.number())).unwrap_err();
        assert_eq!(
            stale.to_string(),
            "these files started from Revision #2, but the Installation has Revision #3 now"
        );
        assert_eq!(stale.remedy(), Some(crate::Remedy::PullFirst));
    }

    #[test]
    fn a_refused_revision_changes_nothing() {
        let mut installation = installation();
        let release = release(1, MANIFEST);
        let before = installation.clone();
        for (config, base) in [
            (BTreeMap::new(), checked(None, None)),
            (settings(), checked(None, Some(RevisionNumber::new(7)))),
        ] {
            assert!(
                Revision::create(
                    new(&release, config, base),
                    &mut installation,
                    ResourceId::generate
                )
                .is_err()
            );
            assert_eq!(installation, before, "no reservation, no newest Revision");
        }
        let mut undeclared = settings();
        undeclared.insert(ConfigName::new("extra.env").unwrap(), Digest::of(b"x"));
        assert_eq!(
            Revision::create(
                new(&release, undeclared, checked(None, None)),
                &mut installation,
                ResourceId::generate
            )
            .unwrap_err(),
            RuleError::ConfigNotDeclared(ConfigName::new("extra.env").unwrap())
        );
    }
}
