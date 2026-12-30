//! Handlers that make a Revision: files sent with it (`RevisionCreate`), a change
//! of the settings or the Release (`InstallationConfigure`) and `revision
//! copy` (`RevisionCopy`). Each assembles what its command says over the
//! Revision that is installed (D66); the rule that makes it is the domain's
//! ([`Revision::create`]).
use super::{installation::load, sharing};
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{
        StoreError, StoreRoot, Tx, content, installations, operations, payloads, releases,
        revisions, scoped,
    },
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use vsdeploy_domain::{
    ConfigName, Digest, InstallationId, OperationId, ProjectId, ReleaseId, ResourceId, RevisionId,
    RuleError, Timestamp,
    config_set::ConfigSet,
    installation::Installation,
    operation::{
        Command, Configured,
        command::{InstallationConfigure, RevisionCopy, RevisionCreate},
    },
    release::Release,
    revision::{Base, NewCopy, NewRevision, Revision},
    settings::NextSettings,
};

/// An Installation and the Revision the next one is made over: the installed
/// one, so nothing goes along that somebody left waiting (D66).
struct Basis {
    installation: Installation,
    base: Option<Revision>,
}
impl Basis {
    fn load(db: &Connection, id: InstallationId) -> Result<Self, StoreError> {
        let installation = load(db, id)?;
        let base = match installation.base_revision() {
            Some(base) => revisions::get(db, base)?,
            None => None,
        };
        Ok(Self { installation, base })
    }

    /// What the next Revision is made of; its provenance is its base.
    fn next<'a>(&self, own: Own, next: Next<'a>) -> NewRevision<'a> {
        let base = self.base.as_ref();
        NewRevision {
            id: own.id,
            release: next.release,
            config: next.config,
            settings: next.settings,
            settings_before: base.map(|base| base.settings().clone()),
            base: next.base,
            derived_from: base.map(Revision::id),
            copied_from: None,
            at: own.at,
            operation: own.operation,
        }
    }

    /// Make the Revision and check what it shares with other Installations.
    fn create(&mut self, db: &Connection, new: NewRevision<'_>) -> Result<Revision, StepError> {
        let definition = new.release.definition();
        let created = Revision::create(new, &mut self.installation, ResourceId::generate)?;
        sharing::check(
            db,
            created.installation_id(),
            created.settings(),
            definition,
        )??;
        Ok(created)
    }
}

/// What a new Revision has of its own.
#[derive(Clone, Copy)]
struct Own {
    id: RevisionId,
    at: Timestamp,
    operation: OperationId,
}
impl Own {
    fn new<C: Command>(steps: &Steps<'_, '_, C>) -> Self {
        Self {
            id: RevisionId::generate(),
            at: steps.now(),
            operation: steps.operation(),
        }
    }
}

/// What the next Revision holds.
struct Next<'a> {
    release: &'a Release,
    config: BTreeMap<ConfigName, Digest>,
    settings: NextSettings,
    base: Base,
}

/// `RevisionCreate`: store the received files under their digests, then create
/// the Revision and record it with the Installation's new resources and
/// newest Revision in one transaction.
pub(super) fn push(
    command: &RevisionCreate,
    project: ProjectId,
    steps: Steps<'_, '_, RevisionCreate>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let set = receive(steps.root(), steps.operation())?;
    let own = Own::new(&steps);
    let make = |db: &Connection| -> Result<(Installation, Revision), StepError> {
        let mut basis = Basis::load(db, command.installation)?;
        let release = release(db, project, command.release)?;
        let installation = &mut basis.installation;
        if let Err(refused) = installation.admit(&release, command.allow_rolled_back) {
            return Err(push_refused(db, project, installation, refused)?.into());
        }
        let now = basis.base.as_ref();
        let settings = installation.settings().next(
            now.map(Revision::settings),
            &command.input,
            release.definition(),
        )?;
        let base = follows(db, command, now)?;
        let next = Next {
            release: &release,
            config: set.digests(),
            settings,
            base,
        };
        let created = basis.create(db, basis.next(own, next))?;
        Ok((basis.installation, created))
    };
    // Check every rule before any file is stored, so a refused push leaves
    // nothing on the server; the transaction below checks them again.
    steps.read(|db| Ok(make(db)))??;
    payloads::store_configs(steps.root(), own.operation, command.installation, &set)?;
    let names: Vec<&str> = set.files().keys().map(ConfigName::as_str).collect();
    ports.work.note(&format!(
        "received configuration files: {}",
        names.join(", ")
    ));
    steps.record(|tx| {
        let (installation, created) = make(tx)?;
        store(tx, project, &installation, &created)?;
        Ok(own.id)
    })
}

