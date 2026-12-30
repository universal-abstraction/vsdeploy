//! The views of stored objects, one builder per object, shared by the
//! queries of those objects and by the details of the operations that made
//! them (D25).
use super::{history, resolve::load as load_installation};
use crate::{
    pipeline::{Missing, PipelineError},
    store::{images, networks, operations, plans, releases, revisions},
};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    ConfigName, LogicalName, NetworkName, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber,
    attachment::{self, NetworkChange},
    check::Check,
    installation::{Attention, Installation, Selection},
    manifest::{Artifact, ArtifactSource, Service},
    network::Network,
    network::NetworkMember,
    operation::Prepared,
    plan::Plan,
    release::Release,
    revision::Revision,
    settings::DeclaredSettings,
    symptom::Trouble,
};
use vsdeploy_protocol::{
    ActiveView, ArtifactView, CheckView, ConfigChanges, ConfigView, InstallationSummary,
    ManifestChange, NetworkDetail, NetworkSummary, PlanView, Reasons, ReleaseDetail,
    ReleaseSummary, ReleaseUse, ReleaseUseKind, ReplacedPlan, RevisionEntry, RevisionSummary,
    SettingsView, WaitingView,
};

pub(super) fn release_summary(
    db: &Connection,
    release: &Release,
) -> Result<ReleaseSummary, PipelineError> {
    Ok(ReleaseSummary {
        id: release.id(),
        sequence: release.sequence(),
        version: release.definition().version().clone(),
        source: release.source().clone(),
        created_at: release.created_at(),
        package: release.package(),
        created_by: release.created_by(),
        artifacts: release.artifacts().keys().cloned().collect(),
        used_by: uses(db, release.id())?,
        last_started_at: releases::last_start(db, release.id())?,
    })
}

/// The Installations whose Revisions use a Release, and how.
fn uses(db: &Connection, release: ReleaseId) -> Result<Vec<ReleaseUse>, PipelineError> {
    let mut uses = Vec::new();
    for (id, used) in revisions::users(db, release)? {
        let installation = load_installation(db, id)?;
        let selected = |selection: Option<Selection>| {
            selection.is_some_and(|selection| used.contains(&selection.revision()))
        };
        let how = if selected(installation.active()) {
            ReleaseUseKind::Active
        } else if selected(installation.prepared()) {
            ReleaseUseKind::Prepared
        } else {
            ReleaseUseKind::Revision
        };
        let mut numbers = Vec::new();
        for revision in &used {
            numbers.extend(revisions::get(db, *revision)?.map(|it| it.number()));
        }
        numbers.sort_unstable();
        uses.push(ReleaseUse {
            installation: id,
            name: installation.name().clone(),
            how,
            revisions: numbers,
        });
    }
    Ok(uses)
}

pub(super) fn release_detail(
    db: &Connection,
    release: &Release,
) -> Result<ReleaseDetail, PipelineError> {
    let sections = release.definition().sections();
    let mut artifacts = BTreeMap::new();
    for (name, identity) in release.artifacts() {
        let pulled = match sections.artifacts().get(name).map(Artifact::source) {
            Some(ArtifactSource::Image(reference)) => Some(reference.clone()),
            Some(ArtifactSource::Build(_)) | None => None,
        };
        let made_by = images::made_by(db, identity.content())?.unwrap_or(release.created_by());
        let view = ArtifactView {
            image: identity.image_digest(),
            content: identity.content(),
            pulled,
            made_by,
        };
        artifacts.insert(name.clone(), view);
    }
    Ok(ReleaseDetail {
        summary: release_summary(db, release)?,
        artifacts,
        services: sections
            .services()
            .iter()
            .map(|(name, service)| (name.clone(), service.on_change()))
            .collect(),
        configs: sections
            .configs()
            .iter()
            .map(|(name, config)| {
                let view = ConfigView {
                    required: config.required(),
                };
                (name.clone(), view)
            })
            .collect(),
        resources: sections
            .resources()
            .iter()
            .map(|(name, resource)| (name.clone(), resource.storage().clone()))
            .collect(),
        declared: DeclaredSettings::of(release.definition()),
    })
}

