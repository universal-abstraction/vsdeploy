//! Errors a server reports to a client.
use serde::{Deserialize, Serialize};

/// Every error a client can receive; a closed set, mapped in one place on the
/// server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    /// The peers speak different protocol versions.
    VersionMismatch,
    /// The server's Store is not the one the Target names.
    StoreMismatch,
    /// A message is malformed or a value breaks its rule.
    InvalidRequest,
    NotFound,
    /// An ID prefix matches several objects; the reply lists them (D27a).
    AmbiguousPrefix,
    /// The command's subject belongs to another Project than the client expects.
    ProjectMismatch,
    /// Another operation runs on the same Installation.
    Busy,
    /// A domain rule refuses the request; the message names the rule.
    Refused,
    /// The operation ID was used before with a different request.
    RequestMismatch,
    /// The session policy does not allow this access class.
    AccessDenied,
    Internal,
}

/// An error answer: a code to act on and a message for people; an ambiguous
/// prefix also lists what it matches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReply {
    pub code: ErrorCode,
    pub message: String,
    pub candidates: Vec<crate::selector::Candidate>,
    /// What a person can do about it.
    pub remedy: Option<Box<vsdeploy_domain::Remedy>>,
}
impl ErrorReply {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            candidates: Vec::new(),
            remedy: None,
        }
    }
}
