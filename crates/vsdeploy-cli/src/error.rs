//! What a `vsd` command can fail with: what the Project directory says
//! (`vsdeploy-project`), what local state or the server say
//! (`vsdeploy-workspace`), where the command acts when that cannot be told
//! (`crate::scope`), and a command line that asks for something that cannot
//! be done as written.
use crate::{elsewhere::SeekError, scope::ScopeError};
use vsdeploy_domain::exec::ExecEnd;
use vsdeploy_project::ProjectError;
use vsdeploy_protocol::{OperationView, selector::Candidate};
use vsdeploy_setup::{ServerBinaryError, SetupError};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::{self, Chain, Standing, Then},
    link::Link,
    operations::OperationAnswer,
    target::InstallationOn,
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum CliError {
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    /// The server binary of this machine, refused before the upload.
    #[error(transparent)]
    ServerBinary(Box<ServerBinaryError>),
    #[error(transparent)]
    Scope(#[from] ScopeError),
    /// The Installation a command names outside its directory (D61).
    #[error(transparent)]
    Seek(Box<SeekError>),
    /// The server did not find what the command names, and the command
    /// took some of it from the context or the environment (D31): `taken`
    /// says what came from where.
    #[error("{source}")]
    Unresolved {
        #[source]
        source: Box<WorkspaceError>,
        taken: Vec<String>,
    },
    /// The server refused something about this Installation that is no
    /// operation, so its answer does not name the Installation.
    #[error("{source}")]
    Refused {
        on: Box<InstallationOn>,
        #[source]
        source: Box<WorkspaceError>,
    },
    /// Arguments that clap accepted and that still make no command.
    #[error("invalid input: {0}")]
    Usage(String),
    #[error("local I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// The reader of standard output went away before it had the answer
    /// (`| head`). What the command did stays done.
    #[error("standard output was closed")]
    ClosedOutput,
    /// A report the command printed found problems (`doctor`): the exit
    /// status says so, the report says which.
    #[error("{problems} of {checks} checks found a problem")]
    Problems { problems: usize, checks: usize },
    /// The tree the command printed lacks what these Stores run; their rows
    /// say why.
    #[error("the tree is incomplete: {missing} of {stores} did not answer")]
    Partial { missing: usize, stores: usize },
    /// The command printed what it knows without the answer it did not get
    /// (`status`, `version`): that is its one document, and this is why the
    /// rest is missing.
    #[error(transparent)]
    Reported(Box<CliError>),
    /// The command inside a service ended with this exit code, which is
    /// `vsd`'s own then. It said what there is to say.
    #[error("the command exited with {0}")]
    Exited(u8),
    /// The command inside a service ran and its end is not known here.
    #[error("{0}; the server ends the command, its exit code is unknown")]
    ExecCut(#[source] Box<WorkspaceError>),
    /// The command inside a service did not end by itself.
    #[error("{}", ended_early(.service, *.end))]
    ExecEnded {
        service: vsdeploy_domain::LogicalName,
        end: ExecEnd,
    },
}

fn ended_early(service: &vsdeploy_domain::LogicalName, end: ExecEnd) -> String {
    match end {
        ExecEnd::ServiceStopped => format!(
            "service {service} stopped or was replaced while the command ran, and the command \
             ended with its container"
        ),
        ExecEnd::ClientGone | ExecEnd::ServerGone | ExecEnd::Failed | ExecEnd::Exited(_) => {
            format!("the command in {service} ended without an exit code")
        }
    }
}

/// An error inside an answer: a part that is missing, and why.
#[derive(Debug, serde::Serialize)]
pub(crate) struct Problem {
    pub(crate) code: String,
    pub(crate) message: String,
}
impl Problem {
    pub(crate) fn of(error: &CliError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, CliError>;

impl From<SeekError> for CliError {
    fn from(error: SeekError) -> Self {
        Self::Seek(Box::new(error))
    }
}

impl From<SetupError> for CliError {
    fn from(error: SetupError) -> Self {
        match error {
            SetupError::Workspace(error) => Self::Workspace(error),
            SetupError::Binary(error) => Self::ServerBinary(error),
        }
    }
}

/// Errors of local state that reach the CLI outside a workspace command.
macro_rules! through_workspace {
    ($($error:ty),+ $(,)?) => {
        $(impl From<$error> for CliError {
            fn from(error: $error) -> Self {
                Self::Workspace(error.into())
            }
        })+
    };
}
through_workspace!(
    vsdeploy_domain::ValueError,
    vsdeploy_domain::InvalidId,
    vsdeploy_workspace::home::HomeError,
    vsdeploy_workspace::user::UserConfigError,
    vsdeploy_workspace::workdir::PrivateError,
    vsdeploy_workspace::workdir::context::ContextError,
    vsdeploy_workspace::workdir::copy::CopyError,
    vsdeploy_workspace::remote::RemoteLoadError,
    vsdeploy_workspace::remote::RemoteError,
);

impl CliError {
    /// This error of a chain that ended after `steps` and before `then`: the
    /// steps are shown with it.
    pub(crate) fn after(self, link: &mut Link, then: Then, steps: Vec<OperationAnswer>) -> Self {
        let error = match self {
            Self::Workspace(error) => error,
            // An answer that could not be read.
            Self::Io(error) => error.into(),
            Self::Project(_)
            | Self::ServerBinary(_)
            | Self::Scope(_)
            | Self::Seek(_)
            | Self::Unresolved { .. }
            | Self::Refused { .. }
            | Self::Usage(_)
            | Self::ClosedOutput
            | Self::Problems { .. }
            | Self::Partial { .. }
            | Self::Reported(_)
            | Self::Exited(_)
            | Self::ExecCut(_)
            | Self::ExecEnded { .. } => return self,
        };
        deploy::ended_early(link, then, steps, error).into()
    }

    /// The error's code in the JSON document and after `Error [`.
    pub(crate) fn code(&self) -> &str {
        match self {
            Self::Project(error) => error.code(),
            Self::Workspace(error) => error.code(),
            Self::Unresolved { source, .. } | Self::Refused { source, .. } => source.code(),
            Self::ServerBinary(_) => "server_binary",
            Self::Scope(error) => error.code(),
            Self::Seek(error) => error.code(),
            Self::Usage(_) => "invalid_input",
            Self::Io(_) | Self::ClosedOutput => "local_io",
            Self::Problems { .. } => "host_problems",
            Self::Partial { .. } => "transport",
            Self::Reported(error) => error.code(),
            Self::Exited(_) => "command_failed",
            Self::ExecCut(error) => error.code(),
            Self::ExecEnded { .. } => "command_ended",
        }
    }

    /// The workspace's error, which alone carries operations and steps.
    pub(crate) fn workspace(&self) -> Option<&WorkspaceError> {
        match self {
            Self::Workspace(error) => Some(error),
            Self::Unresolved { source, .. } | Self::Refused { source, .. } => Some(source),
            Self::Reported(error) => error.workspace(),
            Self::Project(_)
            | Self::ServerBinary(_)
            | Self::Scope(_)
            | Self::Seek(_)
            | Self::Usage(_)
            | Self::Io(_)
            | Self::ClosedOutput
            | Self::Exited(_)
            | Self::ExecCut(_)
            | Self::ExecEnded { .. }
            | Self::Partial { .. }
            | Self::Problems { .. } => None,
        }
    }

    /// The cause of a stopped chain with the steps that ran, or the
    /// workspace's error itself; `None` for an error of another kind.
    pub(crate) fn cause(&self) -> Option<(&WorkspaceError, &[OperationAnswer])> {
        self.workspace().map(WorkspaceError::parts)
    }

    /// The chain that stopped.
    pub(crate) fn chain(&self) -> Option<Chain> {
        self.workspace().and_then(WorkspaceError::chain)
    }

    /// Whether that chain removed the Revision it had made.
    pub(crate) fn withdrawn(&self) -> bool {
        self.workspace().is_some_and(WorkspaceError::withdrawn)
    }

    /// How the Installation stood after that chain, when the server said.
    pub(crate) fn standing(&self) -> Option<&Standing> {
        self.workspace().and_then(WorkspaceError::standing)
    }

    /// The step before the rule that ended a chain on this machine, and where
    /// it ran: a change of an Installation that was not sent.
    pub(crate) fn ruled_out(
        &self,
    ) -> Option<(&vsdeploy_workspace::target::Target, &OperationView)> {
        let error = self.workspace()?;
        let (cause, steps) = error.parts();
        let last = steps
            .last()
            .filter(|_| matches!(cause, WorkspaceError::Rule(_)))?;
        Some((error.target()?, &last.operation))
    }

    /// The steps of a chain that stopped.
    pub(crate) fn steps(&self) -> &[OperationAnswer] {
        self.cause().map_or(&[], |(_, steps)| steps)
    }

    /// What an ambiguous prefix matched.
    pub(crate) fn candidates(&self) -> &[Candidate] {
        self.workspace().map_or(&[], WorkspaceError::candidates)
    }

    /// The operation the error is about, when it carries its state.
    pub(crate) fn operation(&self) -> Option<&OperationView> {
        self.workspace().and_then(WorkspaceError::operation)
    }

    /// The Installations that fit an address that is not one of them.
    pub(crate) fn addresses(&self) -> Vec<String> {
        if let Self::Seek(error) = self {
            error.addresses()
        } else {
            Vec::new()
        }
    }

    /// The values the command took from the context or the environment,
    /// when the server did not find what it names.
    pub(crate) fn taken(&self) -> &[String] {
        match self {
            Self::Unresolved { taken, .. } => taken,
            Self::Reported(error) => error.taken(),
            Self::Project(_)
            | Self::Workspace(_)
            | Self::Refused { .. }
            | Self::ServerBinary(_)
            | Self::Scope(_)
            | Self::Seek(_)
            | Self::Usage(_)
            | Self::Io(_)
            | Self::ClosedOutput
            | Self::Exited(_)
            | Self::ExecCut(_)
            | Self::ExecEnded { .. }
            | Self::Partial { .. }
            | Self::Problems { .. } => &[],
        }
    }
}
