//! The one operation pipeline (docs/server.md, D7, D8): acceptance by ID and
//! request digest, the busy rule, Cancel, the run of a worker through typed
//! phases to an outcome, and recovery of operations whose worker is gone.
//! Every step is a Store transaction; nothing here depends on a session.
mod accept;
mod cancel;
mod lock;
mod recover;
mod run;
mod steps;

pub use accept::{Accepted, NotAccepted, Refusal};
pub use cancel::StoredCancel;
pub use lock::WorkspaceLock;
pub use recover::{Recovered, Recovery};
pub use run::{Deploy, Ports, RunOutcome};
pub(crate) use steps::{StepError, Steps};

use crate::store::{Store, StoreError};
use vsdeploy_domain::{
    InstallationId, InstallationName, NetworkId, NetworkName, OperationId, ProjectId, ReleaseId,
    Remedy, RevisionId, RuleError, Timestamp, Version,
};
use vsdeploy_protocol::ErrorCode;

/// Makes the `Work` of one operation, logging to that operation's log.
pub type WorkFor<'a> =
    &'a mut dyn FnMut(OperationId) -> Result<Box<dyn vsdeploy_backend::Work>, PipelineError>;

/// The time operations are stamped with.
pub trait Clock {
    fn now(&self) -> Timestamp;
}

/// The system clock in Unix milliseconds.
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            });
        Timestamp::from_unix_millis(millis)
    }
}

/// What a pipeline step refuses, or why it could not complete.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("{0}")]
    NotFound(Missing),
    /// An ID prefix matches several objects (D27a).
    #[error("{} {}s match '{prefix}'. Use a longer ID", count(.candidates.len()), .kind)]
    Ambiguous {
        kind: &'static str,
        prefix: vsdeploy_domain::IdPrefix,
        candidates: Vec<vsdeploy_protocol::selector::Candidate>,
    },
    #[error("the subject belongs to Project {actual}, not to the expected {expected}")]
    ProjectMismatch {
        expected: ProjectId,
        actual: ProjectId,
    },
    /// The subject belongs to a Project and the request names none.
    #[error("the request names no Project")]
    ProjectMissing,
    #[error(transparent)]
    Rule(#[from] RuleError),
    #[error("operation {0} has already finished")]
    Finished(OperationId),
    #[error("{0}")]
    Invalid(String),
    /// A rule of the request's subject refuses it; nothing changed.
    #[error("{0}")]
    Refused(String),
    #[error("launcher: {0}")]
    Launcher(vsdeploy_backend::BackendError),
    /// What an operation left at work could not be ended.
    #[error("ending what the operation left running: {0}")]
    Unsettled(vsdeploy_backend::BackendError),
    /// The worker of an operation is gone, and recovery cannot end it.
    #[error("its worker on the server is gone, and the server cannot record how it ended: {0}")]
    Abandoned(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The object a request names that the Store does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    Operation(OperationId),
    Release(ReleaseId),
    Installation(InstallationId),
    InstallationName {
        name: InstallationName,
        /// The ones the Project has, or some of them.
        others: Vec<InstallationName>,
    },
    Revision(RevisionId),
    Network(NetworkId),
    NetworkName(NetworkName),
    /// An object a command declares, missing from its scope (D27b).
    Reference(vsdeploy_domain::Reference),
    /// Content a command consumes that is not stored (D28).
    Content(vsdeploy_domain::payload::Content),
    /// No object of this kind starts with the prefix in the scope.
    Prefix {
        kind: &'static str,
        prefix: vsdeploy_domain::IdPrefix,
    },
    /// The Project has no Release with this number (D35).
    ReleaseNumber(vsdeploy_domain::ReleaseSequence),
    /// The Project has no Release yet.
    NewestRelease,
    /// The Installation has no Revision with this number; `removed` when
    /// the number was given and its Revision is gone.
    RevisionNumber {
        installation: InstallationName,
        number: vsdeploy_domain::RevisionNumber,
        removed: bool,
    },
    /// The Installation has no Revision yet.
    NewestRevision(InstallationName),
    /// Nothing ran on the Installation before what is active.
    PreviousRevision(InstallationName),
    /// The Installation has no prepared Plan.
    PreparedPlan(InstallationName),
}
/// A whole sentence: what is missing.
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Operation(id) => write!(f, "operation {id} not found"),
            Self::Release(id) => write!(f, "Release {id} not found"),
            Self::Installation(id) => write!(f, "Installation {id} not found"),
            Self::InstallationName { name, others } => {
                write!(f, "Installation {name} not found")?;
                if others.is_empty() {
                    return Ok(());
                }
                let others: Vec<&str> = others.iter().map(InstallationName::as_str).collect();
                write!(f, "; the Project has {}", others.join(", "))
            }
            Self::Revision(id) => write!(f, "Revision {id} not found"),
            Self::Network(id) => write!(f, "network {id} not found"),
            Self::NetworkName(name) => write!(f, "the Store has no network {name}"),
            Self::Reference(reference) => match reference {
                vsdeploy_domain::Reference::Revision { installation, .. }
                | vsdeploy_domain::Reference::Plan { installation, .. } => write!(
                    f,
                    "{} {reference} of Installation {installation} not found",
                    reference.kind()
                ),
                vsdeploy_domain::Reference::Release(_)
                | vsdeploy_domain::Reference::Installation(_)
                | vsdeploy_domain::Reference::Operation(_) => {
                    write!(f, "{} {reference} not found", reference.kind())
                }
            },
            Self::Content(content) => write!(f, "{} not found", content.describe()),
            Self::Prefix { kind, prefix } => write!(f, "{kind} '{prefix}' not found"),
            Self::ReleaseNumber(number) => write!(f, "the Project has no Release {number}"),
            Self::NewestRelease => f.write_str("the Project has no Release yet"),
            Self::RevisionNumber {
                installation,
                number,
                removed: true,
            } => write!(f, "Revision {number} of {installation} was removed"),
            Self::RevisionNumber {
                installation,
                number,
                removed: false,
            } => write!(f, "{installation} has no Revision {number}"),
            Self::NewestRevision(installation) => {
                write!(f, "Installation {installation} has no Revision yet")
            }
            Self::PreviousRevision(installation) => write!(
                f,
                "nothing ran on {installation} before what is active; name the Revision to go back to"
            ),
            Self::PreparedPlan(installation) => {
                write!(f, "Installation {installation} has no prepared Plan")
            }
        }
    }
}

