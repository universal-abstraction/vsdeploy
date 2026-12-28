//! Answers to queries (`queries!` in the protocol): one function per query,
//! each over one read snapshot. The subject is loaded and must belong to the
//! expected Project, as for commands. A download answer comes with its bytes,
//! which the session sends after the answer.
use crate::{
    pipeline::{Missing, PipelineError, check_project, named},
    store::{
        Store, StoreError, StoreRoot, changes, checks, execs, installations, logs, networks,
        operations, payloads, plans, releases, revisions, scoped,
    },
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use vsdeploy_backend::{LogRequest, Logs, Observation, Work};
use vsdeploy_domain::{
    ProjectId, ReleaseId, RuleError,
    config_set::ConfigSet,
    installation::Installation,
    operation::{Operation, OperationResult, OperationState},
    payload::Payload,
    release::Release,
};
use vsdeploy_protocol::{
    ChangeCursor, ChangePage, ChangeRecord, ConfigDownload, ExamplesDownload, ExecList, ExecPage,
    InstallationDetail, InstallationList, InstallationPage, InstallationSelector, InstallationShow,
    NetworkDetail, NetworkList, NetworkPage, NetworkShow, PageLimit, QueryRequest, QueryResult,
    ReleaseDetail, ReleaseExamples, ReleaseList, ReleasePage, ReleaseShow, ResourceView,
    RevisionConfigGet,
};
use vsdeploy_protocol::{
    InstallationEntry, InstallationLogs, LogsDownload, RuntimeView, ServiceView,
};
use vsdeploy_protocol::{
    OPERATION_LOG_PART_MAX, OperationList, OperationLog, OperationLogDownload, OperationPage,
    PlanShow, PlanView, RevisionEntry, RevisionList, RevisionPage, RevisionShow, StoreDescribe,
};

/// What reads of the running system need: the backend's observation and logs,
/// and a `Work` that writes no operation log.
pub struct Probe<'a> {
    pub observation: &'a dyn Observation,
    pub logs: &'a dyn Logs,
    pub work: &'a mut dyn Work,
}

/// An answer, and the bytes that follow it when it is a download.
#[derive(Debug)]
pub struct Answered {
    pub result: QueryResult,
    pub download: Vec<u8>,
}
impl From<QueryResult> for Answered {
    fn from(result: QueryResult) -> Self {
        Self {
            result,
            download: Vec::new(),
        }
    }
}

/// The changes of one Project after `since`; `next` is the cursor of the last
/// one, or `since` when there is none.
pub(crate) fn changes(
    db: &Connection,
    project: ProjectId,
    since: ChangeCursor,
    limit: PageLimit,
) -> Result<ChangePage, StoreError> {
    let found = changes::page(db, project, since.get(), limit.get())?;
    let records: Vec<ChangeRecord> = found
        .into_iter()
        .map(|change| ChangeRecord {
            cursor: ChangeCursor::new(change.position),
            object: change.object,
            operation: change.operation,
        })
        .collect();
    let next = records.last().map_or(since, |record| record.cursor);
    Ok(ChangePage { records, next })
}

