//! The backend port (docs/server.md, "Backend port"): one trait per capability.
//! The core receives each capability as `&dyn Trait`; a backend crate implements
//! them, and the core never parses a backend's manifest section itself.
mod deploy;
mod exec;
mod work;

pub use deploy::{
    CheckProgress, CheckRequest, ConfigFile, InstanceStatus, Lifecycle, LogRequest, LogText, Logs,
    Observation, Observed, PlanInput, Plans, Rendered, Resources, RunRequest, Unobserved,
    VolumeRef,
};
pub use exec::{EnterRequest, Execution, Inside};
pub use work::{
    CAPTURE_MAX_BYTES, Capture, Completed, DEFAULT_TIMEOUT, NativeCommand, RunError, Work,
};

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    Digest, LogicalName, OperationId,
    manifest::{ArtifactSource, BackendDeployment, ProjectDefinition, ProjectSections},
    release::ArtifactIdentity,
    source::SourceInventory,
    symptom::{Symptom, told},
};

/// Files of a received source snapshot by Project-relative path.
pub type SnapshotFiles<'a> = BTreeMap<&'a str, &'a [u8]>;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    /// The input is invalid for this backend; nothing changed.
    #[error("{reason}")]
    Refused { reason: String },
    /// A native step failed; `detail` is why, when the step told.
    #[error("{action} failed{}", detail.as_ref().map_or_default(|detail| format!(": {detail}")))]
    Failed {
        action: String,
        detail: Option<String>,
    },
    /// The application did not start or become ready: the native steps ran,
    /// and the reason, with the services it names, is the application's.
    #[error("{reason}")]
    NotReady {
        reason: String,
        symptoms: Vec<Symptom>,
    },
    /// The image of an artifact was not built, for a reason in its recipe or
    /// its sources.
    #[error("{reason}")]
    NotBuilt {
        reason: String,
        symptoms: Vec<Symptom>,
    },
    /// The operation was cancelled while a native command ran.
    #[error("cancelled")]
    Cancelled,
}
impl BackendError {
    pub fn refused(reason: impl std::fmt::Display) -> Self {
        Self::Refused {
            reason: reason.to_string(),
        }
    }
    pub fn failed(action: impl Into<String>) -> Self {
        Self::Failed {
            action: action.into(),
            detail: None,
        }
    }
    /// A native step that failed for the reason `detail`.
    pub fn failed_with(action: impl Into<String>, detail: impl std::fmt::Display) -> Self {
        Self::Failed {
            action: action.into(),
            detail: Some(detail.to_string()),
        }
    }
    /// The command of `action` did not run to its end: a cancellation stays
    /// a cancellation, anything else fails the step.
    pub fn unfinished(action: impl Into<String>, error: &RunError) -> Self {
        match error {
            RunError::Cancelled => Self::Cancelled,
            RunError::TimedOut
            | RunError::Start(_)
            | RunError::OutputTooLarge
            | RunError::OutputIncomplete => Self::failed_with(action, error),
        }
    }
    /// The services of `symptoms` did not start or become ready; without any,
    /// nobody knows which.
    pub fn not_ready(mut symptoms: Vec<Symptom>) -> Self {
        let reason = if symptoms.is_empty() {
            "the application did not start or become healthy".to_owned()
        } else {
            told(&symptoms, "")
        };
        symptoms.truncate(Symptom::COUNT_MAX);
        Self::NotReady { reason, symptoms }
    }
    /// The build of the artifact of `symptom` failed for the reason `detail`.
    pub fn not_built(symptom: Symptom, detail: impl std::fmt::Display) -> Self {
        let symptoms = vec![symptom];
        Self::NotBuilt {
            reason: format!("{}: {detail}", told(&symptoms, "")),
            symptoms,
        }
    }
}

/// Checks a definition before anything is built from it (D3: the intake
/// validates once).
pub trait Definitions {
    /// Check the backend's section of a manifest, if it has one, against its
    /// common sections; the manifest may still be incomplete.
    fn check_section(
        &self,
        deployment: Option<&BackendDeployment>,
        sections: &ProjectSections,
    ) -> Result<(), BackendError>;
    /// Check the backend section of `definition` (as `check_section`), its
    /// build recipes and the files it names in the received snapshot.
    fn check(
        &self,
        definition: &ProjectDefinition,
        files: &SnapshotFiles<'_>,
    ) -> Result<(), BackendError>;
}

/// The non-root account the server runs as, resolved by the core from the
/// account database (D18). A backend derives its environment and native
/// directories from it and never reads the process environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeAccount {
    pub name: String,
    pub uid: u32,
    pub home: PathBuf,
}