impl Missing {
    /// How to get it, where one step does.
    fn remedy(&self) -> Option<Remedy> {
        match self {
            // Beside others it is a mistyped name rather than a new one.
            Self::InstallationName { name, others } => others
                .is_empty()
                .then(|| Remedy::CreateInstallation(name.clone())),
            Self::NetworkName(name) => Some(Remedy::CreateNetwork(name.clone())),
            Self::NewestRelease => Some(Remedy::PublishRelease),
            Self::NewestRevision(_) => Some(Remedy::PushConfig),
            Self::PreparedPlan(_) => Some(Remedy::Prepare),
            Self::Operation(_)
            | Self::Release(_)
            | Self::Installation(_)
            | Self::Revision(_)
            | Self::Network(_)
            | Self::Reference(_)
            | Self::Content(_)
            | Self::Prefix { .. }
            | Self::ReleaseNumber(_)
            | Self::RevisionNumber { .. }
            | Self::PreviousRevision(_) => None,
        }
    }
}

impl PipelineError {
    /// The error as the client receives it.
    pub fn reply(&self) -> vsdeploy_protocol::ErrorReply {
        let mut reply = vsdeploy_protocol::ErrorReply::new(self.code(), self.to_string());
        if let Self::Rule(rule) | Self::Store(StoreError::Rule(rule)) = self {
            reply.remedy = rule.remedy().map(Box::new);
        } else if let Self::NotFound(missing) = self {
            reply.remedy = missing.remedy().map(Box::new);
        } else if let Self::Ambiguous { candidates, .. } = self {
            reply.candidates = candidates
                .iter()
                .take(vsdeploy_protocol::selector::CANDIDATES_MAX)
                .cloned()
                .collect();
        }
        reply
    }

    /// The protocol error code of every pipeline error, in one place (B5).
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Ambiguous { .. } => ErrorCode::AmbiguousPrefix,
            Self::ProjectMismatch { .. } => ErrorCode::ProjectMismatch,
            Self::Invalid(_) | Self::ProjectMissing => ErrorCode::InvalidRequest,
            Self::Rule(RuleError::RequestMismatch(_)) => ErrorCode::RequestMismatch,
            Self::Rule(_) | Self::Finished(_) | Self::Refused(_) => ErrorCode::Refused,
            Self::Store(StoreError::Busy(_)) => ErrorCode::Busy,
            Self::Store(_) | Self::Launcher(_) | Self::Unsettled(_) | Self::Abandoned(_) => {
                ErrorCode::Internal
            }
        }
    }
}

/// The Project a request must name because its subject belongs to one.
pub(crate) fn named(expected: Option<ProjectId>) -> Result<ProjectId, PipelineError> {
    expected.ok_or(PipelineError::ProjectMissing)
}

/// Refuse a subject of the Project `actual` unless the request expects it; an
/// object of the Store itself (`None`) belongs to no Project.
pub(crate) fn check_project(
    expected: Option<ProjectId>,
    actual: Option<ProjectId>,
) -> Result<(), PipelineError> {
    let Some(actual) = actual else {
        return Ok(());
    };
    let expected = named(expected)?;
    if actual == expected {
        Ok(())
    } else {
        Err(PipelineError::ProjectMismatch { expected, actual })
    }
}

/// "2", or "More than 10" when the Store holds more matches than reported.
fn count(reported: usize) -> String {
    if reported > vsdeploy_protocol::selector::CANDIDATES_MAX {
        format!("More than {}", vsdeploy_protocol::selector::CANDIDATES_MAX)
    } else {
        reported.to_string()
    }
}

/// The pipeline over one open Store.
pub struct Pipeline<'a> {
    store: &'a mut Store,
    clock: &'a dyn Clock,
    version: Version,
}
impl<'a> Pipeline<'a> {
    /// `version` is this server's own version: it is recorded with every
    /// accepted operation and compared by the worker that runs it.
    pub fn new(store: &'a mut Store, clock: &'a dyn Clock, version: Version) -> Self {
        Self {
            store,
            clock,
            version,
        }
    }
    pub fn store(&self) -> &Store {
        self.store
    }
}

#[cfg(test)]
mod tests;