pub(super) fn installation_summary(
    db: &Connection,
    installation: &Installation,
) -> Result<InstallationSummary, PipelineError> {
    let active = match installation.active() {
        Some(selection) => match revisions::get(db, selection.revision())? {
            Some(revision) => {
                let release = release(db, revision.release_id())?;
                Some(ActiveView {
                    selection,
                    revision_number: revision.number(),
                    release: release.id(),
                    release_sequence: release.sequence(),
                    release_version: release.definition().version().clone(),
                })
            }
            None => None,
        },
        None => None,
    };
    Ok(InstallationSummary {
        id: installation.id(),
        name: installation.name().clone(),
        lifecycle: installation.lifecycle().clone(),
        latest_revision: installation.latest_revision(),
        run_intent: installation.run_intent(),
        active,
        prepared: installation.prepared(),
        attention: installation.attention().cloned(),
        since: operations::last_run_change(db, installation.id())?.map(|(at, _)| at),
        created_at: operations::finished_at(db, installation.created_by())?,
        baseline: installation.baseline(),
    })
}

/// The settings a change starts from.
pub(super) fn settings(
    db: &Connection,
    installation: &Installation,
) -> Result<SettingsView, PipelineError> {
    let base = match installation.base_revision() {
        Some(id) => revisions::get(db, id)?,
        None => None,
    };
    let release = match &base {
        Some(base) => Some(release(db, base.release_id())?),
        None => releases::newest(db, installation.project_id())?,
    };
    let origin = installation.settings();
    Ok(SettingsView {
        values: base.map_or_else(|| origin.initial().clone(), |base| base.settings().values()),
        waiting: origin.waiting().clone(),
        declared: release
            .as_ref()
            .map_or_else(DeclaredSettings::default, |release| {
                DeclaredSettings::of(release.definition())
            }),
        release: release.map(|release| release.sequence()),
        delivered: origin.delivered_commit().cloned(),
    })
}

pub(super) fn network_summary(
    db: &Connection,
    network: &Network,
) -> Result<NetworkSummary, PipelineError> {
    Ok(NetworkSummary {
        id: network.id(),
        name: network.name().clone(),
        lifecycle: network.lifecycle().clone(),
        created_at: operations::finished_at(db, network.created_by())?,
    })
}

pub(super) fn network_detail(
    db: &Connection,
    network: &Network,
) -> Result<NetworkDetail, PipelineError> {
    Ok(NetworkDetail {
        summary: network_summary(db, network)?,
        members: networks::members(db, network.id())?,
    })
}

/// A Release, or `NotFound`.
pub(super) fn release(db: &Connection, id: ReleaseId) -> Result<Release, PipelineError> {
    releases::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Release(id)))
}

pub(super) fn revision_summary(revision: &Revision) -> RevisionSummary {
    RevisionSummary {
        id: revision.id(),
        number: revision.number(),
        release: revision.release_id(),
        configs: revision.config().keys().cloned().collect(),
        bindings: revision.bindings().clone(),
        settings: revision.settings().clone(),
        derived_from: revision.derived_from(),
        copied_from: revision.copied_from(),
        created_at: revision.created_at(),
        created_by: revision.created_by(),
    }
}

/// The baseline of the Installation, if `release` is older.
fn newer_baseline(installation: &Installation, release: &Release) -> Option<ReleaseSequence> {
    let baseline = installation.baseline();
    baseline.filter(|baseline| *baseline > release.sequence())
}

/// The prepared version, unless it is the installed one.
pub(super) fn waiting(
    db: &Connection,
    installation: &Installation,
    checked: Option<&Check>,
) -> Result<Option<WaitingView>, PipelineError> {
    let runs = installation.active().map(|active| active.revision());
    let Some(prepared) = installation
        .prepared()
        .filter(|prepared| Some(prepared.revision()) != runs)
    else {
        return Ok(None);
    };
    let (id, plan) = (prepared.revision(), prepared.plan());
    let revision = revisions::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Revision(id)))?;
    let release = release(db, revision.release_id())?;
    let plan = plans::get(db, plan)?.ok_or(PipelineError::NotFound(Missing::Reference(
        vsdeploy_domain::Reference::Plan {
            installation: installation.id(),
            plan,
        },
    )))?;
    Ok(Some(WaitingView {
        revision: id,
        revision_number: revision.number(),
        plan: plan.id(),
        release: release.id(),
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        prepared_at: plan.created_at(),
        checked: checked.map(Check::passed),
        unswitched: installation.unswitched(id),
        restart: plan.strategy().restart().clone(),
        baseline: newer_baseline(installation, &release),
    }))
}

