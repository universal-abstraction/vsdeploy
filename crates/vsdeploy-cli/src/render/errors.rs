//! Errors on standard error: the first line says what failed and where,
//! the lines below give every detail to act on (docs/contracts/cli-output.md,
//! "Errors"). Plain on purpose: whole IDs, every fact, no abbreviation.
use super::{checks::Checks, operations::check_findings};
use crate::error::CliError;
use vsdeploy_domain::operation::{OperationState, Phase, PromotePhase};
use vsdeploy_project::ProjectError;
use vsdeploy_protocol::OperationView;
use vsdeploy_workspace::{
    WorkspaceError,
    operations::{description, failed_run, failure, negative_check, outcome_text},
    target::Target,
};

/// The whole human form of an error, ending with a newline.
pub(crate) fn human(error: &CliError) -> String {
    let stopped = match error {
        CliError::Workspace(WorkspaceError::ChainStopped { chain, .. }) => {
            format!("{chain} stopped: ")
        }
        CliError::Workspace(_)
        | CliError::Project(_)
        | CliError::Scope(_)
        | CliError::Unresolved { .. }
        | CliError::Usage(_)
        | CliError::Io(_)
        | CliError::Problems { .. } => String::new(),
    };
    let head = match (error, error.cause()) {
        (_, Some((WorkspaceError::OperationFailed { target, operation }, _)))
            if negative_check(&operation.state) =>
        {
            format!("{stopped}{}", failure(operation, target))
        }
        (_, Some((WorkspaceError::OperationFailed { target, operation }, _))) => format!(
            "{stopped}{} {}",
            description(operation, target),
            headline(&operation.state)
        ),
        (CliError::Project(ProjectError::Configuration(report)), _) => {
            format!("the Project's manifest is {}", report.status)
        }
        (CliError::Project(project), _) if !project.problems().is_empty() => {
            "the Project cannot be published as it is".to_owned()
        }
        (_, Some((cause, _))) => format!("{stopped}{cause}"),
        (_, None) => error.to_string(),
    };
    let mut lines = vec![format!("Error [{}]: {head}", error.code())];
    lines.extend(failed_checks(error, !stopped.is_empty()));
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

/// "failed while rendering the plan", without the reason, which gets a line
/// of its own.
fn headline(state: &OperationState) -> String {
    let phase =
        |phase: &Option<Phase>| phase.map_or(String::new(), |phase| format!(" while {phase}"));
    match state {
        OperationState::Failed { phase: at, .. } => format!("failed{}", phase(at)),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => outcome_text(state),
    }
}

/// The facts below the first line, in the order a person acts on them.
fn details(error: &CliError) -> Vec<(&'static str, String)> {
    let mut details = Vec::new();
    if let Some((WorkspaceError::OperationFailed { operation, target }, _)) = error.cause() {
        details.extend(operation_facts(operation, target));
    }
    if let CliError::Project(ProjectError::Configuration(report)) = error {
        details.extend(
            report
                .missing
                .iter()
                .map(|field| ("missing", field.clone())),
        );
        details.extend(
            report
                .diagnostics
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
    let remedy = match error.code() {
        "version_mismatch" => Some("vsd server upgrade REMOTE"),
        "busy" => Some("vsd operation list, then wait or cancel it"),
        "store_unknown" => Some(
            "vsd store show -t REMOTE/STORE for a Store that exists, vsd store init REMOTE/STORE for a new one",
        ),
        "project_configuration" => Some("complete deploy/project.toml, then vsd project check"),
        _ => None,
    };
    details.extend(remedy.map(|remedy| ("try", remedy.to_owned())));
    details
}

fn operation_facts(view: &OperationView, target: &Target) -> Vec<(&'static str, String)> {
    let reason = match &view.state {
        OperationState::Failed { error, .. } => Some(error.to_string()),
        // The first line names the check that failed and how.
        OperationState::Succeeded { .. } if negative_check(&view.state) => {
            failed_run(view).is_none().then(|| check_findings(view)).flatten()
        }
        OperationState::Interrupted { .. } => Some(
            "the server stopped while it ran; nothing was repeated, check what runs before you run it again"
                .to_owned(),
        ),
        OperationState::Unknown { .. } => Some(
            "an I/O error came after its result began to be written; check what runs before you run it again"
                .to_owned(),
        ),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. } => None,
    };
    let id = view.operation;
    let took = view.finished_at.map_or(String::new(), |finished| {
        let millis = finished
            .unix_millis()
            .saturating_sub(view.accepted_at.unix_millis());
        format!(", took {}", super::table::span(millis / 1000))
    });
    let mut facts: Vec<(&'static str, String)> = reason
        .into_iter()
        .map(|reason| ("reason", reason))
        .collect();
    facts.push((
        "operation",
        format!("{id} (accepted {}{took})", view.accepted_at.rfc3339()),
    ));
    facts.push(("log", format!("vsd operation log {id}")));
    facts.extend(after_failed_promote(view, target));
    facts
}

/// A Promote that failed once the old version stopped leaves the new one
/// installed (domain, "Promote records its intent"): say what that means
/// and the two ways on, on the operation's Target: a bare `-i` would take
/// the Target from the context or `VSD_TARGET`, which may be another one.
fn after_failed_promote(view: &OperationView, target: &Target) -> Vec<(&'static str, String)> {
    let OperationState::Failed {
        phase:
            Some(Phase::Promote(PromotePhase::StartingApplication | PromotePhase::WaitingForReadiness)),
        ..
    } = view.state
    else {
        return Vec::new();
    };
    let name = view
        .installation_name
        .as_ref()
        .map_or_else(|| "INSTALLATION".to_owned(), ToString::to_string);
    vec![
        (
            "installed",
            "the new version, which is not ready; the old one is stopped, `vsd start` runs the new one again and a reboot starts nothing"
                .to_owned(),
        ),
        (
            "try",
            format!("vsd logs -t {target} -i {name}, then fix forward"),
        ),
        (
            "or",
            format!("go back to what ran before: vsd rollback -t {target} -i {name}"),
        ),
    ]
}
