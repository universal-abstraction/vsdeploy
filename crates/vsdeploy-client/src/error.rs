//! What a session with a server can fail with. The client reads no local
//! state, so it has no other errors (D33).
use crate::transport::Failure;
use vsdeploy_protocol::{ErrorCode, Reply, selector::Candidate};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Reading a file given to upload, or passing on what a command wrote.
    #[error("local I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// The far end sent what the protocol does not allow, or answered
    /// something else than was asked.
    #[error("transport failure: {0}")]
    Transport(String),
    /// The connection could not be made, ended or stalled. Nothing the
    /// server answered is in doubt, only what it would have answered next.
    #[error("{0}")]
    Lost(Failure),
    /// The server answered a request with an error; `code` is the
    /// protocol's. An ambiguous prefix lists what it matched (D27a).
    #[error("{message}")]
    Server {
        code: ErrorCode,
        message: String,
        candidates: Vec<Candidate>,
        /// What a person can do about it.
        remedy: Option<Box<vsdeploy_domain::Remedy>>,
    },
    /// The server is of another version, which speaks another protocol: no
    /// session is possible until one side is upgraded.
    #[error("{message}")]
    OtherVersion {
        server: vsdeploy_domain::Version,
        protocol: u32,
        message: String,
    },
    #[error(transparent)]
    InvalidValue(#[from] vsdeploy_domain::ValueError),
}

pub type Result<T> = std::result::Result<T, ClientError>;

impl ClientError {
    /// Whether the connection was lost, as opposed to an answer that is
    /// wrong or refuses.
    pub fn is_lost(&self) -> bool {
        matches!(self, Self::Lost(_))
    }

    /// An answer of another kind than the request allows. Only its kind is
    /// named: an answer can hold what checks printed.
    pub(crate) fn unexpected(reply: &Reply) -> Self {
        let kind = match reply {
            Reply::Accepted(_) => "an acceptance",
            Reply::Stored(_) => "stored content",
            Reply::Status(_) => "a status",
            Reply::Changes(_) => "changes",
            Reply::Query(_) => "a query's answer",
            Reply::ExecStarted(_) => "a command that runs",
            Reply::NotAccepted(_) => "a refused submission",
            Reply::Error(_) => "an error",
        };
        Self::Transport(format!(
            "the server answered with {kind}, which was not asked for"
        ))
    }
}

/// Why a submission has no accepted operation: every way it can end, so that
/// no caller has to work out which errors leave its outcome open.
#[derive(Debug, thiserror::Error)]
pub enum SubmitError {
    /// The server refused it before recording anything (D27b).
    #[error("{}", .0.message)]
    Refused(Box<vsdeploy_protocol::ErrorReply>),
    /// It did not leave this machine whole, so the server cannot have it.
    #[error("{0}")]
    NotSent(#[source] ClientError),
    /// Anything else: the server may have recorded the operation.
    #[error("{0}")]
    Unknown(#[source] ClientError),
}
