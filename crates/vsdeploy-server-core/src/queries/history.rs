//! The history of a Project: one entry per command, also of a command that a
//! client ran as several operations.
use super::{bounded_page, detail::operation_view, resolve, views};
use crate::{
    pipeline::PipelineError,
    store::{Store, operations, plans, revisions},
};
use rusqlite::Connection;
use vsdeploy_domain::{
    PlanId, ProjectId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, StoreId, Version,
    operation::{Operation, OperationRequest, OperationResult, OperationState, RemovedRevision},
    revision::Revision,
};
use vsdeploy_protocol::{
    COMMAND_STEPS_MAX, CommandView, InstallationSelector, OperationAbout, OperationEntry,
    OperationList, OperationPage, selector::ReleaseLabel,
};

pub(super) fn operation_list(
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
        steps: query.steps,
    };
    let store = store.info().id;
    let found = operations::page(db, store, project, &page)?;
    let (operations, next) = bounded_page(&found, limit, Operation::id, |operation| {
        entry(db, store, operation, query.steps)
    })?;
    Ok(OperationPage { operations, next })
}

/// The entry of the command whose newest operation is `newest`, or of that
/// operation alone.
fn entry(
    db: &Connection,
    store: StoreId,
    newest: &Operation,
    alone: bool,
) -> Result<OperationEntry, PipelineError> {
    let steps = if alone {
        Vec::new()
    } else {
        operations::steps(db, newest)?
    };
    let (Some(first), Some(step)) = (steps.first(), newest.step_of()) else {
        return Ok(OperationEntry {
            operation: operation_view(db, store, newest, false)?,
            command: None,
            about: about(db, newest)?,
        });
    };
    let mut version = None;
    for step in steps.iter().rev() {
        version = about(db, step)?;
        if version.is_some() {
            break;
        }
    }
    let count = u32::try_from(steps.len()).unwrap_or(u32::MAX);
    let cut = count.saturating_sub(COMMAND_STEPS_MAX) as usize;
    Ok(OperationEntry {
        operation: operation_view(db, store, ending(newest, &steps), false)?,
        about: version,
        command: Some(CommandView {
            chain: step.chain,
            started_at: first.accepted_at(),
            finished_at: newest.finished_at(),
            count,
            steps: steps
                .iter()
                .skip(cut)
                .map(|step| operation_view(db, store, step, false))
                .collect::<Result<_, _>>()?,
        }),
    })
}

