//! What a command that uses local state or talks to a server can fail with.
//! Each kind of local state has its own error type; this one gathers them
//! with the server's answers and the ways an operation can end.
use crate::{
    deploy::{Chain, Standing},
    home::HomeError,
    operations::{OperationAnswer, command_name, description, failed_command, negative_check},
    remote::{InvalidRemoteName, RemoteError, RemoteLoadError},
    target::{InstallationOn, InvalidTarget, Target},
    user::UserConfigError,
    workdir::{PrivateError, context::ContextError, copy::CopyError},
};
use vsdeploy_client::transport::{Failure, Stage};
use vsdeploy_domain::{ConfigName, IdPrefix, OperationId, operation::OperationKind};
use vsdeploy_protocol::{ErrorCode, OperationView, selector::Candidate};

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    // What this machine holds.
    #[error(transparent)]
    Home(#[from] HomeError),
    #[error(transparent)]
    Target(#[from] InvalidTarget),
    #[error(transparent)]
    RemoteName(#[from] InvalidRemoteName),
    #[error(transparent)]
    Profile(#[from] RemoteLoadError),
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error(transparent)]
    UserConfig(#[from] UserConfigError),
    #[error(transparent)]
    Private(#[from] PrivateError),
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error(transparent)]
    Copy(#[from] CopyError),
    #[error("ticket {path}: {message}")]
    Ticket {
        path: std::path::PathBuf,
        message: String,
    },
    /// The profile of a ticket's Target names another Store than the one the
    /// operation was sent to.
    #[error(
        "operation {operation} was sent to another Store than the profile of {target} names now"
    )]
    TicketElsewhere {
        operation: OperationId,
        target: Target,
    },
    /// Several local tickets start with the prefix (D27a).
    #[error("{} tickets match '{prefix}'. Use a longer ID", .candidates.len())]
    AmbiguousTicket {
        prefix: IdPrefix,
        candidates: Vec<Candidate>,
    },
    #[error("local I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot {operation} {path}: {source}")]
    LocalIo {
        operation: &'static str,
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    InvalidId(#[from] vsdeploy_domain::InvalidId),
    #[error(transparent)]
    InvalidValue(#[from] vsdeploy_domain::ValueError),
    /// A local refusal that has no type of its own yet.
    #[error("invalid input: {0}")]
    Input(String),

    // What the server said.
    #[error("transport failure: {0}")]
    Transport(String),
    /// No session or bootstrap command started on a Remote, or it ended
    /// before it answered.
    #[error("{}", unreachable(.destination, .failure))]
    Unreachable {
        destination: String,
        failure: Failure,
        /// The command that shows what the transport itself says.
        trial: String,
    },
    /// The connection of an open session was lost.
    #[error("{0}")]
    Lost(Failure),
    /// The server is of a version that speaks another protocol.
    #[error("{message}")]
    OtherVersion {
        server: vsdeploy_domain::Version,
        protocol: u32,
        message: String,
    },
    /// One of several servers asked at once took longer than it is given.
    #[error("no answer in {seconds} s")]
    Unanswered { seconds: u64 },
    /// The server refused or failed a request; `code` is the protocol's. An
    /// ambiguous prefix lists what it matched (D27a).
    #[error("{message}")]
    Server {
        code: ErrorCode,
        message: String,
        candidates: Vec<Candidate>,
        /// What a person can do about it.
        remedy: Option<Box<vsdeploy_domain::Remedy>>,
    },
    /// The server refused a submission before recording anything (D27b).
    #[error("{message}")]
    NotAccepted {
        target: Target,
        code: ErrorCode,
        message: String,
        remedy: Option<Box<vsdeploy_domain::Remedy>>,
    },

    // How an operation ended, or how following it ended.
    /// A waited-for operation ended without success; the error carries its
    /// state, so one answer says what happened.
    #[error("{}", crate::operations::failure(.operation, .target))]
    OperationFailed {
        target: Target,
        operation: Box<OperationView>,
    },
    #[error("the wait for {} was cut off: {source}", description(.operation, .target))]
    WaitLost {
        target: Target,
        /// As it was last seen: the server has it, and it goes on there.
        operation: Box<OperationView>,
        #[source]
        source: Box<Self>,
    },
    /// The submission did not leave this machine whole: the server does not
    /// have it.
    #[error("{sent} was not sent: {source}")]
    SubmissionNotSent {
        sent: Sent,
        #[source]
        source: Box<Self>,
    },
    /// The submission left, and no answer says whether it was accepted.
    #[error("whether the server accepted {sent} is unknown: {source}")]
    SubmissionUnknown {
        sent: Sent,
        #[source]
        source: Box<Self>,
    },
    /// Interrupted while the command's content was being put (D28): nothing
    /// was submitted and no ticket was written.
    #[error(
        "interrupted while sending the command's content; nothing was submitted, run the command again"
    )]
    UploadInterrupted,
    /// Interrupted while the submission was being sent: the server may or
    /// may not have accepted it.
    #[error("interrupted while {0} was being sent; whether the server accepted it is unknown")]
    SubmissionInterrupted(Sent),
    /// Interrupted where nothing was being sent or followed: before the
    /// next operation of a command, or at its question.
    #[error("interrupted; nothing else was submitted")]
    Interrupted { target: Target },
    #[error("the wait for {} was interrupted", .last.as_ref().map_or_else(|| format!("operation {id}"), |view| description(view, .target)))]
    Detached {
        id: OperationId,
        target: Target,
        last: Option<Box<OperationView>>,
    },
    #[error("{chain} stopped: {source}")]
    ChainStopped {
        chain: Chain,
        /// Where its steps ran.
        target: Target,
        steps: Vec<OperationAnswer>,
        /// The Revision the chain made for itself is removed again.
        withdrawn: bool,
        /// How the Installation stood after the chain, when the server said.
        standing: Option<Box<Standing>>,
        #[source]
        source: Box<Self>,
    },
    /// Files were edited here, nobody is asked, and the command does not say
    /// whether they go along.
    #[error(
        "{} edited here and not on {copy}, and nobody is asked whether that goes along",
        crate::workdir::copy::were(files)
    )]
    Unsent {
        copy: Box<InstallationOn>,
        files: Vec<ConfigName>,
    },
    /// A new or edited file still has the word an example puts in the place of
    /// a value, in the line named with it.
    #[error("{}; nothing was deployed to {on}", example_values(files))]
    ExampleValue {
        on: Box<InstallationOn>,
        files: Vec<(ConfigName, usize)>,
    },
    /// The code of the directory is taken only when a person sees it or the
    /// command says it.
    #[error(
        "nobody is asked whether the code in this directory goes to {0}, and the command does not say so"
    )]
    CodeNotNamed(Box<InstallationOn>),
    /// Neither the command nor the directory has the code.
    #[error("the code to deploy is not named, and this is not the directory of the Project of {0}")]
    NoCodeHere(Box<InstallationOn>),
    /// What waits may be somebody else's: without a question it is named.
    #[error(
        "nobody is asked whether the prepared version of {0} is the right one, and the command does not name its Plan"
    )]
    PlanNotNamed(Box<InstallationOn>),
    /// A change alone would start an application that was stopped.
    #[error("{0} is stopped, and this change would start it")]
    WouldStart(Box<InstallationOn>),
    /// A submission prepared through one link was handed to another: it is
    /// sent only to the Store its ticket names and its content was put in.
    #[error(
        "operation {operation} was prepared for {prepared} and cannot be sent through a link to {link}, another Store or Project"
    )]
    ForeignSubmission {
        operation: OperationId,
        prepared: Box<Target>,
        link: Box<Target>,
    },
    /// A rule of the server that this side applies before it asks a person.
    #[error(transparent)]
    Rule(#[from] vsdeploy_domain::RuleError),
    /// A person did not confirm a step, or no terminal could ask and no
    /// `--yes` was given: nothing was changed.
    #[error("{0}")]
    NotConfirmed(String),
}

