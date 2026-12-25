//! Errors of the Project directory: what was found there, what the manifest
//! says and what cannot be captured from it.
use crate::description::{ConfigurationReport, configuration_problem};
use crate::discovery::DiscoveryError;

#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    /// The manifest is incomplete or invalid; the report lists every problem.
    #[error("{}", configuration_problem(.0))]
    Configuration(Box<ConfigurationReport>),
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    #[error(transparent)]
    InvalidId(#[from] vsdeploy_domain::InvalidId),
    #[error(transparent)]
    InvalidValue(#[from] vsdeploy_domain::ValueError),
    #[error(transparent)]
    Manifest(#[from] vsdeploy_domain::manifest::ManifestError),
    /// The backend refuses its section or a build recipe.
    #[error(transparent)]
    Definition(#[from] vsdeploy_backend::BackendError),
    #[error(transparent)]
    Identity(#[from] vsdeploy_domain::manifest::InvalidIdentityFile),
    #[error(transparent)]
    Inventory(#[from] vsdeploy_domain::source::InventoryError),
    /// A selected source cannot be captured as it is: a link, a private
    /// file, a size limit, a Git object that is no file.
    #[error("{0}")]
    Source(String),
    /// The manifest's prepare step failed or made what cannot be published.
    #[error("{0}")]
    Preparation(String),
    /// A Project cannot be initialized or scaffolded as asked.
    #[error("{0}")]
    Initialization(String),
    /// The Project directory holds something else than plain files and
    /// directories, or changed while it was read.
    #[error("{0}")]
    Directory(String),
    #[error("cannot use {}: {error}", path.display())]
    File {
        path: std::path::PathBuf,
        #[source]
        error: std::io::Error,
    },
    #[error("local I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// A blocking worker of this library ended without an answer.
    #[error("{0}")]
    Internal(&'static str),
}

pub type Result<T> = std::result::Result<T, ProjectError>;

impl From<rustix::io::Errno> for ProjectError {
    fn from(error: rustix::io::Errno) -> Self {
        Self::Io(error.into())
    }
}

impl ProjectError {
    /// The error's code in the CLI's JSON output.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Configuration(_) => "project_configuration",
            Self::Discovery(_) => "project_discovery",
            Self::InvalidId(_) => "invalid_id",
            Self::InvalidValue(_) | Self::Identity(_) | Self::Inventory(_) => "invalid_input",
            Self::Manifest(_) | Self::Definition(_) => "project_manifest",
            Self::Source(_) => "project_source",
            Self::Preparation(_) => "project_prepare",
            Self::Initialization(_) => "project_init",
            Self::Directory(_) => "project_directory",
            Self::File { .. } | Self::Io(_) => "local_io",
            Self::Internal(_) => "internal",
        }
    }
}

pub(crate) fn source(message: impl Into<String>) -> ProjectError {
    ProjectError::Source(message.into())
}
pub(crate) fn preparation(message: impl Into<String>) -> ProjectError {
    ProjectError::Preparation(message.into())
}
pub(crate) fn initialization(message: impl Into<String>) -> ProjectError {
    ProjectError::Initialization(message.into())
}