/// What kept the newest Promote of each Revision that did not run since from
/// success, of an Installation whose Revisions are listed.
pub(super) struct Troubles {
    of: BTreeMap<RevisionId, Trouble>,
    /// The Revisions a Promote switched to without bringing them up.
    switched: BTreeSet<RevisionId>,
}
impl Troubles {
    pub(super) fn of(
        db: &Connection,
        installation: vsdeploy_domain::InstallationId,
    ) -> Result<Self, PipelineError> {
        Ok(Self {
            of: operations::troubles(db, installation)?,
            switched: operations::switched(db, installation)?,
        })
    }
}

/// A Revision with its Release, its place in the Installation and what it
/// changed against its base.
pub(super) fn revision_entry(
    db: &Connection,
    installation: &Installation,
    troubles: &Troubles,
    id: RevisionId,
) -> Result<RevisionEntry, PipelineError> {
    let revision = revisions::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Revision(id)))?;
    let release = release(db, revision.release_id())?;
    let has_run = operations::has_run(db, installation.id(), id)?;
    let selected = |selection: Option<Selection>| {
        selection.is_some_and(|selection| selection.revision() == id)
    };
    Ok(RevisionEntry {
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        active: selected(installation.active()),
        prepared: selected(installation.prepared()),
        latest: installation.latest_revision() == Some(id),
        has_run,
        switched: has_run || troubles.switched.contains(&id),
        trouble: troubles.of.get(&id).copied(),
        changes: changes(db, &revision)?,
        revision: revision_summary(&revision),
    })
}

/// The names of the configs that differ between two Revisions; their
/// digests are compared here and never sent.
struct ConfigDifferences {
    added: BTreeSet<ConfigName>,
    changed: BTreeSet<ConfigName>,
    removed: BTreeSet<ConfigName>,
}
impl ConfigDifferences {
    fn between(before: &Revision, after: &Revision) -> Self {
        let (old, new) = (before.config(), after.config());
        let only_in = |one: &BTreeMap<ConfigName, _>, other: &BTreeMap<ConfigName, _>| {
            let names = one.keys().filter(|name| !other.contains_key(*name));
            names.cloned().collect()
        };
        Self {
            added: only_in(new, old),
            changed: new
                .iter()
                .filter(|(name, digest)| old.get(*name).is_some_and(|before| before != *digest))
                .map(|(name, _)| name.clone())
                .collect(),
            removed: only_in(old, new),
        }
    }
    fn contains(&self, name: &ConfigName) -> bool {
        [&self.added, &self.changed, &self.removed]
            .into_iter()
            .any(|names| names.contains(name))
    }
}

/// What `revision` changed against the Revision it was pushed on.
fn changes(db: &Connection, revision: &Revision) -> Result<Option<ConfigChanges>, PipelineError> {
    let Some(base) = revision.derived_from() else {
        return Ok(None);
    };
    let Some(before) = revisions::get(db, base)? else {
        return Ok(None);
    };
    let configs = ConfigDifferences::between(&before, revision);
    Ok(Some(ConfigChanges {
        base,
        release_changed: before.release_id() != revision.release_id(),
        release_before: release(db, before.release_id())?.sequence(),
        added: configs.added.into_iter().collect(),
        changed: configs.changed.into_iter().collect(),
        removed: configs.removed.into_iter().collect(),
        settings: before.settings().differences(revision.settings()),
    }))
}

/// A Plan with the Revision and the Release it was made of.
struct PlanOf<'a> {
    plan: &'a Plan,
    revision: &'a Revision,
    release: &'a Release,
}

/// The Plan `plan` was prepared against with what it was made of. It goes
/// with its Revision; nothing is claimed without it.
pub(super) fn prepared_against(
    db: &Connection,
    plan: &Plan,
) -> Result<Option<(Plan, Revision, Release)>, PipelineError> {
    let Some(id) = plan.prepared_against() else {
        return Ok(None);
    };
    let Some(before) = plans::get(db, id)? else {
        return Ok(None);
    };
    let Some(revision) = revisions::get(db, before.revision_id())? else {
        return Ok(None);
    };
    let release = release(db, revision.release_id())?;
    Ok(Some((before, revision, release)))
}

/// Whether nothing says that `plan` is installed and did not become ready. A
/// Stop takes the attention away and brings nothing up.
fn came_up(
    db: &Connection,
    installation: &Installation,
    plan: &Plan,
) -> Result<bool, PipelineError> {
    let installed = installation.active().map(|active| active.plan()) == Some(plan.id());
    if !installed {
        return Ok(true);
    }
    let attention = installation.attention();
    Ok(!attention.is_some_and(Attention::not_ready)
        && operations::has_run(db, installation.id(), plan.revision_id())?)
}

