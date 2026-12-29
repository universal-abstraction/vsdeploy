//! The view of an operation, with what it did once it succeeded (D25),
//! built from the records when the server answers.
use super::{history::about, views};
use crate::{
    pipeline::PipelineError,
    store::{checks, installations, networks, operations, plans, projects, releases, revisions},
};
use rusqlite::Connection;
use vsdeploy_domain::{
    PlanId, RevisionId, StoreId,
    check::CheckRun,
    effect::Effects,
    operation::{Operation, OperationRequest, OperationResult, OperationState},
};
use vsdeploy_protocol::{CancelledOperation, CheckRunsView, OperationDetail, OperationView};

/// The view of `operation` with the names of its Project and Installation and, when
/// `detailed` and it succeeded, its detail.
pub(crate) fn operation_view(
    db: &Connection,
    store: StoreId,
    operation: &Operation,
    detailed: bool,
) -> Result<OperationView, PipelineError> {
    let mut view = OperationView::from(operation);
    if let Some(id) = operation.scope().installation_id() {
        view.installation_name = installations::get(db, id)?.map(|found| found.name().clone());
    }
    if let Some(id) = operation.scope().project_id() {
        view.project_name = projects::get(db, id)?.map(|found| found.name().clone());
    }
    if detailed && let OperationState::Succeeded { result } = operation.state() {
        view.detail = detail(db, store, operation, result)?.map(Box::new);
    } else if detailed && let OperationRequest::Check(command) = operation.request() {
        view.detail = checking(db, operation, command.plan)?.map(Box::new);
    }
    Ok(view)
}

/// The output of a Check that its operation's view carries, over all its
/// runs: well under a frame's 1 MiB.
const SHOWN_OUTPUT: usize = 256 * 1024;

/// Keep the output of `runs` within [`SHOWN_OUTPUT`], so no number of checks
/// makes the view too large to send: that of a check that did not pass
/// first, then that of the newest. The others say their output was cut; the
/// operation log has all of it.
fn fit_output(runs: &mut [CheckRun]) {
    let mut budget = SHOWN_OUTPUT;
    let mut kept: Vec<&mut CheckRun> = runs.iter_mut().rev().collect();
    kept.sort_by_key(|run| run.passed());
    for run in kept {
        if run.output.len() <= budget {
            budget -= run.output.len();
        } else {
            run.output.clear();
            run.output_cut = true;
            budget = 0;
        }
    }
}

/// A Check operation without a verdict: the checks its Plan's Release
/// declares and the runs recorded so far (D40). The runs stay visible when
/// the Plan, its Revision or its Release was removed since; then only the
/// checks that ran are known. `None` when nothing is known.
fn checking(
    db: &Connection,
    operation: &Operation,
    plan: PlanId,
) -> Result<Option<OperationDetail>, PipelineError> {
    let mut runs = checks::runs_of(db, operation.id())?;
    fit_output(&mut runs);
    let declared = match declared_checks(db, plan)? {
        Some(declared) => declared,
        None if runs.is_empty() => return Ok(None),
        None => runs.iter().map(|run| run.name).collect(),
    };
    Ok(Some(OperationDetail::Checking(CheckRunsView {
        plan,
        declared,
        runs,
    })))
}

/// The names of the checks the Release of this Plan declares, if the Plan,
/// its Revision and its Release are still there.
fn declared_checks(
    db: &Connection,
    plan: PlanId,
) -> Result<Option<Vec<vsdeploy_domain::check::CheckName>>, PipelineError> {
    let Some(plan) = plans::get(db, plan)? else {
        return Ok(None);
    };
    let Some(revision) = revisions::get(db, plan.revision_id())? else {
        return Ok(None);
    };
    let Some(release) = releases::get(db, revision.release_id())? else {
        return Ok(None);
    };
    Ok(Some(
        release
            .definition()
            .sections()
            .checks()
            .iter()
            .map(vsdeploy_domain::manifest::CheckSpec::name)
            .collect(),
    ))
}

fn detail(
    db: &Connection,
    store: StoreId,
    operation: &Operation,
    result: &OperationResult,
) -> Result<Option<OperationDetail>, PipelineError> {
    let gone = || Ok(Some(OperationDetail::Gone));
    match result {
        OperationResult::Release(id) => match releases::get(db, *id)? {
            Some(release) => Ok(Some(OperationDetail::Published(views::release_detail(
                db, &release,
            )?))),
            None => gone(),
        },
        OperationResult::Installation(id) => match installations::get(db, *id)? {
            Some(installation) => Ok(Some(OperationDetail::InstallationCreated(
                views::installation_summary(db, &installation)?,
            ))),
            None => gone(),
        },
        OperationResult::Network(id) => match networks::get(db, *id)? {
            Some(network) => Ok(Some(OperationDetail::NetworkCreated(
                views::network_summary(db, &network)?,
            ))),
            None => gone(),
        },
        OperationResult::Revision(id) => created(db, *id).map(Some),
        OperationResult::Configured(configured) => match configured.revision {
            Some(id) => created(db, id).map(Some),
            None => settled(db, operation),
        },
        OperationResult::Prepared(prepared) => match plans::get(db, prepared.plan)? {
            Some(plan) => Ok(Some(OperationDetail::Prepared(Box::new(views::plan_view(
                db,
                &plan,
                prepared.created.clone(),
            )?)))),
            None => gone(),
        },
        OperationResult::Check(outcome) => checked(db, operation, outcome.check),
        OperationResult::Selection(selection) => requested(db, operation, selection.plan()),
        // The effects are the Promote's own record: they stay as they were
        // when its Plan, or the Plan it was compared with, is removed.
        OperationResult::Promoted(promoted) => started(db, operation, promoted.effects.clone()),
        OperationResult::Done => done(db, store, operation),
        OperationResult::Ran(_) => Ok(about(db, operation)?.map(OperationDetail::Ran)),
        OperationResult::ReleaseRemoved(_)
        | OperationResult::RevisionRemoved(_)
        | OperationResult::InstallationRemoved(_)
        | OperationResult::NetworkRemoved(_) => Ok(None),
    }
}

