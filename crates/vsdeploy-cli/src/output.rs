//! Human output and the versioned JSON presentation contract (schema 17).
use crate::again::Again;
use crate::commands::once;
use crate::error::{CliError, Result};
use crate::render::{Render, Style, paint, plan::Canvas};
use crate::say;
use serde::Serialize;
use std::{borrow::Cow, io::IsTerminal as _};
use vsdeploy_domain::check::clean_output;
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

/// The exit code when the reader of standard output is gone, the one a shell
/// reports for a program that ended by SIGPIPE.
const CLOSED_OUTPUT: u8 = 141;

/// Write to standard output, the one way a command does it: `println!`
/// panics when the reader is gone (`vsd release list | head -1`).
pub(crate) fn write(bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(bytes)
        .and_then(|()| stdout.flush())
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                CliError::ClosedOutput
            } else {
                CliError::Io(error)
            }
        })
}

pub(crate) fn line(text: &str) -> Result<()> {
    write(format!("{text}\n").as_bytes())
}

/// What an application printed, as standard output may show it: a terminal
/// gets no control sequences, because the application may log what
/// strangers send it. A file or a pipe gets the text as it is.
pub(crate) fn application_text(text: &str) -> Cow<'_, str> {
    if std::io::stdout().is_terminal() {
        Cow::Owned(clean_lines(text))
    } else {
        Cow::Borrowed(text)
    }
}

/// Each line on its own, so a sequence that one line opens and never ends
/// does not hide the lines after it.
fn clean_lines(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| match line.strip_suffix('\n') {
            Some(line) => clean_output(line) + "\n",
            None => clean_output(line),
        })
        .collect()
}

fn print<T: Serialize>(value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|_| CliError::Usage("output serialization failed".into()))?;
    line(&text)
}

/// The presentation flags of this invocation (`--columns`, `--no-trunc`),
/// set once by `main` before any command runs.
#[derive(Debug, Default)]
pub(crate) struct Presentation {
    pub(crate) columns: Option<Vec<String>>,
    pub(crate) whole: bool,
    /// The command line, for advice that prints it again with an option.
    pub(crate) typed: Again,
}
impl Presentation {
    pub(crate) fn style(&self, wide: bool) -> Style<'_> {
        let mut style = Style::new(wide);
        style.whole = self.whole;
        style.color = std::io::stdout().is_terminal() && colors();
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
        color: stderr.is_terminal() && colors(),
    }
}

/// Whether a terminal gets color and redrawn lines: a dumb one shows their
/// control sequences as text.
fn colors() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::env::var_os("TERM").is_none_or(|it| it != "dumb")
}

/// An error on standard error, for a person.
pub(crate) fn tell(error: &CliError) {
    let text = crate::render::errors::human(error);
    let color = canvas().color;
    match text.split_once("]: ") {
        Some((head, rest)) if color => {
            eprint!("{}: {rest}", paint::failure(&format!("{head}]"), color));
        }
        Some(_) | None => eprint!("{text}"),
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
                line(&id)?;
            }
            Ok(())
        }
        Format::Text | Format::Wide => {
            let style = presentation().style(format == Format::Wide);
            let text = value.text(&style)?;
            if !text.is_empty() {
                if value.verbatim() {
                    line(&text)?;
                } else {
                    line(&say::own(&text))?;
                }
            }
            if let Some(hint) = value.hint() {
                eprintln!("{hint}");
            }
            Ok(())
        }
    }
}

pub(crate) fn error(error: &CliError, json: bool) {
    // Nobody reads the answer any more and nothing else went wrong, or the
    // command inside the service printed what it had to say.
    if matches!(error, CliError::ClosedOutput | CliError::Exited(_)) {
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
        tell(error);
        return;
    }
    if let Err(fallback) = print(&failure(error)) {
        eprintln!("Error [{}]: {error} ({fallback})", error.code());
    }
}

/// The one JSON document of a command line that makes no command.
pub(crate) fn refused(message: &str) {
    let failure = Failure {
        schema: SCHEMA,
        error: ErrorView {
            code: "invalid_input",
            message: message.to_owned(),
            configuration: None,
            target: None,
            operation: None,
            operation_id: None,
            steps: &[],
            remedy: None,
            candidates: &[],
            addresses: Vec::new(),
            taken: &[],
        },
    };
    if print(&failure).is_err() {
        eprintln!("Error [invalid_input]: {message}");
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
            message: say::own(&error.to_string()).into_owned(),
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
/// command's own, that of clap for a command line that makes no command, or
/// one that programs rarely use when `vsd` failed.
pub(crate) fn exit_code_of_command(error: &CliError) -> std::process::ExitCode {
    const FAILED: u8 = 125;
    let code = match (error, error.cause()) {
        (CliError::Exited(code), _) => *code,
        (CliError::Usage(_), _) => 2,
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
        None if matches!(error, CliError::ClosedOutput) => CLOSED_OUTPUT,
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
    fn a_line_of_an_application_changes_neither_the_terminal_nor_other_lines() {
        let text = "a \u{1b}]0;title\u{7}b\n\u{1b}[2Jcleared\n\u{1b}]never ended\nnext\rfake\nlast";
        assert_eq!(clean_lines(text), "a b\ncleared\n\nnextfake\nlast");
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
                symptoms: Vec::new(),
            },
            cancel: None,
            notices: Vec::new(),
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
