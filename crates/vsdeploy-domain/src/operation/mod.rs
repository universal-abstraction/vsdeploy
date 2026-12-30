//! Operations: the journal of every mutation (D7).
//!
//! Each mutation is a command type ([`command`]) that declares its parameters
//! and properties in one place (D8): what it acts on (its subject), how it is authorized, its
//! phases, its output. [`commands!`] is the only list of commands; it builds
//! the kind enum and the request envelope from it. A command holds only what
//! the client decides; facts derived from stored state (scope, access class of
//! a subject) are computed at acceptance and kept in the [`Operation`] record.
mod chain;
pub mod command;
mod phase;
mod record;

pub use chain::{Chain, StepOf};
pub use phase::{
    CheckPhase, ControlPhase, NoPhase, Phase, PhaseFamily, PreparePhase, PromotePhase,
    PublishPhase, RemovalPhase, RunPhase, StepKind,
};
pub use record::{NewOperation, Operation, OperationRecord, Running};

use crate::{
    id::{
        CheckId, InstallationId, NetworkId, OperationId, PlanId, ProjectId, ReleaseId, RevisionId,
        StoreId,
    },
    installation::Selection,
    payload::Content,
    settings::Setting,
    value::{
        InstallationName, LogicalName, NetworkName, Reason, ReleaseSequence, RevisionNumber,
        Timestamp, Version,
    },
};
use command::{
    Cancel, Check, InstallationConfigure, InstallationCreate, InstallationRemove, NetworkCreate,
    NetworkRemove, Prepare, Promote, ReleasePublish, ReleaseRemove, Restart, RevisionCopy,
    RevisionCreate, RevisionRemove, Run, Start, Stop,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt::Debug;

/// What a session policy authorizes (D13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AccessClass {
    Read,
    PrivateRead,
    Mutation,
    Destructive,
}

/// Where an operation acts, derived at acceptance from the loaded subject: on
/// an object of the Store itself, of a Project, or of an Installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ScopeFields", into = "ScopeFields")]
pub enum Scope {
    Store {
        store: StoreId,
    },
    Project {
        store: StoreId,
        project: ProjectId,
    },
    Installation {
        store: StoreId,
        project: ProjectId,
        installation: InstallationId,
    },
}
impl Scope {
    pub fn store(store: StoreId) -> Self {
        Self::Store { store }
    }
    pub fn project(store: StoreId, project: ProjectId) -> Self {
        Self::Project { store, project }
    }
    pub fn installation(store: StoreId, project: ProjectId, installation: InstallationId) -> Self {
        Self::Installation {
            store,
            project,
            installation,
        }
    }
    pub fn store_id(&self) -> StoreId {
        match self {
            Self::Store { store }
            | Self::Project { store, .. }
            | Self::Installation { store, .. } => *store,
        }
    }
    /// `None` for an operation on an object of the Store itself.
    pub fn project_id(&self) -> Option<ProjectId> {
        match self {
            Self::Store { .. } => None,
            Self::Project { project, .. } | Self::Installation { project, .. } => Some(*project),
        }
    }
    pub fn installation_id(&self) -> Option<InstallationId> {
        match self {
            Self::Store { .. } | Self::Project { .. } => None,
            Self::Installation { installation, .. } => Some(*installation),
        }
    }
    /// Whether a client that expects `project` may act on what lies here: an
    /// object of a Project only when it is that Project's, an object of the
    /// Store always, because it belongs to none.
    pub fn open_to(&self, project: Option<ProjectId>) -> bool {
        self.project_id().is_none_or(|own| project == Some(own))
    }
}

