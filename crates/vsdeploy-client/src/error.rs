//! What a session with a server can fail with. The client reads no local
//! state, so it has no other errors (D33).
use vsdeploy_protocol::{ErrorCode, selector::Candidate};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Reading or writing the transport, or a file given to upload.
    #[error("local I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// The far end sent what the protocol does not allow, or answered
    /// something else than was asked.
    #[error("transport failure: {0}")]
    Transport(String),
    /// The session ended or stalled: the far end closed it or did not
    /// answer in time. Nothing the server answered is in doubt, only what
    /// it would have answered next.
    #[error("the session was lost: {0}")]
    Lost(String),
    /// The server answered a request with an error; `code` is the
    /// protocol's. An ambiguous prefix lists what it matched (D27a).
    #[error("{message}")]
    Server {
        code: ErrorCode,
        message: String,
        candidates: Vec<Candidate>,
    },
    /// The server refused a submission before recording anything (D27b).
    #[error("{message}")]
    NotAccepted { code: ErrorCode, message: String },
    #[error(transparent)]
    InvalidValue(#[from] vsdeploy_domain::ValueError),
}

pub type Result<T> = std::result::Result<T, ClientError>;

impl ClientError {
    /// Whether the connection was lost, by the session or by I/O on it, as
    /// opposed to an answer that is wrong or refuses.
    pub fn is_lost(&self) -> bool {
        match self {
            Self::Lost(_) | Self::Io(_) => true,
            Self::Transport(_)
            | Self::Server { .. }
            | Self::NotAccepted { .. }
            | Self::InvalidValue(_) => false,
        }
    }

    /// An answer of another kind than the request allows.
    pub(crate) fn unexpected(reply: &vsdeploy_protocol::Reply) -> Self {
        Self::Transport(format!("unexpected answer {reply:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::ClientError;
    use vsdeploy_protocol::ErrorCode;

    /// Only a session that ended or stalled is lost; an answer about
    /// something else than was asked, a refusal or a server error is an
    /// answer, and stays an error for a caller that falls back on loss.
    #[test]
    fn only_a_lost_session_is_lost() {
        let lost = [
            ClientError::Lost("the server closed the session".into()),
            ClientError::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        ];
        assert!(lost.iter().all(ClientError::is_lost));
        let answered = [
            ClientError::Transport("the server answered another query".into()),
            ClientError::Server {
                code: ErrorCode::AccessDenied,
                message: "denied".into(),
                candidates: Vec::new(),
            },
            ClientError::NotAccepted {
                code: ErrorCode::VersionMismatch,
                message: "another protocol".into(),
            },
        ];
        assert!(!answered.iter().any(ClientError::is_lost));
    }
}
