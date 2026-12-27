//! Errors of the Project directory: what was found there, what the manifest
//! says and what cannot be captured from it.
use crate::description::{ConfigurationReport, configuration_problem};
use crate::discovery::DiscoveryError;

/// Problems found together, so one run names them all. There is at least one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problems(Vec<String>);
impl Problems {
    /// More would push the first ones off the screen.
    const SHOWN: usize = 30;

    pub(crate) fn new(mut problems: Vec<String>) -> Self {
        let hidden = problems.len().saturating_sub(Self::SHOWN);
        if hidden > 0 {
            problems.truncate(Self::SHOWN);
            problems.push(format!("and {hidden} more"));
        }
        Self(problems)
    }
}
impl std::fmt::Display for Problems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("; "))
    }
}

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
    #[error("{0}")]
    Manifest(Problems),
    /// The backend refuses its section or a build recipe.
    #[error(transparent)]
    Definition(#[from] vsdeploy_backend::BackendError),
    #[error(transparent)]
    Identity(#[from] vsdeploy_domain::manifest::InvalidIdentityFile),
    #[error(transparent)]
    Inventory(#[from] vsdeploy_domain::source::InventoryError),
    /// Selected sources cannot be captured as they are: a link, a private
    /// file, a size limit, a Git object that is no file.
    #[error("{0}")]
    Source(Problems),
    /// The manifest's prepare step failed or made what cannot be published.
    #[error("{0}")]
    Preparation(Problems),
    /// The person stopped the bundling (Ctrl-C).
    #[error("interrupted; nothing was published")]
    Interrupted,
    /// A Project cannot be initialized or scaffolded as asked.
    #[error("{0}")]
    Initialization(String),
    /// The Project directory holds something else than plain files and
    /// directories, or changed while it was read.
    #[error("{0}")]
    Directory(String),
    /// A file of an Installation that cannot be read, used or written.
    #[error("invalid input: {}: {reason}", path.display())]
    InstallationFile {
        path: std::path::PathBuf,
        reason: String,
    },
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
    /// The problems of an error that names several, else none.
    pub fn problems(&self) -> &[String] {
        match self {
            Self::Manifest(problems) | Self::Source(problems) | Self::Preparation(problems)
                if problems.0.len() > 1 =>
            {
                &problems.0
            }
            Self::Configuration(_)
            | Self::Discovery(_)
            | Self::InvalidId(_)
            | Self::InvalidValue(_)
            | Self::Manifest(_)
            | Self::Definition(_)
            | Self::Identity(_)
            | Self::Inventory(_)
            | Self::Source(_)
            | Self::Preparation(_)
            | Self::Interrupted
            | Self::Initialization(_)
            | Self::Directory(_)
            | Self::InstallationFile { .. }
            | Self::File { .. }
            | Self::Io(_)
            | Self::Internal(_) => &[],
        }
    }
    /// The error's code in the CLI's JSON output.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Configuration(_) => "project_configuration",
            Self::Discovery(_) => "project_discovery",
            Self::InvalidId(_) => "invalid_id",
            Self::InvalidValue(_)
            | Self::Identity(_)
            | Self::Inventory(_)
            | Self::InstallationFile { .. } => "invalid_input",
            Self::Manifest(_) | Self::Definition(_) => "project_manifest",
            Self::Source(_) => "project_source",
            Self::Preparation(_) => "project_prepare",
            Self::Interrupted => "interrupted",
            Self::Initialization(_) => "project_init",
            Self::Directory(_) => "project_directory",
            Self::File { .. } | Self::Io(_) => "local_io",
            Self::Internal(_) => "internal",
        }
    }
}

pub(crate) fn source(message: impl Into<String>) -> ProjectError {
    ProjectError::Source(Problems::new(vec![message.into()]))
}
pub(crate) fn preparation(message: impl Into<String>) -> ProjectError {
    ProjectError::Preparation(Problems::new(vec![message.into()]))
}
pub(crate) fn initialization(message: impl Into<String>) -> ProjectError {
    ProjectError::Initialization(message.into())
}