/// Answer `query` for a client that expects `project`; a query of the Store's
/// own objects needs none. Without a `probe` the runtime is reported
/// unavailable and logs are refused.
pub fn answer(
    store: &Store,
    project: Option<ProjectId>,
    query: &QueryRequest,
    probe: Option<&mut Probe<'_>>,
) -> Result<Answered, PipelineError> {
    let db = store.read()?;
    let root = store.root();
    match query {
        QueryRequest::ReleaseList(query) => {
            release_list(&db, named(project)?, query).map(|page| QueryResult::from(page).into())
        }
        QueryRequest::ReleaseShow(query) => release_show(&db, named(project)?, query)
            .map(|detail| QueryResult::from(Box::new(detail)).into()),
        QueryRequest::ReleaseExamples(query) => release_examples(&db, root, named(project)?, query),
        QueryRequest::InstallationList(query) => {
            installation_list(&db, named(project)?, query, probe)
                .map(|page| QueryResult::from(page).into())
        }
        QueryRequest::InstallationShow(query) => {
            installation_show(&db, named(project)?, query, probe)
                .map(|detail| QueryResult::from(Box::new(detail)).into())
        }
        QueryRequest::RevisionConfigGet(query) => {
            revision_config(&db, root, named(project)?, query)
        }
        QueryRequest::InstallationLogs(query) => {
            let plan = logged_plan(&db, named(project)?, query)?;
            // The backend reads for as long as the journal is large; an open
            // snapshot would keep the WAL from being checkpointed meanwhile.
            drop(db);
            installation_logs(&plan, query, probe)
        }
        QueryRequest::RevisionList(query) => {
            revision_list(&db, named(project)?, query).map(|page| QueryResult::from(page).into())
        }
        QueryRequest::RevisionShow(query) => revision_show(&db, named(project)?, query)
            .map(|entry| QueryResult::from(Box::new(entry)).into()),
        QueryRequest::PlanShow(query) => plan_show(&db, store, named(project)?, query)
            .map(|plan| QueryResult::from(Box::new(plan)).into()),
        QueryRequest::OperationList(query) => operation_list(&db, store, named(project)?, query)
            .map(|page| QueryResult::from(page).into()),
        QueryRequest::OperationLog(query) => operation_log(&db, store, project, query),
        QueryRequest::Resolve(query) => {
            resolve::resolve(&db, project, query).map(|resolved| QueryResult::from(resolved).into())
        }
        QueryRequest::NetworkList(query) => {
            network_list(&db, query).map(|page| QueryResult::from(page).into())
        }
        QueryRequest::NetworkShow(query) => {
            network_show(&db, query).map(|network| QueryResult::from(network).into())
        }
        QueryRequest::Overview(query) => {
            overview::overview(&db, query, probe).map(|page| QueryResult::from(page).into())
        }
        QueryRequest::Find(query) => {
            overview::find(&db, query).map(|found| QueryResult::from(found).into())
        }
        QueryRequest::ExecList(query) => {
            exec_list(&db, named(project)?, query).map(|page| QueryResult::from(page).into())
        }
        QueryRequest::StoreDescribe(StoreDescribe {}) => {
            Ok(QueryResult::from(overview::describe(store, probe)).into())
        }
    }
}

fn release_list(
    db: &Connection,
    project: ProjectId,
    query: &ReleaseList,
) -> Result<ReleasePage, PipelineError> {
    let limit = usize::from(query.limit.get());
    let found = releases::page(
        db,
        project,
        query.before,
        query.limit.get().saturating_add(1),
    )?;
    let (releases, next) = bounded_page(&found, limit, Release::sequence, |release| {
        views::release_summary(db, release)
    })?;
    Ok(ReleasePage { releases, next })
}

/// The share of a message frame the rows of one page may take; the rest is
/// left for the answer around them.
const PAGE_BYTES: usize = vsdeploy_protocol::MAX_FRAME / 2;

/// The views of a page from `found`, fetched with one row more than
/// `limit`: at most `limit` rows, and no more than fit in [`PAGE_BYTES`]
/// (the first row always). `next` is the key of the last row kept when more
/// remain, so a client continues where this page stopped.
fn bounded_page<R, V: serde::Serialize, K>(
    found: &[R],
    limit: usize,
    key: impl Fn(&R) -> K,
    mut view: impl FnMut(&R) -> Result<V, PipelineError>,
) -> Result<(Vec<V>, Option<K>), PipelineError> {
    let mut views = Vec::new();
    let mut bytes = 0;
    let mut last = None;
    let mut more = false;
    for (index, row) in found.iter().enumerate() {
        if index == limit {
            more = true;
            break;
        }
        let built = view(row)?;
        let size = vsdeploy_protocol::encoded_len(&built)
            .map_err(|error| PipelineError::Invalid(error.to_string()))?;
        if !views.is_empty() && bytes + size > PAGE_BYTES {
            more = true;
            break;
        }
        bytes += size;
        views.push(built);
        last = Some(key(row));
    }
    Ok((views, more.then_some(last).flatten()))
}

