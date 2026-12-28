//! Human output and the versioned JSON presentation contract (schema 17).
use crate::commands::once;
use crate::error::{CliError, Result};
use crate::render::{Render, Style, plan::Canvas};
use serde::Serialize;
use std::io::IsTerminal as _;
use vsdeploy_project::{ConfigurationReport, ProjectError};
use vsdeploy_workspace::{WorkspaceError, error::Sent, operations::failed_command};

const SCHEMA: u32 = 17;

/// What a command prints on standard output (`-o`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Format {
    /// The human form of the command's group.
    Text,
    /// `text` with more columns and full IDs.
    Wide,
    /// The versioned JSON document.
    Json,
    /// Only the IDs the command created, chose or listed, one per line.
    Id,
}

#[derive(Serialize)]
struct Success<'a, T> {
    schema: u32,
    result: &'a T,
}

#[derive(Serialize)]
struct Failure<'a> {
    schema: u32,
    error: ErrorView<'a>,
}

#[derive(Serialize)]
struct ErrorView<'a> {
    code: &'a str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    configuration: Option<&'a ConfigurationReport>,
    /// The Target and last known state of the operation the error is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a vsdeploy_workspace::target::Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<&'a vsdeploy_protocol::OperationView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<vsdeploy_domain::OperationId>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    steps: &'a [vsdeploy_workspace::operations::OperationAnswer],
    /// What a person can do about a refusal, as the rule says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    remedy: Option<vsdeploy_domain::Remedy>,
    /// What an ambiguous prefix matched (D27a).
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    candidates: &'a [vsdeploy_protocol::selector::Candidate],
    /// The Installations that fit an address that is not one of them (D61).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    addresses: Vec<String>,
    /// The values the command took from the context or the environment,
    /// when the server did not find what it names (D31).
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    taken: &'a [String],
}

fn print<T: Serialize>(value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|_| CliError::Usage("output serialization failed".into()))?;
    println!("{text}");
    Ok(())
}

/// The presentation flags of this invocation (`--columns`, `--no-trunc`),
/// set once by `main` before any command runs.
#[derive(Debug, Default)]
pub(crate) struct Presentation {
    pub(crate) columns: Option<Vec<String>>,
    pub(crate) whole: bool,
}
impl Presentation {
    pub(crate) fn style(&self, wide: bool) -> Style<'_> {
        let mut style = Style::new(wide);
        style.whole = self.whole;
        match &self.columns {
            Some(columns) => style.with_columns(columns),
            None => style,
        }
    }
}

static PRESENTATION: std::sync::OnceLock<Presentation> = std::sync::OnceLock::new();

pub(crate) fn present(presentation: Presentation) {
    let _ = PRESENTATION.set(presentation);
}

pub(crate) fn presentation() -> &'static Presentation {
    PRESENTATION.get_or_init(Presentation::default)
}

/// What standard error is: a terminal of some width, and whether color and
/// redrawn lines are welcome there.
pub(crate) fn canvas() -> Canvas {
    let stderr = std::io::stderr();
    Canvas {
        columns: terminal_size::terminal_size_of(&stderr).map(|(width, _)| usize::from(width.0)),
        color: stderr.is_terminal() && std::env::var_os("NO_COLOR").is_none(),
    }
}

/// Print a command result in the chosen format.
pub(crate) fn result<T: Render>(value: &T, format: Format) -> Result<()> {
    match format {
        Format::Json => print(&Success {
            schema: SCHEMA,
            result: value,
        }),
        Format::Id => {
            let ids = value
                .ids()
                .ok_or_else(|| CliError::Usage("this command prints no ID".into()))?;
            for id in ids {
                println!("{id}");
            }
            Ok(())
        }
        Format::Text | Format::Wide => {
            let style = presentation().style(format == Format::Wide);
            let text = value.text(&style)?;
            if !text.is_empty() {
                println!("{text}");
            }
            if let Some(hint) = value.hint() {
                eprintln!("{hint}");
            }
            Ok(())
        }
    }
}

pub(crate) fn error(error: &CliError, json: bool) {
    // The command inside the service printed what it had to say.
    if let CliError::Exited(_) = error {
        return;
    }
    // What the command printed is the one document; the exit status says
    // that it found problems or lacks a part.
    if json
        && matches!(
            error,
            CliError::Problems { .. } | CliError::Partial { .. } | CliError::Reported(_)
        )
    {
        return;
    }
    if !json {
        eprint!("{}", crate::render::errors::human(error));
        return;
    }
    if let Err(fallback) = print(&failure(error)) {
        eprintln!("Error [{}]: {error} ({fallback})", error.code());
    }
}

