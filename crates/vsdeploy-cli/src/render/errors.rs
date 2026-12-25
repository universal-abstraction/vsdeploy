//! Errors on standard error: the first line says what failed and where,
//! the lines below give every detail to act on (docs/contracts/cli-output.md,
//! "Errors"). Plain on purpose: whole IDs, every fact, no abbreviation.
use super::{checks::Checks, operations::check_findings};
use crate::error::CliError;
use vsdeploy_domain::operation::{
    ControlPhase, OperationKind, OperationState, Phase, PromotePhase,
};
use vsdeploy_project::ProjectError;
use vsdeploy_protocol::{OperationDetail, OperationView};
use vsdeploy_workspace::{
    WorkspaceError,
    operations::{OperationAnswer, description, failed_run, failure, negative_check, outcome_text},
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
    if let Some((WorkspaceError::OperationFailed { operation, target }, steps)) = error.cause() {
        details.extend(operation_facts(operation));
        details.extend(way_on(operation, target, Before::of(steps)));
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

fn operation_facts(view: &OperationView) -> Vec<(&'static str, String)> {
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
    facts
}

/// What an operation that did not finish left on its Installation, and how to
/// go on: a Promote or restart stops the application before it starts it, so
/// where it ended decides what is there now. The commands name the
/// operation's Target: a bare `-i` would take it from the context or
/// `VSD_TARGET`, which may be another one.
fn way_on(view: &OperationView, target: &Target, before: Before) -> Vec<(&'static str, String)> {
    let (OperationState::Failed {
        phase: Some(phase), ..
    }
    | OperationState::Interrupted { phase: Some(phase) }) = &view.state
    else {
        return Vec::new();
    };
    let name = view
        .installation_name
        .as_ref()
        .map_or_else(|| "INSTALLATION".to_owned(), ToString::to_string);
    let on = format!("-t {target} -i {name}");
    match (phase, view.kind) {
        (Phase::Promote(PromotePhase::StoppingApplication), _) => match before {
            Before::Nothing => vec![("installed", "nothing yet, no service was started".to_owned())],
            Before::AVersion | Before::Unknown => vec![
                (
                    "installed",
                    "still what ran before; the services this deploy changes are stopped or stopping, and a reboot starts nothing"
                        .to_owned(),
                ),
                ("try", format!("run it again: vsd start {on}")),
            ],
        },
        (
            Phase::Promote(PromotePhase::StartingApplication | PromotePhase::WaitingForReadiness),
            _,
        ) => after_the_switch(&on, before),
        (Phase::Control(ControlPhase::Stopping), OperationKind::Restart) => vec![(
            "try",
            format!("the application is stopped or stopping, run it again: vsd start {on}"),
        )],
        (Phase::Control(ControlPhase::Stopping), OperationKind::Stop) => vec![
            (
                "try",
                format!("a part of the application may still run, stop it again: vsd stop {on}"),
            ),
            ("or", format!("run it again: vsd start {on}")),
        ],
        _ => Vec::new(),
    }
}

/// Once the old version stopped, a Promote makes the new one the installed
/// version before it starts it (domain, "Promote records its intent").
fn after_the_switch(on: &str, before: Before) -> Vec<(&'static str, String)> {
    let old = match before {
        Before::Nothing => "",
        Before::AVersion | Before::Unknown => "what ran before is stopped, ",
    };
    let mut lines = vec![
        (
            "installed",
            format!(
                "the new version, which did not become ready; {old}`vsd start` runs the new one again and a reboot starts nothing"
            ),
        ),
        ("try", format!("vsd logs {on}, then fix forward")),
    ];
    let back = match before {
        Before::Nothing => return lines,
        Before::AVersion => "go back to what ran before",
        Before::Unknown => "go back to what ran before, if anything did",
    };
    lines.push(("or", format!("{back}: vsd rollback {on}")));
    lines
}

/// Whether the Installation ran a version when its Plan was prepared, as the
/// steps of a chain tell; a Promote on its own does not say.
#[derive(Clone, Copy)]
enum Before {
    Nothing,
    AVersion,
    Unknown,
}
impl Before {
    fn of(steps: &[OperationAnswer]) -> Self {
        steps
            .iter()
            .find_map(|step| match step.operation.detail.as_deref() {
                Some(OperationDetail::Prepared(plan)) => Some(plan.prepared_against),
                Some(_) | None => None,
            })
            .map_or(Self::Unknown, |against| {
                against.map_or(Self::Nothing, |_| Self::AVersion)
            })
    }
}