/// The Revision an operation made.
fn created(db: &Connection, id: RevisionId) -> Result<OperationDetail, PipelineError> {
    let Some(revision) = revisions::get(db, id)? else {
        return Ok(OperationDetail::Gone);
    };
    let Some(installation) = installations::get(db, revision.installation_id())? else {
        return Ok(OperationDetail::Gone);
    };
    let troubles = views::Troubles::of(db, installation.id())?;
    let entry = views::revision_entry(db, &installation, &troubles, id)?;
    Ok(OperationDetail::RevisionCreated(entry))
}

/// The settings after a change that made no Revision.
fn settled(
    db: &Connection,
    operation: &Operation,
) -> Result<Option<OperationDetail>, PipelineError> {
    let Some(id) = operation.scope().installation_id() else {
        return Ok(None);
    };
    Ok(Some(match installations::get(db, id)? {
        Some(installation) => OperationDetail::Settled(views::settings(db, &installation)?),
        None => OperationDetail::Gone,
    }))
}

/// The Check a Check operation recorded.
fn checked(
    db: &Connection,
    operation: &Operation,
    id: vsdeploy_domain::id::CheckId,
) -> Result<Option<OperationDetail>, PipelineError> {
    let OperationRequest::Check(command) = operation.request() else {
        return Ok(None);
    };
    let found = checks::of_plan(db, command.plan)?
        .into_iter()
        .find(|check| check.id() == id);
    Ok(Some(found.map_or(OperationDetail::Gone, |check| {
        let mut view = views::check_view(&check);
        fit_output(&mut view.runs);
        OperationDetail::Checked(view)
    })))
}

/// What runs after a Promote, start or restart, with what it did to each
/// service (D37).
fn started(
    db: &Connection,
    operation: &Operation,
    effects: Effects,
) -> Result<Option<OperationDetail>, PipelineError> {
    let Some(id) = operation.scope().installation_id() else {
        return Ok(None);
    };
    Ok(Some(match installations::get(db, id)? {
        Some(installation) => OperationDetail::Started {
            installation: views::installation_summary(db, &installation)?,
            effects,
        },
        None => OperationDetail::Gone,
    }))
}

/// A start or restart does what was asked to every service of its Plan.
fn requested(
    db: &Connection,
    operation: &Operation,
    plan: PlanId,
) -> Result<Option<OperationDetail>, PipelineError> {
    let Some(action) = operation.request().info().kind().requested() else {
        return Ok(None);
    };
    match plans::get(db, plan)? {
        Some(plan) => started(db, operation, plan.requested(action)),
        None => Ok(Some(OperationDetail::Gone)),
    }
}

/// A stop shows the stopped Installation; a cancel the operation it was
/// recorded on.
fn done(
    db: &Connection,
    store: StoreId,
    operation: &Operation,
) -> Result<Option<OperationDetail>, PipelineError> {
    if let OperationRequest::Cancel(cancel) = operation.request() {
        return Ok(match operations::get(db, store, cancel.operation)? {
            Some(target) => {
                let target = operation_view(db, store, &target, false)?;
                Some(OperationDetail::Cancelled(CancelledOperation {
                    operation: target.operation,
                    kind: target.kind,
                    state: target.state,
                    installation_name: target.installation_name,
                }))
            }
            None => Some(OperationDetail::Gone),
        });
    }
    if let OperationRequest::Stop(stop) = operation.request() {
        return Ok(match installations::get(db, stop.installation)? {
            Some(installation) => Some(OperationDetail::Stopped(views::installation_summary(
                db,
                &installation,
            )?)),
            None => Some(OperationDetail::Gone),
        });
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::check::{CheckName, CheckRunOutcome};

    /// However much the checks of a Release print, the view of the operation
    /// fits into a message, and the output kept is that of the check a person
    /// asks about.
    #[test]
    fn the_output_of_a_view_is_bounded_and_keeps_the_failed_check() {
        let size = SHOWN_OUTPUT / 4;
        let run = |index: usize, outcome| CheckRun {
            name: CheckName::new(&format!("check-{index}")).unwrap(),
            service: "app".parse().unwrap(),
            command: Vec::new(),
            outcome,
            duration_ms: 1,
            output: "x".repeat(size),
            output_cut: false,
        };
        let mut runs = vec![run(0, CheckRunOutcome::TimedOut)];
        runs.extend((1..10).map(|index| run(index, CheckRunOutcome::Passed)));
        fit_output(&mut runs);
        let kept: Vec<usize> = (0..10).filter(|&at| !runs[at].output.is_empty()).collect();
        assert_eq!(kept, [0, 7, 8, 9]);
        for run in &runs {
            assert_eq!(run.output_cut, run.output.is_empty(), "{}", run.name);
        }
    }
}