/// The form a [`Scope`] is written in: one flat record, whatever its kind.
#[derive(Serialize, Deserialize)]
#[serde(rename = "Scope")]
struct ScopeFields {
    store: StoreId,
    project: Option<ProjectId>,
    installation: Option<InstallationId>,
}
impl From<Scope> for ScopeFields {
    fn from(scope: Scope) -> Self {
        Self {
            store: scope.store_id(),
            project: scope.project_id(),
            installation: scope.installation_id(),
        }
    }
}
impl TryFrom<ScopeFields> for Scope {
    type Error = crate::rule::RuleError;
    fn try_from(fields: ScopeFields) -> Result<Self, Self::Error> {
        let store = fields.store;
        match (fields.project, fields.installation) {
            (None, None) => Ok(Self::Store { store }),
            (Some(project), None) => Ok(Self::Project { store, project }),
            (Some(project), Some(installation)) => Ok(Self::Installation {
                store,
                project,
                installation,
            }),
            (None, Some(_)) => Err(crate::rule::RuleError::Scope),
        }
    }
}

/// The object a command acts on. The server loads it at acceptance, checks that
/// it belongs to the expected Project and derives the [`Scope`] from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    /// The Store itself (network create and list).
    Store,
    Network(NetworkId),
    /// The expected Project itself (publish, Installation create).
    Project,
    Release(ReleaseId),
    Installation(InstallationId),
    /// Another operation: the command takes its scope and access class.
    Operation(OperationId),
}

impl Subject {
    /// Whether an operation on this object may have `scope`.
    pub fn lies_in(&self, scope: Scope) -> bool {
        match self {
            Self::Store | Self::Network(_) => matches!(scope, Scope::Store { .. }),
            Self::Project | Self::Release(_) => matches!(scope, Scope::Project { .. }),
            Self::Installation(id) => scope.installation_id() == Some(*id),
            Self::Operation(_) => true,
        }
    }
}

/// How a command is authorized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Class(AccessClass),
    /// The access class of the cancelled operation.
    OfSubject,
}

/// The kind of a listed command; implemented by [`commands!`] only.
pub trait CommandKind {
    const KIND: OperationKind;
}

/// A mutation: its parameters are the fields of the implementing type, its
/// properties are declared here.
pub trait Command:
    CommandKind + Clone + Debug + Serialize + DeserializeOwned + Into<OperationRequest>
{
    /// The phases a handler of this command may enter, besides `Recording`.
    type Phase: PhaseFamily;
    /// What a succeeded operation of this command returns.
    type Output: Into<OperationResult> + TryFrom<OperationResult>;
    fn subject(&self) -> Subject;
    fn access(&self) -> Access {
        Access::Class(AccessClass::Mutation)
    }
    /// The content the command consumes, put before it is submitted (D28).
    fn content(&self) -> Option<Content> {
        None
    }
    /// The objects the command names besides its subject (D27b); acceptance
    /// checks each in its scope before the operation is recorded.
    fn references(&self) -> Vec<crate::reference::Reference> {
        Vec::new()
    }
}

/// The object-safe view of any command, for code that holds a request of any
/// kind (pipelines, journal checks).
pub trait CommandInfo {
    fn kind(&self) -> OperationKind;
    fn subject(&self) -> Subject;
    fn access(&self) -> Access;
    fn content(&self) -> Option<Content>;
    fn references(&self) -> Vec<crate::reference::Reference>;
    fn owns_phase(&self, phase: Phase) -> bool;
    fn accepts(&self, result: &OperationResult) -> bool;
}
impl<C: Command> CommandInfo for C {
    fn kind(&self) -> OperationKind {
        C::KIND
    }
    fn subject(&self) -> Subject {
        Command::subject(self)
    }
    fn access(&self) -> Access {
        Command::access(self)
    }
    fn content(&self) -> Option<Content> {
        Command::content(self)
    }
    fn references(&self) -> Vec<crate::reference::Reference> {
        Command::references(self)
    }
    fn owns_phase(&self, phase: Phase) -> bool {
        C::Phase::owns(phase)
    }
    fn accepts(&self, result: &OperationResult) -> bool {
        C::Output::try_from(result.clone()).is_ok()
    }
}