fn load_release(
    db: &Connection,
    project: ProjectId,
    id: ReleaseId,
) -> Result<Release, PipelineError> {
    let release = views::release(db, id)?;
    check_project(Some(project), Some(release.project_id()))?;
    Ok(release)
}

fn release_show(
    db: &Connection,
    project: ProjectId,
    query: &ReleaseShow,
) -> Result<ReleaseDetail, PipelineError> {
    let release = load_release(db, project, query.release)?;
    views::release_detail(db, &release)
}

/// The example file of every config the Release declares, read from its
/// stored source archive (checked when it was published).
fn release_examples(
    db: &Connection,
    root: &StoreRoot,
    project: ProjectId,
    query: &ReleaseExamples,
) -> Result<Answered, PipelineError> {
    let release = load_release(db, project, query.release)?;
    let configs = release.definition().sections().configs();
    let paths = configs
        .values()
        .map(|spec| spec.example().clone())
        .collect();
    let found = payloads::read_source_members(root, release.package(), &paths)?;
    let mut files = BTreeMap::new();
    for (name, spec) in configs {
        // Several configs may start from the same example file.
        let bytes = found.get(spec.example()).cloned().ok_or_else(|| {
            PipelineError::Invalid(format!(
                "the source archive of Release {} lacks {}",
                release.id(),
                spec.example()
            ))
        })?;
        files.insert(name.clone(), bytes);
    }
    let bytes = encode(files)?;
    let answer = ExamplesDownload {
        release: release.id(),
        payload: payload(&bytes)?,
    };
    Ok(Answered {
        result: answer.into(),
        download: bytes,
    })
}

fn encode(files: BTreeMap<vsdeploy_domain::ConfigName, Vec<u8>>) -> Result<Vec<u8>, PipelineError> {
    ConfigSet::new(files)
        .and_then(|set| set.encode())
        .map_err(|error| PipelineError::Invalid(error.to_string()))
}

fn payload(bytes: &[u8]) -> Result<Payload, PipelineError> {
    Payload::of(bytes).map_err(|error| PipelineError::Invalid(error.to_string()))
}

fn installation_list(
    db: &Connection,
    project: ProjectId,
    query: &InstallationList,
    probe: Option<&mut Probe<'_>>,
) -> Result<InstallationPage, PipelineError> {
    let limit = usize::from(query.limit.get());
    let found = installations::page(
        db,
        project,
        query.after.as_ref(),
        query.limit.get().saturating_add(1),
    )?;
    // Observe the candidates together; the lookahead row only signals continuation.
    let candidates: Vec<_> = found.iter().take(limit).collect();
    let observed = runtimes(db, &candidates, probe)?;
    let entries = candidates.into_iter().zip(observed).map(|(row, runtime)| {
        views::installation_summary(db, row).map(|summary| InstallationEntry { summary, runtime })
    });
    installation_page(entries, found.len() > limit)
}

fn installation_page(
    entries: impl IntoIterator<Item = Result<InstallationEntry, PipelineError>>,
    mut more: bool,
) -> Result<InstallationPage, PipelineError> {
    let mut installations = Vec::new();
    let mut bytes = 0;
    for entry in entries {
        let entry = entry?;
        let size = vsdeploy_protocol::encoded_len(&entry)
            .map_err(|error| PipelineError::Invalid(error.to_string()))?;
        if size > PAGE_BYTES - bytes {
            if installations.is_empty() {
                return Err(PipelineError::Invalid(format!(
                    "Installation {} exceeds the list page size limit",
                    entry.summary.name
                )));
            }
            more = true;
            break;
        }
        bytes += size;
        installations.push(entry);
    }
    let next = if more {
        installations.last().map(|entry| entry.summary.name.clone())
    } else {
        None
    };
    Ok(InstallationPage {
        installations,
        next,
    })
}

