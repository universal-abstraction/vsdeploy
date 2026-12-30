//! Errors on standard error: the first line says what failed and where,
//! the lines below give every detail to act on (docs/contracts/cli-output.md,
//! "Errors"). An error about an Installation says first whether it runs as
//! before or is not ready; each fact is there once, and an ID only where a
//! command needs it.
use super::{
    advice::Before,
    checks::Checks,
    operations::{check_findings, release_name},
};
use crate::error::CliError;
use vsdeploy_domain::{
    operation::OperationState,
    symptom::{Symptom, told},
};
use vsdeploy_project::ProjectError;
use vsdeploy_protocol::{OperationDetail, OperationView};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::{Chain, Standing},
    operations::{
        OperationAnswer, description, failed_command, failed_run, failed_text, failure,
        negative_check, outcome_text,
    },
    target::{InstallationOn, Target},
};

/// The whole human form of an error, ending with a newline.
pub(crate) fn human(error: &CliError) -> String {
    if let CliError::Reported(source) = error {
        return human(source);
    }
    let stopped = error
        .chain()
        .map_or_else(String::new, |chain| format!("{chain} stopped: "));
    let head = match (error, error.cause()) {
        (_, Some((WorkspaceError::OperationFailed { target, operation }, steps))) => of_operation(
            operation,
            target,
            (error.chain(), steps, error.standing()),
            &stopped,
        ),
        (CliError::Project(ProjectError::Configuration(report)), _) => {
            format!("the Project's manifest is {}", report.status)
        }
        (CliError::Project(project), _) if !project.problems().is_empty() => {
            "the Project cannot be published as it is".to_owned()
        }
        (_, Some((cause, steps))) => match error.ruled_out() {
            Some((target, last)) if let Some(on) = InstallationOn::of(last, target) => {
                format!("{}: {cause}", untouched(steps, error.standing(), on.name))
            }
            Some(_) | None => format!("{stopped}{cause}"),
        },
        (_, None) => error.to_string(),
    };
    let mut lines = vec![format!("Error [{}]: {head}", error.code())];
    lines.extend(failed_checks(error, !stopped.is_empty()));
    if let Some((WorkspaceError::OperationFailed { operation, .. }, _)) = error.cause()
        && let quoted = super::symptoms::quoted(symptoms(&operation.state), "  ")
        && !quoted.is_empty()
    {
        lines.push(String::new());
        lines.extend(quoted);
        lines.push(String::new());
    }
    // A chain said it under the step.
    if error.chain().is_none()
        && let Some((WorkspaceError::OperationFailed { operation, .. }, _)) = error.cause()
    {
        let notices = super::operations::notice_lines(operation);
        lines.extend(notices.iter().map(|line| format!("  {line}")));
    }
    lines.extend(
        error
            .candidates()
            .iter()
            .map(|candidate| format!("  {}", super::candidate_line(candidate))),
    );
    lines.extend(
        details(error)
            .into_iter()
            .map(|(label, value)| format!("  {label:<9}  {value}")),
    );
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// A negative Check answers why it failed (D40): its checks, unless a
/// chain's step lines showed them, and the newest lines of the check that
/// failed, cleaned.
fn failed_checks(error: &CliError, in_chain: bool) -> Vec<String> {
    let Some((WorkspaceError::OperationFailed { operation, .. }, _)) = error.cause() else {
        return Vec::new();
    };
    if !negative_check(&operation.state) {
        return Vec::new();
    }
    let Some(checks) = Checks::of(operation) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if !in_chain {
        lines.extend(super::checks::listed(&checks.lines(None)));
    }
    if let Some(run) = checks.failed() {
        lines.extend(super::checks::output(run, operation.operation));
    }
    lines
}

fn symptoms(state: &OperationState) -> &[Symptom] {
    if let OperationState::Failed { symptoms, .. } = state {
        symptoms
    } else {
        &[]
    }
}

/// The first line about an operation that did not succeed. A chain that ended
/// before it stopped anything says that all runs as before, and an
/// application that did not come up that it is not ready; what else failed is
/// named with what it acted on.
fn of_operation(
    view: &OperationView,
    target: &Target,
    (chain, steps, standing): (Option<Chain>, &[OperationAnswer], Option<&Standing>),
    stopped: &str,
) -> String {
    if let Some(on) = InstallationOn::of(view, target) {
        let name = &on.name;
        if let Some(chain) = chain
            && chain != Chain::Prune
            && view.state.left_what_runs(view.kind)
        {
            return format!("{}: {}", untouched(steps, standing, name), refusal(view));
        }
        let symptoms = symptoms(&view.state);
        if !symptoms.is_empty() {
            let release =
                release(steps).map_or_else(String::new, |release| format!(" of {release}"));
            return format!("{name} is not ready: {}", told(symptoms, &release));
        }
    }
    let what = description(view, target);
    match &view.state {
        OperationState::Failed {
            phase,
            error,
            symptoms,
            ..
        } => {
            let reason = if symptoms.is_empty() {
                error.to_string()
            } else {
                told(symptoms, "")
            };
            format!("{stopped}{what} {}: {reason}", failed_text(*phase))
        }
        OperationState::Succeeded { .. }
            if failed_run(view).is_some() || failed_command(&view.state).is_some() =>
        {
            failure(view, target)
        }
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => {
            format!("{stopped}{what} {}", outcome_text(&view.state))
        }
    }
}

/// What a chain that stopped nothing leaves, as far as its steps tell; that
/// it runs is not said of an Installation with a service that is down.
fn untouched(
    steps: &[OperationAnswer],
    standing: Option<&Standing>,
    name: impl std::fmt::Display,
) -> String {
    match Before::of(steps) {
        Before::AVersion if standing.is_some_and(|now| !now.down.is_empty()) => {
            format!("nothing changed on {name}")
        }
        Before::Nothing => format!("{name} was not deployed"),
        Before::AVersion => format!("{name} runs as before"),
        Before::Stopped => format!("{name} stays stopped"),
        Before::Unknown => format!("nothing changed on {name}"),
    }
}

/// Why a step of a chain ended it.
fn refusal(view: &OperationView) -> String {
    match &view.state {
        OperationState::Failed {
            error, symptoms, ..
        } if symptoms.is_empty() => error.to_string(),
        OperationState::Failed { symptoms, .. } => told(symptoms, ""),
        OperationState::Succeeded { .. } => failed_run(view).map_or_else(
            || outcome_text(&view.state),
            |run| format!("check \"{}\" failed ({})", run.name, run.ended()),
        ),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => {
            let step = vsdeploy_workspace::operations::command_name(view.kind);
            format!("the {step} {}", outcome_text(&view.state))
        }
    }
}

/// The Release a chain deploys, by its prepared Plan.
fn release(steps: &[OperationAnswer]) -> Option<String> {
    steps
        .iter()
        .find_map(|step| match step.operation.detail.as_deref() {
            Some(OperationDetail::Prepared(plan)) => {
                Some(release_name(plan.release_sequence, &plan.release_version))
            }
            Some(_) | None => None,
        })
}

/// The facts below the first line, in the order a person acts on them.
fn details(error: &CliError) -> Vec<(&'static str, String)> {
    let mut details = Vec::new();
    let failed = match error.cause() {
        Some((WorkspaceError::OperationFailed { operation, .. }, _)) => Some(operation),
        Some(_) | None => None,
    };
    details.extend(failed.and_then(|operation| why(operation)));
    details.extend(error.cause().and_then(|(cause, _)| last_known(cause)));
    if let CliError::Project(ProjectError::Configuration(report)) = error {
        details.extend(
            report
                .missing
                .iter()
                .map(|field| ("missing", field.clone())),
        );
        details.extend(
            report
                .problems
                .iter()
                .map(|problem| ("problem", problem.clone())),
        );
    }
    if let CliError::Project(project) = error {
        let problems = project.problems().iter();
        details.extend(problems.map(|problem| ("problem", problem.clone())));
    }
    // A value of the context may be stale: say which values came from
    // where, next to the server's own error (D31).
    details.extend(error.taken().iter().map(|taken| ("taken", taken.clone())));
    details.extend(super::advice::of(error));
    // The one place with the whole ID.
    details.extend(failed.map(|view| ("log", format!("vsd operation log {}", view.operation))));
    details
}

/// The operation of a command that ended before it did, as last seen.
fn last_known(cause: &WorkspaceError) -> Option<(&'static str, String)> {
    let known = if let WorkspaceError::WaitLost { operation, .. }
    | WorkspaceError::Detached {
        last: Some(operation),
        ..
    } = cause
    {
        let seen = if operation.state == OperationState::Accepted {
            String::new()
        } else {
            format!("; when last seen it {}", outcome_text(&operation.state))
        };
        let accepted = operation.accepted_at.rfc3339();
        format!("{} (accepted {accepted}{seen})", operation.operation)
    } else if let WorkspaceError::SubmissionUnknown { sent, .. }
    | WorkspaceError::SubmissionInterrupted(sent) = cause
    {
        sent.id.to_string()
    } else {
        return None;
    };
    Some(("operation", known))
}

/// What the first line does not say about how an operation ended.
fn why(view: &OperationView) -> Option<(&'static str, String)> {
    let reason = match &view.state {
        OperationState::Succeeded { .. } if negative_check(&view.state) => {
            failed_run(view).is_none().then(|| check_findings(view)).flatten()?
        }
        OperationState::Interrupted { .. } => {
            "the server stopped while it ran; nothing was repeated, check what runs before you run it again"
                .to_owned()
        }
        OperationState::Unknown { .. } => {
            "an I/O error came after its result began to be written; check what runs before you run it again"
                .to_owned()
        }
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Failed { .. }
        | OperationState::Succeeded { .. } => return None,
    };
    Some(("why", reason))
}