/// Builds the kind enum and the request envelope from the list of commands. A
/// listed type without `impl Command`, or a command missing from the list, does
/// not compile.
macro_rules! commands {
    ($($name:ident),+ $(,)?) => {
        /// The kind of an operation: one per command.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum OperationKind { $($name),+ }

        /// Any command: what a client submits and the journal stores.
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum OperationRequest { $($name($name)),+ }

        $(
            impl CommandKind for $name {
                const KIND: OperationKind = OperationKind::$name;
            }
            impl From<$name> for OperationRequest {
                fn from(command: $name) -> Self {
                    Self::$name(command)
                }
            }
        )+

        impl OperationRequest {
            pub fn info(&self) -> &dyn CommandInfo {
                match self {
                    $(Self::$name(command) => command),+
                }
            }
        }
    };
}

commands!(
    ReleasePublish,
    ReleaseRemove,
    InstallationCreate,
    InstallationConfigure,
    InstallationRemove,
    RevisionCreate,
    RevisionCopy,
    RevisionRemove,
    Prepare,
    Check,
    Promote,
    Start,
    Stop,
    Restart,
    Run,
    Cancel,
    NetworkCreate,
    NetworkRemove,
);

impl OperationKind {
    /// What a command of this kind does to every service of the active Plan
    /// because it was asked to (D37); `None` for the other kinds, a Promote
    /// among them, whose Plan records an effect per service.
    pub fn requested(self) -> Option<crate::effect::Action> {
        use crate::effect::Action;
        match self {
            Self::Start => Some(Action::Start),
            Self::Restart => Some(Action::Restart),
            Self::Stop => Some(Action::Stop),
            Self::ReleasePublish
            | Self::ReleaseRemove
            | Self::InstallationCreate
            | Self::InstallationConfigure
            | Self::InstallationRemove
            | Self::RevisionCreate
            | Self::RevisionCopy
            | Self::RevisionRemove
            | Self::Prepare
            | Self::Check
            | Self::Run
            | Self::Promote
            | Self::NetworkCreate
            | Self::NetworkRemove
            | Self::Cancel => None,
        }
    }

    /// Whether an operation of this kind changes what runs once its first
    /// phase began; the others change records and files only.
    fn touches_what_runs(self) -> bool {
        match self {
            Self::Promote | Self::Start | Self::Stop | Self::Restart | Self::InstallationRemove => {
                true
            }
            Self::ReleasePublish
            | Self::ReleaseRemove
            | Self::InstallationCreate
            | Self::InstallationConfigure
            | Self::RevisionCreate
            | Self::RevisionCopy
            | Self::RevisionRemove
            | Self::Prepare
            | Self::Check
            | Self::Run
            | Self::NetworkCreate
            | Self::NetworkRemove
            | Self::Cancel => false,
        }
    }

    /// What a success of this kind does to whether the Installation runs:
    /// `Some(true)` it started, `Some(false)` it stopped, `None` neither.
    pub fn run_change(self) -> Option<bool> {
        match self {
            Self::Promote | Self::Start | Self::Restart => Some(true),
            Self::Stop => Some(false),
            Self::ReleasePublish
            | Self::ReleaseRemove
            | Self::InstallationCreate
            | Self::InstallationConfigure
            | Self::InstallationRemove
            | Self::RevisionCreate
            | Self::RevisionCopy
            | Self::RevisionRemove
            | Self::Prepare
            | Self::Check
            | Self::Run
            | Self::NetworkCreate
            | Self::NetworkRemove
            | Self::Cancel => None,
        }
    }
}

/// A request to cancel a running operation: the Cancel operation that made it
/// and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRequest {
    pub by: OperationId,
    pub at: Timestamp,
}

/// What an [`InstallationConfigure`] changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configured {
    /// The new Revision; `None` when there was nothing to change, or no
    /// Revision to change yet.
    pub revision: Option<RevisionId>,
    /// Values of the settings file the server has differently since the file
    /// delivered them, which stay the server's.
    pub kept: Vec<Setting>,
}

/// A recorded Check and whether it passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub check: CheckId,
    pub passed: bool,
}

/// A prepared Plan and the volumes its Prepare created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prepared {
    pub plan: PlanId,
    pub created: Vec<LogicalName>,
    /// The version that waited, nobody ever switched to and this one
    /// replaced: it is removed (D66).
    #[serde(default)]
    pub displaced: Option<RemovedRevision>,
}