fn installation_show(
    db: &Connection,
    project: ProjectId,
    query: &InstallationShow,
    probe: Option<&mut Probe<'_>>,
) -> Result<InstallationDetail, PipelineError> {
    let installation = resolve::installation(db, project, &query.installation)?;
    // Commands that only resolve the Installation do not observe it.
    let runtime = if query.observe {
        runtimes(db, &[&installation], probe)?.pop()
    } else {
        None
    };
    let latest_revision = installation
        .latest_revision()
        .map(|id| revisions::get(db, id))
        .transpose()?
        .flatten()
        .map(|revision| views::revision_summary(&revision));
    let failed_check = match installation.prepared() {
        Some(prepared) => checks::of_plan(db, prepared.plan())?
            .last()
            .filter(|check| !check.passed())
            .map(views::check_view),
        None => None,
    };
    let fallback = match installation.attention() {
        Some(_) => resolve::previous(db, &installation)?.map(|revision| revision.number()),
        None => None,
    };
    Ok(InstallationDetail {
        summary: views::installation_summary(db, &installation)?,
        resources: installation
            .resources()
            .iter()
            .map(|(name, resource)| {
                let view = ResourceView {
                    id: resource.id(),
                    storage: resource.storage().clone(),
                    state: resource.state().clone(),
                };
                (name.clone(), view)
            })
            .collect(),
        latest_revision,
        settings: views::settings(db, &installation)?,
        runtime,
        failed_check,
        fallback,
        created_by: installation.created_by(),
        updated_by: installation.updated_by(),
    })
}

/// What runs of each Installation, observed together: one look at the
/// backend for all of them. A backend that cannot
/// answer makes the views unavailable, never the query fail.
fn runtimes(
    db: &Connection,
    installations: &[&Installation],
    probe: Option<&mut Probe<'_>>,
) -> Result<Vec<RuntimeView>, PipelineError> {
    let plans = installations
        .iter()
        .map(|installation| active_plan(db, installation))
        .collect::<Result<Vec<_>, _>>()?;
    let active: Vec<&vsdeploy_domain::plan::Plan> = plans.iter().flatten().collect();
    let observed = if active.is_empty() {
        Ok(std::collections::BTreeMap::new())
    } else if let Some(probe) = probe {
        probe
            .observation
            .observe(&active, probe.work)
            .map_err(|error| error.to_string())
    } else {
        Err("this server does not observe its backend".to_owned())
    };
    Ok(plans
        .iter()
        .map(|plan| match (plan, &observed) {
            (None, _) => RuntimeView::NothingActive,
            (Some(plan), Ok(observed)) => observed.get(&plan.id()).map_or_else(
                || RuntimeView::Unavailable {
                    reason: vsdeploy_domain::Reason::lossy("the backend did not report it"),
                },
                |status| view_of(plan, status),
            ),
            (Some(_), Err(reason)) => RuntimeView::Unavailable {
                reason: vsdeploy_domain::Reason::lossy(reason),
            },
        })
        .collect())
}

/// One instance's observed state as the client sees it.
fn view_of(
    plan: &vsdeploy_domain::plan::Plan,
    status: &vsdeploy_backend::InstanceStatus,
) -> RuntimeView {
    RuntimeView::Observed {
        autostart: status.autostart,
        isolated: status.isolated,
        unread: status.unread.as_deref().map(vsdeploy_domain::Reason::lossy),
        services: plan
            .services()
            .iter()
            .map(|(name, service)| {
                let observed = status.services.get(name);
                let view = ServiceView {
                    on_change: service.on_change(),
                    state: observed.map_or(vsdeploy_domain::status::RunState::Unknown, |o| o.state),
                    current: observed
                        .and_then(|o| o.digest)
                        .map(|digest| digest == service.digest()),
                    facts: observed.map_or_default(|o| o.facts.clone()),
                    ports: plan
                        .published()
                        .iter()
                        .filter(|port| &port.service == name)
                        .cloned()
                        .collect(),
                    networks: plan
                        .networks()
                        .iter()
                        .filter(|joined| &joined.service == name)
                        .cloned()
                        .collect(),
                };
                (name.clone(), view)
            })
            .collect(),
    }
}