/// A push for the code a rollback left: most often a person changed a setting
/// and not the code, so the refusal names the Release that is deployed.
fn push_refused(
    db: &Connection,
    project: ProjectId,
    installation: &Installation,
    refused: RuleError,
) -> Result<RuleError, StepError> {
    let RuleError::RolledBack(left) = refused else {
        return Ok(refused);
    };
    let Some(active) = installation.active() else {
        return Ok(refused);
    };
    let Some(active) = revisions::get(db, active.revision())? else {
        return Ok(refused);
    };
    let runs = release(db, project, active.release_id())?.sequence();
    Ok(RuleError::PushRolledBack { left, runs })
}

/// What a push must follow (D29): the Revision it is made over, by the
/// application's files and its Release. One that changed only the settings is
/// no reason to pull, because a push takes those from the server anyway, and
/// neither is a push that went on from it and waits. Any other lacks what the
/// installed one brought, whatever its number.
fn follows(
    db: &Connection,
    command: &RevisionCreate,
    now: Option<&Revision>,
) -> Result<Base, StoreError> {
    if command.allow_stale {
        return Ok(Base::Unchecked);
    }
    if let (Some(number), Some(now)) = (command.base, now)
        && let Some(base) = revisions::by_number(db, now.installation_id(), number)?
    {
        if base.same_application(now) || goes_on_from(db, &base, now)? {
            return Ok(Base::Unchecked);
        }
        if number > now.number() {
            return Ok(Base::Beside {
                base: number,
                now: now.number(),
            });
        }
    }
    Ok(Base::Checked {
        base: command.base,
        now: now.map(Revision::number),
    })
}

/// Whether `base` is a push that waits and was made over the files of `now`,
/// itself or through others that wait. From one that ran, somebody went back
/// on purpose.
fn goes_on_from(db: &Connection, base: &Revision, now: &Revision) -> Result<bool, StoreError> {
    let id = now.installation_id();
    let mut from = Some(base.clone());
    while let Some(revision) = from {
        if revision.same_application(now) {
            return Ok(true);
        }
        if revision.number() <= now.number() || operations::has_run(db, id, revision.id())? {
            return Ok(false);
        }
        from = match revision.derived_from() {
            Some(over) => revisions::get(db, over)?,
            None => None,
        };
    }
    Ok(false)
}

/// Change the settings, the Release or both: a new Revision with the config
/// files of the installed one. Nothing to change makes none, and neither does a
/// change before the first Revision, which waits for it.
pub(super) fn configure(
    command: &InstallationConfigure,
    project: ProjectId,
    steps: Steps<'_, '_, InstallationConfigure>,
) -> Result<(), StepError> {
    let own = Own::new(&steps);
    steps.record(|tx| {
        let mut basis = Basis::load(tx, command.installation)?;
        basis.installation.ensure_active()?;
        let release = match (command.release, &basis.base) {
            (Some(named), _) => release(tx, project, named)?,
            (None, Some(base)) => release(tx, project, base.release_id())?,
            (None, None) => return begin(tx, command, project, basis.installation, own),
        };
        let definition = release.definition();
        let base = basis.base.as_ref();
        basis
            .installation
            .admit(&release, command.allow_rolled_back)?;
        let next = basis.installation.settings().next(
            base.map(Revision::settings),
            &command.settings,
            definition,
        )?;
        let configured = |revision| configured(&next, revision);
        if base.is_some_and(|base| {
            base.release_id() == release.id() && *base.settings() == next.settings
        }) {
            if let Some(file) = &next.file {
                basis.installation.record_delivery(file, own.operation)?;
            }
            installations::update(tx, &basis.installation)?;
            return Ok(configured(None));
        }
        let answer = configured(Some(own.id));
        let declared = definition.sections().configs();
        let mut config = base.map_or_else(BTreeMap::new, |base| base.config().clone());
        config.retain(|name, _| declared.contains_key(name));
        let next = Next {
            release: &release,
            config,
            settings: next,
            base: Base::Unchecked,
        };
        let created = basis.create(tx, basis.next(own, next))?;
        store(tx, project, &basis.installation, &created)?;
        Ok(answer)
    })
}