/// The selection a Promote made active and what it did to each service
/// (D37): the effects its Plan recorded, kept with the outcome so they stay
/// readable when the Plan is removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promoted {
    pub selection: Selection,
    pub effects: crate::effect::Effects,
}

/// What a `release remove` removed, recorded with its outcome because the
/// Release is gone afterwards (D25).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedRelease {
    pub release: ReleaseId,
    pub sequence: ReleaseSequence,
    pub version: Version,
    /// Images no other Release referenced.
    pub images: u32,
}

/// A Revision that is removed: by `revision remove`, or by a Prepare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedRevision {
    pub revision: RevisionId,
    /// Its number. Results of schema 14 and older have none.
    #[serde(default)]
    pub number: Option<RevisionNumber>,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    /// Configuration payloads no other Revision had.
    pub configs: u32,
}

/// What an Installation removal removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedInstallation {
    pub installation: InstallationId,
    pub name: InstallationName,
    pub revisions: u32,
    pub resources: u32,
}

/// What a `network remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedNetwork {
    pub network: NetworkId,
    pub name: NetworkName,
}

macro_rules! results {
    ($($variant:ident($output:ty)),+ $(,)?) => {
        /// The stored result of a succeeded operation; each command's `Output`
        /// converts into it and back.
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum OperationResult {
            $($variant($output),)+
            /// A command without output.
            Done,
        }
        $(
            impl From<$output> for OperationResult {
                fn from(output: $output) -> Self {
                    Self::$variant(output)
                }
            }
            impl TryFrom<OperationResult> for $output {
                type Error = OperationResult;
                fn try_from(result: OperationResult) -> Result<Self, OperationResult> {
                    if let OperationResult::$variant(output) = result {
                        Ok(output)
                    } else {
                        Err(result)
                    }
                }
            }
        )+
    };
}

results!(
    Release(ReleaseId),
    Installation(InstallationId),
    Revision(RevisionId),
    Configured(Configured),
    Prepared(Prepared),
    Check(CheckOutcome),
    Ran(crate::once::Ran),
    Selection(Selection),
    Promoted(Promoted),
    ReleaseRemoved(RemovedRelease),
    RevisionRemoved(RemovedRevision),
    InstallationRemoved(RemovedInstallation),
    Network(NetworkId),
    NetworkRemoved(RemovedNetwork),
);

impl From<()> for OperationResult {
    fn from((): ()) -> Self {
        Self::Done
    }
}
impl TryFrom<OperationResult> for () {
    type Error = OperationResult;
    fn try_from(result: OperationResult) -> Result<Self, OperationResult> {
        if result == OperationResult::Done {
            Ok(())
        } else {
            Err(result)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationState {
    Accepted,
    Running {
        phase: Phase,
    },
    Succeeded {
        result: OperationResult,
    },
    /// `phase` is `None` when the operation failed before its first phase.
    Failed {
        phase: Option<Phase>,
        error: Reason,
        /// What a person can do about it. States of schema 13 and older have
        /// none.
        #[serde(default)]
        remedy: Option<crate::Remedy>,
        /// What was seen of the services or the artifact it failed on. States
        /// of schema 14 and older have none.
        #[serde(default)]
        symptoms: Vec<crate::Symptom>,
    },
    /// The server stopped while the operation ran; reported, never resolved
    /// automatically.
    Interrupted {
        phase: Option<Phase>,
    },
    /// An I/O error happened after a commit started (invariant 9).
    Unknown {
        phase: Option<Phase>,
    },
}
impl OperationState {
    /// Whether an operation of `kind` is over and everything runs as it did
    /// before it. An unknown outcome says neither.
    pub fn left_what_runs(&self, kind: OperationKind) -> bool {
        match self {
            Self::Accepted | Self::Running { .. } | Self::Unknown { .. } => false,
            Self::Succeeded { .. } => !kind.touches_what_runs(),
            Self::Failed { phase, .. } | Self::Interrupted { phase } => {
                phase.is_none() || !kind.touches_what_runs()
            }
        }
    }
}

#[cfg(test)]
mod tests;