/// The step that says how the command ended ([`OperationEntry`]).
fn ending<'a>(newest: &'a Operation, steps: &'a [Operation]) -> &'a Operation {
    if !newest.is_finished() {
        return newest;
    }
    let went_well = |step: &Operation| match step.state() {
        OperationState::Succeeded { result } => {
            !matches!(result, OperationResult::Check(outcome) if !outcome.passed)
        }
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Failed { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => false,
    };
    steps
        .iter()
        .rfind(|step| !went_well(step))
        .unwrap_or(newest)
}

/// What a succeeded operation made or did.
pub(super) fn result(operation: &Operation) -> Option<&OperationResult> {
    match operation.state() {
        OperationState::Succeeded { result } => Some(result),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Failed { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => None,
    }
}

/// The version an operation was about.
pub(super) fn about(
    db: &Connection,
    operation: &Operation,
) -> Result<Option<OperationAbout>, PipelineError> {
    match operation.request() {
        OperationRequest::Check(command) => return of_plan(db, command.plan),
        OperationRequest::Promote(command) => {
            let about = of_plan(db, command.plan)?;
            if about.is_some() {
                return Ok(about);
            }
        }
        OperationRequest::Prepare(command) => return of_revision(db, command.revision),
        OperationRequest::Run(command) => {
            return command
                .revision
                .map_or(Ok(None), |revision| of_revision(db, revision));
        }
        OperationRequest::ReleasePublish(_)
        | OperationRequest::ReleaseRemove(_)
        | OperationRequest::InstallationCreate(_)
        | OperationRequest::InstallationConfigure(_)
        | OperationRequest::InstallationRemove(_)
        | OperationRequest::RevisionCreate(_)
        | OperationRequest::RevisionCopy(_)
        | OperationRequest::RevisionRemove(_)
        | OperationRequest::Start(_)
        | OperationRequest::Stop(_)
        | OperationRequest::Restart(_)
        | OperationRequest::Cancel(_)
        | OperationRequest::NetworkCreate(_)
        | OperationRequest::NetworkRemove(_) => {}
    }
    match result(operation) {
        Some(OperationResult::Release(id)) => {
            Ok(label(db, *id)?.map(|release| version(None, release)))
        }
        Some(OperationResult::Revision(id)) => of_revision(db, *id),
        Some(OperationResult::Configured(configured)) => match configured.revision {
            Some(id) => of_revision(db, id),
            None => Ok(None),
        },
        Some(OperationResult::Promoted(promoted)) => of_revision(db, promoted.selection.revision()),
        Some(OperationResult::Selection(selection)) => of_revision(db, selection.revision()),
        Some(
            result @ (OperationResult::ReleaseRemoved(_) | OperationResult::RevisionRemoved(_)),
        ) => Ok(of_removed(result)),
        Some(
            OperationResult::Installation(_)
            | OperationResult::Prepared(_)
            | OperationResult::Check(_)
            | OperationResult::Ran(_)
            | OperationResult::InstallationRemoved(_)
            | OperationResult::Network(_)
            | OperationResult::NetworkRemoved(_)
            | OperationResult::Done,
        )
        | None => Ok(None),
    }
}

fn version(revision: Option<RevisionNumber>, release: ReleaseLabel) -> OperationAbout {
    OperationAbout {
        revision,
        replaces: None,
        release,
    }
}
fn named(sequence: ReleaseSequence, version: &Version) -> ReleaseLabel {
    ReleaseLabel {
        sequence,
        version: version.clone(),
    }
}

/// The version a removal or a Prepare removed, as it recorded it.
fn of_removed(result: &OperationResult) -> Option<OperationAbout> {
    if let OperationResult::RevisionRemoved(removed) = result {
        Some(of_removed_revision(removed))
    } else if let OperationResult::Prepared(prepared) = result {
        prepared.displaced.as_ref().map(of_removed_revision)
    } else if let OperationResult::ReleaseRemoved(removed) = result {
        Some(version(None, named(removed.sequence, &removed.version)))
    } else {
        None
    }
}

pub(super) fn of_removed_revision(removed: &RemovedRevision) -> OperationAbout {
    let release = named(removed.release_sequence, &removed.release_version);
    version(removed.number, release)
}

/// The label of a Release, also of one that was removed since.
fn label(db: &Connection, id: ReleaseId) -> Result<Option<ReleaseLabel>, PipelineError> {
    if let Some(release) = crate::store::releases::get(db, id)? {
        let version = release.definition().version();
        return Ok(Some(named(release.sequence(), version)));
    }
    let removed = operations::removed(db, &id)?;
    Ok(removed.as_ref().and_then(of_removed).map(|it| it.release))
}

/// A Revision and its Release, also of one that was removed since.
fn of_revision(db: &Connection, id: RevisionId) -> Result<Option<OperationAbout>, PipelineError> {
    let Some(revision) = revisions::get(db, id)? else {
        let removed = operations::removed(db, &id)?;
        return Ok(removed.as_ref().and_then(of_removed));
    };
    let release = label(db, revision.release_id())?;
    Ok(release.map(|release| version(Some(revision.number()), release)))
}

/// The Revision of a Plan that was removed with it.
fn of_removed_plan(db: &Connection, id: PlanId) -> Result<Option<OperationAbout>, PipelineError> {
    match operations::prepared_revision(db, id)? {
        Some(revision) => of_revision(db, revision),
        None => Ok(None),
    }
}

/// The Revision of a Plan, and the one it was to replace.
fn of_plan(db: &Connection, id: PlanId) -> Result<Option<OperationAbout>, PipelineError> {
    let Some(plan) = plans::get(db, id)? else {
        return of_removed_plan(db, id);
    };
    let Some(about) = of_revision(db, plan.revision_id())? else {
        return Ok(None);
    };
    let before = match views::prepared_against(db, &plan)? {
        Some((_, revision, _)) => Some(Revision::number(&revision)),
        None => match plan.prepared_against() {
            Some(before) => of_removed_plan(db, before)?.and_then(|about| about.revision),
            None => None,
        },
    };
    Ok(Some(OperationAbout {
        replaces: before.filter(|before| Some(*before) != about.revision),
        ..about
    }))
}
