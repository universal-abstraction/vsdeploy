use crate::server_binary::ServerBinaryError;
use vsdeploy_workspace::WorkspaceError;

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// The profile, or the server that was asked.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// Boxed: a refusal carries two paths and two digests.
    #[error(transparent)]
    Binary(Box<ServerBinaryError>),
}
impl From<ServerBinaryError> for SetupError {
    fn from(error: ServerBinaryError) -> Self {
        Self::Binary(Box::new(error))
    }
}

pub type Result<T> = std::result::Result<T, SetupError>;
