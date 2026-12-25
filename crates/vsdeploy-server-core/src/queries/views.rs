//! The views of stored objects, one builder per object, shared by the
//! queries of those objects and by the details of the operations that made
//! them (D25).
use super::resolve::load as load_installation;
use crate::{
    pipeline::{Missing, PipelineError},
    store::{images, networks, operations, plans, releases, revisions},
};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    ConfigName, NetworkName, ReleaseId, RevisionId, attachment,
    check::Check,
    installation::{Installation, Selection},
    manifest::{Artifact, ArtifactSource},
    network::Network,
    plan::Plan,
    release::Release,
    revision::Revision,
    settings::DeclaredSettings,
};
use vsdeploy_protocol::{
    ActiveView, ArtifactView, CheckView, ConfigChanges, ConfigView, InstallationSummary,
    NetworkDetail, NetworkMember, NetworkSummary, PlanView, ReleaseDetail, ReleaseSummary,
    ReleaseUse, ReleaseUseKind, RevisionEntry, RevisionSummary, SettingsView,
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
        uses.push(ReleaseUse {
            installation: id,
            name: installation.name().clone(),
            how,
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
    let newest = match installation.latest_revision() {
        Some(id) => revisions::get(db, id)?,
        None => None,
    };
    let release = match &newest {
        Some(newest) => Some(release(db, newest.release_id())?),
        None => releases::newest(db, installation.project_id())?,
    };
    let origin = installation.settings();
    Ok(SettingsView {
        values: newest.map_or_else(
            || origin.initial().clone(),
            |newest| newest.settings().answers(),
        ),
        declared: release
            .as_ref()
            .map(|release| DeclaredSettings::of(release.definition()))
            .unwrap_or_default(),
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

/// A Revision with its Release, its place in the Installation and what it
/// changed against its base.
pub(super) fn revision_entry(
    db: &Connection,
    installation: &Installation,
    ran: &BTreeSet<RevisionId>,
    id: RevisionId,
) -> Result<RevisionEntry, PipelineError> {
    let revision = revisions::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Revision(id)))?;
    let release = release(db, revision.release_id())?;
    let selected = |selection: Option<Selection>| {
        selection.is_some_and(|selection| selection.revision() == id)
    };
    Ok(RevisionEntry {
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        active: selected(installation.active()),
        prepared: selected(installation.prepared()),
        latest: installation.latest_revision() == Some(id),
        has_run: ran.contains(&id),
        changes: changes(db, &revision)?,
        revision: revision_summary(&revision),
    })
}

/// What `revision` changed against the Revision it was pushed on; the
/// config digests are compared here and never sent.
fn changes(db: &Connection, revision: &Revision) -> Result<Option<ConfigChanges>, PipelineError> {
    let Some(base) = revision.derived_from() else {
        return Ok(None);
    };
    let Some(before) = revisions::get(db, base)? else {
        return Ok(None);
    };
    let (old, new) = (before.config(), revision.config());
    let names = |filter: &dyn Fn(&ConfigName) -> bool, from: &BTreeMap<_, _>| {
        from.keys().filter(|name| filter(name)).cloned().collect()
    };
    Ok(Some(ConfigChanges {
        base,
        release_changed: before.release_id() != revision.release_id(),
        added: names(&|name| !old.contains_key(name), new),
        changed: names(
            &|name| old.get(name).is_some_and(|d| new.get(name) != Some(d)),
            new,
        ),
        removed: names(&|name| !new.contains_key(name), old),
        settings: before.settings().differences(revision.settings()),
    }))
}

/// A Plan with what its Promote does to each service, as it recorded when
/// it was prepared (D37); `created` are the volumes its Prepare created.
pub(super) fn plan_view(
    db: &Connection,
    plan: &Plan,
    created: Vec<vsdeploy_domain::LogicalName>,
) -> Result<PlanView, PipelineError> {
    let revision = revisions::get(db, plan.revision_id())?.ok_or(PipelineError::NotFound(
        Missing::Revision(plan.revision_id()),
    ))?;
    let release = release(db, revision.release_id())?;
    let mut neighbours: BTreeMap<NetworkName, Vec<NetworkMember>> = BTreeMap::new();
    for joined in plan.networks() {
        if !neighbours.contains_key(&joined.name) {
            let mut members = networks::members(db, joined.network)?;
            members.retain(|member| member.installation != plan.installation_id());
            neighbours.insert(joined.name.clone(), members);
        }
    }
    Ok(PlanView {
        plan: plan.id(),
        revision: revision.id(),
        revision_number: revision.number(),
        release: release.id(),
        release_sequence: release.sequence(),
        release_version: release.definition().version().clone(),
        prepared_against: plan.prepared_against(),
        effects: plan.effects().clone(),
        published: plan.published().to_vec(),
        networks: plan.networks().to_vec(),
        network_changes: network_changes(db, plan)?,
        neighbours,
        restart: plan.strategy().restart().clone(),
        created,
        created_at: plan.created_at(),
    })
}

/// What a Plan changes about the networks its services join. The Plan it was
/// prepared against goes with its Revision; nothing is claimed without it.
fn network_changes(
    db: &Connection,
    plan: &Plan,
) -> Result<Vec<attachment::NetworkChange>, PipelineError> {
    let before = match plan.prepared_against() {
        Some(id) => match plans::get(db, id)? {
            Some(before) => before.networks().to_vec(),
            None => return Ok(Vec::new()),
        },
        None => Vec::new(),
    };
    Ok(attachment::changes(&before, plan.networks()))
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