/// One artifact to build from an extracted, verified snapshot, or to pull.
#[derive(Clone, Copy, Debug)]
pub struct BuildRequest<'a> {
    pub operation: OperationId,
    pub artifact: &'a LogicalName,
    pub source: &'a ArtifactSource,
    /// The snapshot's files; the backend only reads them.
    pub sources: &'a Path,
    /// The snapshot's verified inventory: the file digests of the build key.
    pub inventory: &'a SourceInventory,
    /// Recorded build keys whose image the host has (D24); the core passes
    /// none for a publish with `no_cache`.
    pub reuse: &'a BTreeMap<Digest, ArtifactIdentity>,
    /// Build without the builder's layer cache.
    pub no_cache: bool,
    /// A private, empty directory for the build's own files; the core removes it.
    pub scratch: &'a Path,
}

/// What `Artifacts::build` made of one artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Built {
    pub identity: ArtifactIdentity,
    /// The digest of everything the build reads (D24); `None` when the
    /// recipe reads something no key covers, such as `ADD` of a URL.
    pub key: Option<Digest>,
    /// The identity came from `reuse`: nothing was built or pulled.
    pub reused: bool,
}

/// A native image labelled with the Store, and the operation that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredImage {
    pub image: Digest,
    pub operation: OperationId,
}

/// Makes, lists and removes the native images of a Store (D22). Images are
/// shared by content: the core records which image holds which content and
/// which Releases use it, and removes those no record names. An
/// implementation serves one Store, given when it is created, and labels and
/// touches only that Store's images.
pub trait Artifacts {
    /// Compute the artifact's build key; when `request.reuse` has it, answer
    /// that identity without building. Otherwise build the artifact, or pull
    /// a registry image, into a new image labelled with the Store and
    /// `request.operation`, and answer its ID and content.
    fn build(&self, request: &BuildRequest<'_>, work: &mut dyn Work)
    -> Result<Built, BackendError>;
    /// Mark these images, each one of this Store's that a Release uses, so
    /// that a general cleanup of the host does not take them for unused ones.
    /// [`Artifacts::build`] does it for a new image; this is for those an
    /// earlier version made. An image that cannot be marked is only noted.
    fn protect(&self, images: &[Digest], work: &mut dyn Work) -> Result<(), BackendError>;
    /// Every native image labelled with this Store.
    fn list(&self, work: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError>;
    /// Remove these images, each only after checking its Store label
    /// (invariant 5). An image the backend still needs (a container or a child
    /// image uses it) is kept and noted; a later removal tries again.
    fn remove(&self, images: &[Digest], work: &mut dyn Work) -> Result<(), BackendError>;
}

/// What an administrator does once so that the backend can work under an
/// account: what is already in place, and the commands still to run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preparation {
    pub in_place: Vec<String>,
    pub commands: Vec<String>,
}

/// What `vsd doctor` reads of the host: the facts this backend
/// needs (such as its container runtime and its log store), whether
/// operations can run on it, and how it is prepared. It changes nothing.
pub trait Host {
    /// Never fails: a fact it cannot read is a finding too.
    fn findings(&self, work: &mut dyn Work) -> Vec<vsdeploy_domain::host::Finding>;
    /// Whether this host can run operations now; the refusal says what an
    /// administrator does. Reads only what the runtime account may read and
    /// runs nothing.
    fn accepts_operations(&self) -> Result<(), BackendError>;
    /// What an administrator still does on this host for the account. Reads
    /// only what any account may read and runs nothing: the login user asks
    /// it before the runtime account can be reached.
    fn preparation(&self) -> Preparation;
}

/// Starts and observes the detached worker of an accepted operation (D5, B7).
/// A backend that offers one runs its commands through `work`.
pub trait Launcher {
    /// Start `vsd-server worker` for `operation`; returns once it was started.
    fn launch(&self, operation: OperationId, work: &mut dyn Work) -> Result<(), BackendError>;
    /// Whether the worker of `operation`, or any process it started, still
    /// runs. What the worker had others start for it, [`Quiescence`] ends.
    fn running(&self, operation: OperationId, work: &mut dyn Work) -> Result<bool, BackendError>;
}

/// Ends what an operation started and what outlives the commands that started
/// it, such as the container of a check: a command that is stopped at its time
/// limit, on a cancel or with its worker leaves it behind (invariant 10).
pub trait Quiescence {
    /// End and remove what `operation` left at work on the host. The
    /// services of an Installation, its volumes and finished images are not
    /// leftovers. Nothing left is a success, a cancel request does not stop
    /// it, and it is safe to repeat.
    fn settle(&self, operation: OperationId, work: &mut dyn Work) -> Result<(), BackendError>;
}