fn active_plan(
    db: &Connection,
    installation: &Installation,
) -> Result<Option<vsdeploy_domain::plan::Plan>, PipelineError> {
    Ok(installation
        .active()
        .map(|selection| plans::get(db, selection.plan()))
        .transpose()?
        .flatten())
}

/// The active Plan of an Installation that has one.
pub(crate) fn running_plan(
    db: &Connection,
    installation: &Installation,
) -> Result<vsdeploy_domain::plan::Plan, PipelineError> {
    active_plan(db, installation)?.ok_or_else(|| {
        PipelineError::Refused(format!(
            "Installation {} runs nothing yet; promote a Plan first",
            installation.id()
        ))
    })
}

fn exec_list(
    db: &Connection,
    project: ProjectId,
    query: &ExecList,
) -> Result<ExecPage, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    let execs = execs::newest(db, installation.id(), query.limit.get())?;
    Ok(ExecPage { execs })
}

/// The active Plan, whose logs `query` asks for.
fn logged_plan(
    db: &Connection,
    project: ProjectId,
    query: &InstallationLogs,
) -> Result<vsdeploy_domain::plan::Plan, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    installation.ensure_active()?;
    running_plan(db, &installation)
}

/// Bounded logs of the active Plan: a private read, never stored.
fn installation_logs(
    plan: &vsdeploy_domain::plan::Plan,
    query: &InstallationLogs,
    probe: Option<&mut Probe<'_>>,
) -> Result<Answered, PipelineError> {
    let probe = probe.ok_or_else(|| {
        PipelineError::Refused("this server cannot read its backend's logs".to_owned())
    })?;
    let request = LogRequest {
        services: &query.services,
        lines: query.lines.get(),
        filter: &query.filter,
        after: query.after.as_ref(),
    };
    let text = probe
        .logs
        .read(plan, &request, probe.work)
        .map_err(|error| PipelineError::Refused(error.to_string()))?;
    let answer = LogsDownload {
        installation: query.installation,
        plan: plan.id(),
        truncated: text.truncated,
        cursor: text.cursor,
        lost: text.lost,
        payload: payload(&text.text)?,
    };
    Ok(Answered {
        result: answer.into(),
        download: text.text,
    })
}

/// `config pull`: the files of a Revision of the Installation, the newest
/// when none is named.
fn revision_config(
    db: &Connection,
    root: &StoreRoot,
    project: ProjectId,
    query: &RevisionConfigGet,
) -> Result<Answered, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    installation.ensure_active()?;
    let none = || {
        PipelineError::Refused(format!(
            "Installation {} has no Revision yet; push a configuration first",
            installation.id()
        ))
    };
    let latest = installation.latest_revision().ok_or_else(none)?;
    let base = installation.newest_number().ok_or_else(none)?;
    let id = query.revision.unwrap_or(latest);
    let revision = scoped::revision(db, installation.id(), id)?
        .ok_or(PipelineError::NotFound(Missing::Revision(id)))?;
    let set = payloads::load_configs(root, installation.id(), revision.config())?;
    let bytes = set
        .encode()
        .map_err(|error| PipelineError::Invalid(error.to_string()))?;
    let answer = ConfigDownload {
        revision: id,
        release: revision.release_id(),
        settings: revision.settings().clone(),
        base,
        payload: payload(&bytes)?,
    };
    Ok(Answered {
        result: answer.into(),
        download: bytes,
    })
}

fn revision_list(
    db: &Connection,
    project: ProjectId,
    query: &RevisionList,
) -> Result<RevisionPage, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    let limit = usize::from(query.limit.get());
    let found = revisions::page(
        db,
        installation.id(),
        query.before,
        query.limit.get().saturating_add(1),
    )?;
    let (revisions, next) = bounded_page(
        &found,
        limit,
        vsdeploy_domain::revision::Revision::number,
        |revision| views::revision_entry(db, &installation, revision.id()),
    )?;
    Ok(RevisionPage { revisions, next })
}

fn revision_show(
    db: &Connection,
    project: ProjectId,
    query: &RevisionShow,
) -> Result<RevisionEntry, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    scoped::revision(db, installation.id(), query.revision)?
        .ok_or(PipelineError::NotFound(Missing::Revision(query.revision)))?;
    views::revision_entry(db, &installation, query.revision)
}