/// A change before the first Revision: checked against the Project's newest
/// Release, as when the Installation was created.
fn begin(
    tx: &mut Tx<'_>,
    command: &InstallationConfigure,
    project: ProjectId,
    mut installation: Installation,
    own: Own,
) -> Result<Configured, StepError> {
    let release = releases::newest(tx, project)?
        .ok_or_else(|| StepError::Refused("the Project has no Release".to_owned()))?;
    let definition = release.definition();
    let next = installation
        .settings()
        .next(None, &command.settings, definition)?;
    sharing::check(tx, installation.id(), &next.settings, definition)??;
    installation.begin_settings(&next, own.operation)?;
    installations::update(tx, &installation)?;
    Ok(configured(&next, None))
}

fn configured(next: &NextSettings, revision: Option<RevisionId>) -> Configured {
    let kept = next.file.as_ref().map(|file| file.kept.clone());
    Configured {
        revision,
        kept: kept.unwrap_or_default(),
    }
}

/// `revision copy` (D36): a new Revision that repeats an earlier one of the
/// Installation, by the same domain rule as a push. No file moves:
/// configuration is addressed by digest within the Installation, and the
/// source uses the same payloads.
pub(super) fn copy(
    command: &RevisionCopy,
    project: ProjectId,
    steps: Steps<'_, '_, RevisionCopy>,
) -> Result<(), StepError> {
    let id = command.installation;
    let own = Own::new(&steps);
    steps.record(|tx| {
        let mut basis = Basis::load(tx, id)?;
        let source = scoped::revision(tx, id, command.from)?.ok_or_else(|| {
            StepError::Refused(format!(
                "Revision {} of Installation {id} does not exist",
                command.from
            ))
        })?;
        let release = release(tx, project, source.release_id())?;
        let base = basis.base.as_ref();
        let copy = NewCopy {
            id: own.id,
            newest: command.newest,
            derived_from: base.map(Revision::id),
            settings_before: base.map(|base| base.settings().clone()),
            at: own.at,
            operation: own.operation,
        };
        let new = NewRevision::copy_of(&source, &release, copy)?;
        let created = basis.create(tx, new)?;
        store(tx, project, &basis.installation, &created)?;
        Ok(own.id)
    })
}

/// Store a created Revision with its Installation. Bindings reference
/// resources and the Installation references its newest Revision: resources
/// first, the Installation's row last.
fn store(
    tx: &mut Tx<'_>,
    project: ProjectId,
    installation: &Installation,
    created: &Revision,
) -> Result<(), StoreError> {
    installations::save_resources(tx, installation)?;
    revisions::insert(tx, project, created)?;
    installations::update(tx, installation)
}

/// Decode the configuration set put for the push; its bytes were checked
/// against the announced size and SHA-256 when they were put (D28).
fn receive(root: &StoreRoot, operation: OperationId) -> Result<ConfigSet, StepError> {
    let bytes = content::read_set(root, operation)?;
    ConfigSet::decode(&bytes).map_err(|error| StepError::Refused(error.to_string()))
}

/// The Release of the Project a new Revision is for.
fn release(db: &Connection, project: ProjectId, id: ReleaseId) -> Result<Release, StepError> {
    scoped::release(db, project, id)?
        .ok_or_else(|| StepError::Refused(format!("Release {id} does not exist")))
}