/// The one JSON document of a failed command.
fn failure(error: &CliError) -> Failure<'_> {
    let configuration = if let CliError::Project(ProjectError::Configuration(report)) = error {
        Some(report.as_ref())
    } else {
        None
    };
    let cause = error.cause().map(|(cause, _)| cause);
    let operation_id = if let Some(
        WorkspaceError::Detached { id, .. }
        | WorkspaceError::SubmissionInterrupted(Sent { id, .. })
        | WorkspaceError::SubmissionNotSent {
            sent: Sent { id, .. },
            ..
        }
        | WorkspaceError::SubmissionUnknown {
            sent: Sent { id, .. },
            ..
        },
    ) = cause
    {
        Some(*id)
    } else {
        None
    };
    Failure {
        schema: SCHEMA,
        error: ErrorView {
            code: error.code(),
            message: error.to_string(),
            configuration,
            target: cause.and_then(WorkspaceError::target),
            operation: error.operation(),
            operation_id,
            steps: error.steps(),
            remedy: cause.and_then(WorkspaceError::remedy),
            candidates: error.candidates(),
            addresses: error.addresses(),
            taken: error.taken(),
        },
    }
}

/// The exit code of a `vsd` that stands for a command it runs elsewhere: the
/// command's own, or one that programs rarely use when `vsd` failed.
pub(crate) fn exit_code_of_command(error: &CliError) -> std::process::ExitCode {
    const FAILED: u8 = 125;
    let code = match (error, error.cause()) {
        (CliError::Exited(code), _) => *code,
        (_, Some((WorkspaceError::OperationFailed { operation, .. }, _))) => {
            failed_command(&operation.state).map_or(FAILED, |ran| once::exit_code(ran.end))
        }
        (
            _,
            Some((
                WorkspaceError::Detached { .. }
                | WorkspaceError::SubmissionInterrupted(_)
                | WorkspaceError::Interrupted { .. },
                _,
            )),
        ) => crate::progress::INTERRUPTED,
        _ => FAILED,
    };
    std::process::ExitCode::from(code)
}

pub(crate) fn exit_code(error: &CliError) -> std::process::ExitCode {
    use vsdeploy_workspace::operations::negative;
    if let CliError::Exited(code) = error {
        return std::process::ExitCode::from(*code);
    }
    let code = match error.cause() {
        Some((
            WorkspaceError::Detached { .. }
            | WorkspaceError::SubmissionInterrupted(_)
            | WorkspaceError::UploadInterrupted
            | WorkspaceError::Interrupted { .. },
            _,
        )) => crate::progress::INTERRUPTED,
        Some((WorkspaceError::OperationFailed { operation, .. }, _))
            if negative(&operation.state) =>
        {
            3
        }
        None if matches!(error, CliError::Project(ProjectError::Interrupted)) => 130,
        Some(_) | None => 1,
    };
    std::process::ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::{
        OperationId, ProjectId, StoreId, Timestamp, Version,
        operation::{AccessClass, OperationKind, OperationState, Scope},
        value::Reason,
    };
    use vsdeploy_protocol::OperationView;

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Document {
        schema: u32,
        error: ErrorDocument,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ErrorDocument {
        code: String,
        message: String,
        target: String,
        operation: OperationView,
    }

    #[test]
    fn a_failed_operation_is_one_error_document_with_its_target_and_state() {
        let view = OperationView {
            operation: crate::render::fixed_id::<OperationId>(40),
            kind: OperationKind::ReleasePublish,
            access: AccessClass::Mutation,
            scope: Scope::project(
                crate::render::fixed_id::<StoreId>(41),
                crate::render::fixed_id::<ProjectId>(42),
            ),
            state: OperationState::Failed {
                phase: None,
                error: Reason::new("cancelled by operation x").unwrap(),
                remedy: None,
            },
            cancel: None,
            server_version: Version::new("0.8.0").unwrap(),
            accepted_at: Timestamp::from_unix_millis(1),
            finished_at: Some(Timestamp::from_unix_millis(2)),
            installation_name: None,
            project_name: None,
            detail: None,
        };
        let error = CliError::from(WorkspaceError::OperationFailed {
            target: "box/main".parse().unwrap(),
            operation: Box::new(view.clone()),
        });
        let text = serde_json::to_string(&failure(&error)).unwrap();
        let document: Document = serde_json::from_str(&text).unwrap();
        assert_eq!(document.schema, SCHEMA);
        assert_eq!(document.error.code, "operation_failed");
        assert_eq!(document.error.target, "box/main");
        assert_eq!(document.error.operation, view);
        assert!(
            document
                .error
                .message
                .ends_with("on box/main failed: cancelled by operation x"),
            "{}",
            document.error.message
        );
    }
}