/// The Installation's prepared Plan, with the volumes its Prepare recorded.
fn plan_show(
    db: &Connection,
    store: &Store,
    project: ProjectId,
    query: &PlanShow,
) -> Result<PlanView, PipelineError> {
    let installation =
        resolve::installation(db, project, &InstallationSelector::Id(query.installation))?;
    let prepared = installation.prepared();
    if prepared.map(|selection| selection.plan()) != Some(query.plan) {
        return Err(RuleError::NotPrepared(query.plan).into());
    }
    let plan = scoped::plan(db, installation.id(), query.plan)?
        .ok_or(RuleError::NotPrepared(query.plan))?;
    let by = operations::get(db, store.info().id, plan.created_by())?;
    let created = match by.as_ref().map(Operation::state) {
        Some(OperationState::Succeeded {
            result: OperationResult::Prepared(prepared),
        }) => prepared.created.clone(),
        Some(_) | None => Vec::new(),
    };
    views::plan_view(db, &plan, created)
}

/// The networks of the Store that are not removed, by name.
fn network_list(db: &Connection, query: &NetworkList) -> Result<NetworkPage, PipelineError> {
    let limit = usize::from(query.limit.get());
    let found = networks::page(
        db,
        query.after.as_ref(),
        query.limit.get().saturating_add(1),
    )?;
    let (networks, next) = bounded_page(
        &found,
        limit,
        |network| network.name().clone(),
        |network| views::network_summary(db, network),
    )?;
    Ok(NetworkPage { networks, next })
}

fn network_show(db: &Connection, query: &NetworkShow) -> Result<NetworkDetail, PipelineError> {
    let network = networks::by_name(db, &query.name)?
        .ok_or_else(|| PipelineError::NotFound(Missing::NetworkName(query.name.clone())))?;
    views::network_detail(db, &network)
}

fn operation_list(
    db: &Connection,
    store: &Store,
    project: ProjectId,
    query: &OperationList,
) -> Result<OperationPage, PipelineError> {
    if let Some(id) = query.installation {
        resolve::installation(db, project, &InstallationSelector::Id(id))?;
    }
    let limit = usize::from(query.limit.get());
    let page = operations::Page {
        installation: query.installation,
        before: query.before,
        limit: query.limit.get().saturating_add(1),
    };
    let found = operations::page(db, store.info().id, project, &page)?;
    let store = store.info().id;
    let (operations, next) = bounded_page(
        &found,
        limit,
        vsdeploy_domain::operation::Operation::id,
        |operation| detail::operation_view(db, store, operation, false),
    )?;
    Ok(OperationPage { operations, next })
}

/// A part of an operation log after a byte offset, with the operation's state
/// read first: when that state is final, nothing is written after it, so a
/// part that reaches the end of the log completes it.
fn operation_log(
    db: &Connection,
    store: &Store,
    project: Option<ProjectId>,
    query: &OperationLog,
) -> Result<Answered, PipelineError> {
    let operation = operations::get(db, store.info().id, query.operation)?
        .ok_or(PipelineError::NotFound(Missing::Operation(query.operation)))?;
    check_project(project, operation.scope().project_id())?;
    let (bytes, length) = logs::read_part(
        store.root(),
        operation.id(),
        query.offset,
        OPERATION_LOG_PART_MAX,
    )?;
    let offset = query.offset.min(length);
    let next = offset.saturating_add(bytes.len() as u64);
    let answer = OperationLogDownload {
        operation: detail::operation_view(db, store.info().id, &operation, false)?,
        offset,
        next,
        complete: operation.finished_at().is_some() && next == length,
        payload: payload(&bytes)?,
    };
    Ok(Answered {
        result: QueryResult::from(Box::new(answer)),
        download: bytes,
    })
}

mod detail;
mod overview;
mod resolve;
mod views;

pub(crate) use detail::operation_view;

#[cfg(test)]
mod tests;