pub type Result<T> = std::result::Result<T, WorkspaceError>;

/// An operation this command wanted to send, as it is known without an
/// answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub id: OperationId,
    pub kind: OperationKind,
    pub target: Target,
}
impl std::fmt::Display for Sent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} on {}", command_name(self.kind), self.target)
    }
}

/// What the session said, kind for kind: the workspace adds no meaning to
/// an answer of the server.
impl From<vsdeploy_client::ClientError> for WorkspaceError {
    fn from(error: vsdeploy_client::ClientError) -> Self {
        use vsdeploy_client::ClientError;
        match error {
            ClientError::Io(source) => Self::Io(source),
            ClientError::Transport(message) => Self::Transport(message),
            ClientError::Lost(failure) => Self::Lost(failure),
            ClientError::Server {
                code,
                message,
                candidates,
                remedy,
            } => Self::Server {
                code,
                message,
                candidates,
                remedy,
            },
            ClientError::OtherVersion {
                server,
                protocol,
                message,
            } => Self::OtherVersion {
                server,
                protocol,
                message,
            },
            ClientError::InvalidValue(error) => Self::InvalidValue(error),
        }
    }
}

/// A submission that cannot be encoded was never sent.
impl From<vsdeploy_protocol::CodecError> for WorkspaceError {
    fn from(error: vsdeploy_protocol::CodecError) -> Self {
        Self::Transport(error.to_string())
    }
}

