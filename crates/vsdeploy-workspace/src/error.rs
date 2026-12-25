//! What a command that uses local state or talks to a server can fail with.
//! Each kind of local state has its own error type; this one gathers them
//! with the server's answers and the ways an operation can end.
use crate::{
    deploy::Chain,
    home::HomeError,
    operations::{OperationAnswer, negative_check, outcome_text},
    remote::{InvalidRemoteName, RemoteError, RemoteLoadError},
    target::{InstallationOn, InvalidTarget, Target},
    user::UserConfigError,
    workdir::{
        PrivateError,
        context::ContextError,
        copy::{CopyError, LocalChanges},
    },
};
use vsdeploy_domain::{IdPrefix, OperationId};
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
    /// Boxed: a refusal carries two paths and two digests.
    #[error(transparent)]
    ServerBinary(Box<crate::server_binary::ServerBinaryError>),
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
    /// The server refused or failed a request; `code` is the protocol's. An
    /// ambiguous prefix lists what it matched (D27a).
    #[error("{message}")]
    Server {
        code: ErrorCode,
        message: String,
        candidates: Vec<Candidate>,
    },
    /// The server refused a submission before recording anything (D27b).
    #[error("{message}")]
    NotAccepted { code: ErrorCode, message: String },

    // How an operation ended, or how following it ended.
    /// A waited-for operation ended without success; the error carries its
    /// state, so one answer says what happened.
    #[error("{}", crate::operations::failure(.operation, .target))]
    OperationFailed {
        target: Target,
        operation: Box<OperationView>,
    },
    #[error("could not read the next status: {source}. Last observed: operation {} {}", .operation.operation, outcome_text(&.operation.state))]
    WaitLost {
        operation: Box<OperationView>,
        #[source]
        source: Box<Self>,
    },
    #[error("submission of {id} has an unknown outcome: {source}")]
    SubmissionUnknown {
        id: OperationId,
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
    #[error("interrupted while submitting {id}; the server may not have received it")]
    SubmissionInterrupted { id: OperationId },
    /// Interrupted where nothing was being sent or followed: before the
    /// next operation of a command, or at its question.
    #[error("interrupted; nothing else was submitted")]
    Interrupted { target: Target },
    #[error("the local wait for operation {id} was interrupted")]
    Detached {
        id: OperationId,
        last: Option<Box<OperationView>>,
    },
    #[error("{chain} stopped: {source}")]
    ChainStopped {
        chain: Chain,
        steps: Vec<OperationAnswer>,
        #[source]
        source: Box<Self>,
    },
    /// The local copy differs from the Revision it is based on, and a deploy
    /// of the newest Revision would not carry the difference (D30).
    #[error(
        "the local copy of {copy} has changes that were not pushed ({changed}); the newest Revision does not have them"
    )]
    UnpushedChanges {
        copy: Box<InstallationOn>,
        changed: LocalChanges,
    },
    /// An operation this machine sent will change the configuration copy
    /// once it ends, so what the copy says now is not what it will say.
    #[error(
        "`{}` {} still runs and changes the local copy of {copy} when it ends",
        crate::operations::command_name(.operation.kind),
        .operation.operation
    )]
    CopyAwaits {
        copy: InstallationOn,
        operation: Box<OperationView>,
    },
    /// The outcome of an operation is known and could not be recorded in
    /// the configuration copy.
    #[error("the local copy of {copy} does not have what operation {operation} changed in it")]
    CopyBehind {
        copy: InstallationOn,
        operation: OperationId,
    },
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
    /// A person did not confirm a step, or no terminal could ask and no
    /// `--yes` was given: nothing was changed.
    #[error("{0}")]
    NotConfirmed(String),
}

pub type Result<T> = std::result::Result<T, WorkspaceError>;

/// What the session said, kind for kind: the workspace adds no meaning to
/// an answer of the server.
impl From<vsdeploy_client::ClientError> for WorkspaceError {
    fn from(error: vsdeploy_client::ClientError) -> Self {
        use vsdeploy_client::ClientError;
        match error {
            ClientError::Io(source) => Self::Io(source),
            ClientError::Transport(message) => Self::Transport(message),
            ClientError::Lost(message) => {
                Self::Transport(format!("the session was lost: {message}"))
            }
            ClientError::Server {
                code,
                message,
                candidates,
            } => Self::Server {
                code,
                message,
                candidates,
            },
            ClientError::NotAccepted { code, message } => Self::NotAccepted { code, message },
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

impl From<crate::server_binary::ServerBinaryError> for WorkspaceError {
    fn from(error: crate::server_binary::ServerBinaryError) -> Self {
        Self::ServerBinary(Box::new(error))
    }
}

impl WorkspaceError {
    pub(crate) fn wait_lost(view: OperationView, source: Self) -> Self {
        Self::WaitLost {
            operation: Box::new(view),
            source: Box::new(source),
        }
    }

    /// The individual error and the ordered steps of a chain, if applicable.
    pub fn parts(&self) -> (&Self, &[OperationAnswer]) {
        if let Self::ChainStopped { steps, source, .. } = self {
            (source, steps)
        } else {
            (self, &[])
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
            Self::Copy(CopyError::Unpushed { .. }) | Self::UnpushedChanges { .. } => {
                "unpushed_changes"
            }
            Self::Copy(_) | Self::CopyBehind { .. } => "configuration_copy",
            Self::CopyAwaits { .. } => "busy",
            Self::InvalidId(_) => "invalid_id",
            Self::ServerBinary(_) => "server_binary",
            Self::Io(_) | Self::LocalIo { .. } => "local_io",
            Self::Transport(_) => "transport",
            Self::Ticket { .. } => "ticket",
            Self::NotConfirmed(_) => "not_confirmed",
            Self::ForeignSubmission { .. } => "foreign_submission",
            Self::ChainStopped { source, .. } => source.code(),
            Self::WaitLost { .. } => "wait_lost",
            Self::SubmissionUnknown { .. } => "submission_unknown",
            Self::UploadInterrupted => "upload_interrupted",
            Self::SubmissionInterrupted { .. } => "submission_interrupted",
            Self::Detached { .. } | Self::Interrupted { .. } => "wait_interrupted",
            Self::OperationFailed { operation, .. } if negative_check(&operation.state) => {
                "check_failed"
            }
            Self::OperationFailed { .. } => "operation_failed",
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