fn replaced(
    db: &Connection,
    before: &PlanOf<'_>,
    configs: &ConfigDifferences,
    installation: &Installation,
) -> Result<ReplacedPlan, PipelineError> {
    Ok(ReplacedPlan {
        revision_number: before.revision.number(),
        release: before.release.id(),
        release_sequence: before.release.sequence(),
        release_version: before.release.definition().version().clone(),
        source: before.release.source().clone(),
        run_intent: installation.run_intent(),
        came_up: came_up(db, installation, before.plan)?,
        published: before.plan.published().to_vec(),
        networks: before.plan.networks().to_vec(),
        configs: before.revision.config().keys().cloned().collect(),
        changed_configs: configs.changed.clone(),
    })
}

/// What the manifest of a Release says a service runs besides its image, by
/// field: its command and the settings for the backend.
fn runs(release: &Release, name: &LogicalName) -> BTreeMap<String, String> {
    let definition = release.definition();
    let mut fields = definition
        .deployment()
        .map_or_default(|deployment| deployment.of_service(name));
    let service = definition.sections().services().get(name);
    if let Some(command) = service.and_then(Service::command) {
        fields.insert("command".to_owned(), format!("{:?}", command.words()));
    }
    fields
}

/// Bounds of what a Plan's view shows of the manifest, so that it fits a
/// message whatever the manifest holds.
const MANIFEST_CHANGES_MAX: usize = 100;
const MANIFEST_VALUE_BYTES: usize = 1024;

/// A value of the manifest, cut where it is too long to be shown.
fn shown(value: &str) -> String {
    if value.len() <= MANIFEST_VALUE_BYTES {
        return value.to_owned();
    }
    let start = &value[..value.floor_char_boundary(MANIFEST_VALUE_BYTES)];
    format!("{start}… ({} bytes)", value.len())
}

/// The fields of [`runs`] that differ, of the services both Releases have:
/// the first [`MANIFEST_CHANGES_MAX`] of them.
fn manifest_changes(before: &Release, after: &Release) -> Vec<ManifestChange> {
    let services = |release: &Release| -> BTreeSet<LogicalName> {
        let services = release.definition().sections().services();
        services.keys().cloned().collect()
    };
    let mut changes = Vec::new();
    for service in services(before).intersection(&services(after)) {
        let (old, new) = (runs(before, service), runs(after, service));
        let fields: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        for field in fields {
            if old.get(field) != new.get(field) {
                changes.push(ManifestChange {
                    service: service.clone(),
                    field: field.clone(),
                    before: old.get(field).map(|value| shown(value)),
                    after: new.get(field).map(|value| shown(value)),
                });
            }
        }
    }
    changes.truncate(MANIFEST_CHANGES_MAX);
    changes
}

/// Why a Promote of `after` touches the service `name` of it or of `before`.
fn reasons(
    name: &LogicalName,
    after: &PlanOf<'_>,
    before: Option<(&PlanOf<'_>, &ConfigDifferences)>,
) -> Reasons {
    let waits_for = after
        .plan
        .waits_for(name, before.map(|(before, _)| before.plan));
    let Some((before, configs)) = before else {
        return Reasons {
            waits_for,
            ..Reasons::default()
        };
    };
    let service = |of: &PlanOf<'_>| {
        let services = of.release.definition().sections().services();
        services.get(name).cloned()
    };
    let (old, new) = (service(before), service(after));
    let read = [&old, &new].into_iter().flatten().flat_map(|service| {
        let mounted = service.configs().keys();
        mounted.chain(service.env_file())
    });
    Reasons {
        configs: read
            .filter(|name| configs.contains(name))
            .cloned()
            .collect(),
        manifest: old != new || runs(before.release, name) != runs(after.release, name),
        waits_for,
    }
}

/// The services of other Installations on the networks a Plan joins.
fn neighbours(
    db: &Connection,
    plan: &Plan,
) -> Result<BTreeMap<NetworkName, Vec<NetworkMember>>, PipelineError> {
    let mut neighbours: BTreeMap<NetworkName, Vec<NetworkMember>> = BTreeMap::new();
    for joined in plan.networks() {
        if !neighbours.contains_key(&joined.name) {
            let mut members = networks::members(db, joined.network)?;
            members.retain(|member| member.installation != plan.installation_id());
            neighbours.insert(joined.name.clone(), members);
        }
    }
    Ok(neighbours)
}