/// "app.env still has the example value CHANGEME in line 3".
fn example_values(files: &[(ConfigName, usize)]) -> String {
    let files = files
        .iter()
        .map(|(file, line)| format!("{file} still has the example value CHANGEME in line {line}"));
    files.collect::<Vec<_>>().join(", ")
}

/// Who could not do what: a server that answers with an error was reached.
fn unreachable(destination: &str, failure: &Failure) -> String {
    match failure.stage {
        Stage::Connecting | Stage::Starting | Stage::Running => {
            format!("cannot reach the server on {destination}: {failure}")
        }
        Stage::Refused => format!("vsd-server on {destination} says: {failure}"),
    }
}

impl WorkspaceError {
    /// The individual error and the ordered steps of a chain, if applicable.
    pub fn parts(&self) -> (&Self, &[OperationAnswer]) {
        if let Self::ChainStopped { steps, source, .. } = self {
            (source, steps)
        } else {
            (self, &[])
        }
    }

    /// The chain this error stopped.
    pub fn chain(&self) -> Option<Chain> {
        if let Self::ChainStopped { chain, .. } = self {
            Some(*chain)
        } else {
            None
        }
    }

    /// Whether the chain this error stopped removed the Revision it had made.
    pub fn withdrawn(&self) -> bool {
        matches!(
            self,
            Self::ChainStopped {
                withdrawn: true,
                ..
            }
        )
    }

    /// How the Installation stood after the chain this error stopped.
    pub fn standing(&self) -> Option<&Standing> {
        if let Self::ChainStopped { standing, .. } = self {
            standing.as_deref()
        } else {
            None
        }
    }

    /// The Target of a command that sent or followed operations, whatever is
    /// known of their outcome.
    pub fn target(&self) -> Option<&Target> {
        let cause = self.parts().0;
        if let Self::OperationFailed { target, .. }
        | Self::WaitLost { target, .. }
        | Self::Detached { target, .. }
        | Self::NotAccepted { target, .. }
        | Self::Interrupted { target } = cause
        {
            Some(target)
        } else if let Self::SubmissionNotSent { sent, .. }
        | Self::SubmissionUnknown { sent, .. }
        | Self::SubmissionInterrupted(sent) = cause
        {
            Some(&sent.target)
        } else if let Self::ChainStopped { target, .. } = self {
            Some(target)
        } else {
            None
        }
    }

    /// A submission the server of `target` refused with `reply`.
    pub(crate) fn not_accepted(target: Target, reply: vsdeploy_protocol::ErrorReply) -> Self {
        Self::NotAccepted {
            target,
            code: reply.code,
            message: reply.message,
            remedy: reply.remedy,
        }
    }

    /// What a person can do about it, as the rule that refused says it.
    pub fn remedy(&self) -> Option<vsdeploy_domain::Remedy> {
        let cause = self.parts().0;
        if let Self::Server { remedy, .. } | Self::NotAccepted { remedy, .. } = cause {
            remedy.as_deref().cloned()
        } else if let Self::OperationFailed { operation, .. } = cause
            && let vsdeploy_domain::operation::OperationState::Failed { remedy, .. } =
                &operation.state
        {
            remedy.clone()
        } else if let Self::Rule(rule) = cause {
            rule.remedy()
        } else {
            None
        }
    }

    /// What an ambiguous prefix matched, so a longer one can be copied.
    pub fn candidates(&self) -> &[Candidate] {
        if let Self::Server { candidates, .. } | Self::AmbiguousTicket { candidates, .. } =
            self.parts().0
        {
            candidates
        } else {
            &[]
        }
    }

