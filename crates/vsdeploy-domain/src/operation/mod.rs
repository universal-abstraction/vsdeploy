//! Operations: the journal of every mutation (D7).
//!
//! Each mutation is a command type ([`command`]) that declares its parameters
//! and properties in one place (D8): what it acts on (its subject), how it is authorized, its
//! phases, its output. [`commands!`] is the only list of commands; it builds
//! the kind enum and the request envelope from it. A command holds only what
//! the client decides; facts derived from stored state (scope, access class of
//! a subject) are computed at acceptance and kept in the [`Operation`] record.
pub mod command;
mod phase;
mod record;

pub use phase::{
    CheckPhase, ControlPhase, NoPhase, Phase, PhaseFamily, PreparePhase, PromotePhase,
    PublishPhase, RemovalPhase, StepKind,
};
pub use record::{NewOperation, Operation, OperationRecord, Running};

use crate::{
    id::{CheckId, InstallationId, OperationId, PlanId, ProjectId, ReleaseId, RevisionId, StoreId},
    installation::Selection,
    payload::Content,
    value::{InstallationName, LogicalName, Reason, ReleaseSequence, Timestamp, Version},
};
use command::{
    Cancel, Check, InstallationCreate, InstallationRemove, Prepare, Promote, ReleasePublish,
    ReleaseRemove, Restart, RevisionCopy, RevisionCreate, RevisionRemove, Start, Stop,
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

/// Where an operation acts: the Store, the Project and, for an Installation
/// command, the Installation. Derived at acceptance from the loaded subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    store: StoreId,
    project: ProjectId,
    installation: Option<InstallationId>,
}
impl Scope {
    pub fn project(store: StoreId, project: ProjectId) -> Self {
        Self {
            store,
            project,
            installation: None,
        }
    }
    pub fn installation(store: StoreId, project: ProjectId, installation: InstallationId) -> Self {
        Self {
            store,
            project,
            installation: Some(installation),
        }
    }
    pub fn store_id(&self) -> StoreId {
        self.store
    }
    pub fn project_id(&self) -> ProjectId {
        self.project
    }
    pub fn installation_id(&self) -> Option<InstallationId> {
        self.installation
    }
}

/// The object a command acts on. The server loads it at acceptance, checks that
/// it belongs to the expected Project and derives the [`Scope`] from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    /// The expected Project itself (publish, Installation create).
    Project,
    Release(ReleaseId),
    Installation(InstallationId),
    /// Another operation: the command takes its scope and access class.
    Operation(OperationId),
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
    Cancel,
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
            | Self::InstallationRemove
            | Self::RevisionCreate
            | Self::RevisionCopy
            | Self::RevisionRemove
            | Self::Prepare
            | Self::Check
            | Self::Promote
            | Self::Cancel => None,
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
            | Self::InstallationRemove
            | Self::RevisionCreate
            | Self::RevisionCopy
            | Self::RevisionRemove
            | Self::Prepare
            | Self::Check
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

/// What a `revision remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedRevision {
    pub revision: RevisionId,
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
    Prepared(Prepared),
    Check(CheckOutcome),
    Selection(Selection),
    Promoted(Promoted),
    ReleaseRemoved(RemovedRelease),
    RevisionRemoved(RemovedRevision),
    InstallationRemoved(RemovedInstallation),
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

#[cfg(test)]
mod tests;