/// The Revision that ran last with other code than `release`.
fn ran_with_other_code(
    db: &Connection,
    installation: &Installation,
    after: &PlanOf<'_>,
    before: Option<&PlanOf<'_>>,
) -> Result<Option<RevisionNumber>, PipelineError> {
    let release = after.release;
    let same_code = before.is_some_and(|before| before.release.package() == release.package());
    if !same_code || after.revision.copied_from().is_none() {
        return Ok(None);
    }
    for ran in operations::runs(db, installation.id())? {
        let Some(revision) = revisions::get(db, ran)? else {
            continue;
        };
        if self::release(db, revision.release_id())?.package() != release.package() {
            return Ok(Some(revision.number()));
        }
    }
    Ok(None)
}

/// What `plan` changes in the networks its services join; empty when the Plan
/// it was prepared against was removed since.
fn network_changes(before: Option<&PlanOf<'_>>, plan: &Plan) -> Vec<NetworkChange> {
    match (before, plan.prepared_against()) {
        (Some(before), _) => attachment::changes(before.plan.networks(), plan.networks()),
        (None, Some(_)) => Vec::new(),
        (None, None) => attachment::changes(&[], plan.networks()),
    }
}

/// The declared ports of a Release that `plan` publishes nowhere.
fn closed(release: &Release, plan: &Plan) -> BTreeMap<LogicalName, BTreeSet<LogicalName>> {
    let mut closed = BTreeMap::new();
    for (service, ports) in DeclaredSettings::of(release.definition()).ports {
        let mut names: BTreeSet<LogicalName> = ports.into_keys().collect();
        for published in plan.published() {
            if published.service == service {
                names.remove(&published.port);
            }
        }
        if !names.is_empty() {
            closed.insert(service, names);
        }
    }
    closed
}

/// A Plan with what its Promote does to each service, as it recorded when
/// it was prepared (D37); `created` are the volumes its Prepare created.
pub(super) fn plan_view(
    db: &Connection,
    plan: &Plan,
    prepared: Option<&Prepared>,
) -> Result<PlanView, PipelineError> {
    let revision = revisions::get(db, plan.revision_id())?.ok_or(PipelineError::NotFound(
        Missing::Revision(plan.revision_id()),
    ))?;
    let release = release(db, revision.release_id())?;
    let before = prepared_against(db, plan)?;
    let before = before.as_ref().map(|(plan, revision, release)| PlanOf {
        plan,
        revision,
        release,
    });
    let configs = before
        .as_ref()
        .map(|before| ConfigDifferences::between(before.revision, &revision));
    let compared = before.as_ref().zip(configs.as_ref());
    let after = PlanOf {
        plan,
        revision: &revision,
        release: &release,
    };
    let installation = load_installation(db, plan.installation_id())?;
    let names = plan.effects().keys();
    let reasons = names
        .map(|name| (name.clone(), reasons(name, &after, compared)))
        .collect();
    Ok(PlanView {
        plan: plan.id(),
        revision: revision.id(),
        revision_number: revision.number(),
        copied_from: revision.copied_from().map(|source| source.number),
        release: release.id(),
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        source: release.source().clone(),
        baseline: newer_baseline(&installation, &release),
        rolled_back: installation.went_back_from(&release),
        other_code: ran_with_other_code(db, &installation, &after, before.as_ref())?,
        configs: revision.config().keys().cloned().collect(),
        volumes: revision.bindings().keys().cloned().collect(),
        prepared_against: plan.prepared_against(),
        replaces: compared
            .map(|(before, configs)| replaced(db, before, configs, &installation))
            .transpose()?,
        effects: plan.effects().clone(),
        reasons,
        manifest_changes: before
            .as_ref()
            .map_or_default(|before| manifest_changes(before.release, &release)),
        published: plan.published().to_vec(),
        closed: closed(&release, plan),
        networks: plan.networks().to_vec(),
        network_changes: network_changes(before.as_ref(), plan),
        neighbours: neighbours(db, plan)?,
        restart: plan.strategy().restart().clone(),
        created: prepared.map_or_else(Vec::new, |it| it.created.clone()),
        displaced: prepared
            .and_then(|it| it.displaced.as_ref())
            .map(history::of_removed_revision),
        created_at: plan.created_at(),
    })
}

pub(super) fn check_view(check: &Check) -> CheckView {
    CheckView {
        check: check.id(),
        plan: check.plan_id(),
        passed: check.passed(),
        declared: check.result().declared().to_vec(),
        runs: check.result().runs().to_vec(),
        checked_at: check.checked_at(),
    }
}