    pub fn operation(&self) -> Option<&OperationView> {
        let cause = self.parts().0;
        if let Self::OperationFailed { operation, .. } | Self::WaitLost { operation, .. } = cause {
            Some(operation)
        } else if let Self::Detached { last, .. } = cause {
            last.as_deref()
        } else {
            None
        }
    }

    /// The code of the error in a front end's machine-readable answer.
    pub fn code(&self) -> &str {
        match self {
            Self::Home(_) => "environment",
            Self::Target(_) => "invalid_target",
            Self::RemoteName(_) => "invalid_remote",
            Self::Profile(RemoteLoadError::Missing(_)) => "remote_missing",
            Self::Profile(
                RemoteLoadError::Read { .. }
                | RemoteLoadError::Decode { .. }
                | RemoteLoadError::Name { .. }
                | RemoteLoadError::Canonicalize { .. },
            ) => "remote_invalid",
            Self::Remote(RemoteError::UnknownStore(_)) => "store_unknown",
            Self::Remote(
                RemoteError::Decode { .. }
                | RemoteError::Schema(_)
                | RemoteError::InvalidField { .. },
            )
            | Self::InvalidValue(_)
            | Self::Input(_)
            | Self::TicketElsewhere { .. } => "invalid_input",
            Self::UserConfig(_) => "user_config",
            Self::Private(_)
            | Self::Context(ContextError::Private(_))
            | Self::Copy(CopyError::Private(_)) => "private_directory",
            Self::Context(_) => "context",
            Self::Copy(CopyError::Edited { .. }) | Self::Unsent { .. } => "unpushed_changes",
            Self::Copy(CopyError::ChangedOnServer { .. }) => "changed_on_server",
            Self::Copy(_) => "configuration_copy",
            Self::ExampleValue { .. } => "example_value",
            Self::CodeNotNamed(_) | Self::NoCodeHere(_) => "code_not_named",
            Self::PlanNotNamed(_) => "plan_not_named",
            Self::WouldStart(_) => "stopped",
            Self::InvalidId(_) => "invalid_id",
            Self::Io(_) | Self::LocalIo { .. } => "local_io",
            Self::Transport(_)
            | Self::Unreachable { .. }
            | Self::Lost(_)
            | Self::Unanswered { .. } => "transport",
            Self::OtherVersion { .. } => server_code(ErrorCode::VersionMismatch),
            Self::Ticket { .. } => "ticket",
            Self::NotConfirmed(_) => "not_confirmed",
            Self::Rule(_) => server_code(vsdeploy_protocol::ErrorCode::Refused),
            Self::ForeignSubmission { .. } => "foreign_submission",
            Self::ChainStopped { source, .. } => source.code(),
            Self::WaitLost { .. } => "wait_lost",
            Self::SubmissionNotSent { .. } => "submission_not_sent",
            Self::SubmissionUnknown { .. } => "submission_unknown",
            Self::UploadInterrupted => "upload_interrupted",
            Self::SubmissionInterrupted(_) => "submission_interrupted",
            Self::Detached { .. } | Self::Interrupted { .. } => "wait_interrupted",
            Self::OperationFailed { operation, .. } if negative_check(&operation.state) => {
                "check_failed"
            }
            Self::OperationFailed { operation, .. } => match failed_command(&operation.state) {
                Some(_) => "command_failed",
                None => "operation_failed",
            },
            Self::Server { code, .. } | Self::NotAccepted { code, .. } => server_code(*code),
            Self::AmbiguousTicket { .. } => "ambiguous_prefix",
        }
    }
}

/// The protocol error code in snake case.
fn server_code(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::VersionMismatch => "version_mismatch",
        ErrorCode::StoreMismatch => "store_mismatch",
        ErrorCode::InvalidRequest => "invalid_request",
        ErrorCode::NotFound => "not_found",
        ErrorCode::AmbiguousPrefix => "ambiguous_prefix",
        ErrorCode::ProjectMismatch => "project_mismatch",
        ErrorCode::Busy => "busy",
        ErrorCode::Refused => "refused",
        ErrorCode::RequestMismatch => "request_mismatch",
        ErrorCode::AccessDenied => "access_denied",
        ErrorCode::Internal => "internal",
    }
}
