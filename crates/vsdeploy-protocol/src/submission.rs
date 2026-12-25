//! A mutation as a client submits it. The request is the domain command itself:
//! it holds only what the client decides (D8), so it is safe to decode; the
//! server derives scope and access class from the loaded subject.
use crate::CodecError;
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{Digest, OperationId, ProjectId, operation::OperationRequest};

/// The operation ID the client chose and saved in its ticket (D7), the Project
/// it expects the subject to belong to, and the command. A command on an
/// object of the Store needs no Project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submission {
    pub operation: OperationId,
    pub expected_project: Option<ProjectId>,
    pub request: OperationRequest,
}
impl Submission {
    /// The request digest stored with the operation: SHA-256 of the encoded
    /// expected Project and request. Both sides compute it the same way; the
    /// server never takes it from the client.
    pub fn digest(&self) -> Result<Digest, CodecError> {
        let bytes = postcard::to_allocvec(&(self.expected_project, &self.request))
            .map_err(|error| CodecError::Encode(error.to_string()))?;
        Ok(Digest::of(&bytes))
    }
}
