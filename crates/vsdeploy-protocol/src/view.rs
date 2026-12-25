//! Read views a server sends: operation state and change records.
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{
    InstallationId, InstallationName, NetworkId, OperationId, PlanId, ReleaseId, RevisionId,
    Timestamp, ValueError, Version,
    operation::{AccessClass, CancelRequest, Operation, OperationKind, OperationState, Scope},
};

/// What a client sees of an operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationView {
    pub operation: OperationId,
    pub kind: OperationKind,
    pub access: AccessClass,
    pub scope: Scope,
    pub state: OperationState,
    /// A recorded cancel request; the operation stops at its next step.
    pub cancel: Option<CancelRequest>,
    pub server_version: Version,
    pub accepted_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    /// The name of the Installation it acts on, filled by the server.
    pub installation_name: Option<InstallationName>,
    /// What it did, once it succeeded (D25); included in `Accepted` and `Status`.
    /// List entries omit this detail.
    pub detail: Option<Box<crate::OperationDetail>>,
}
impl From<&Operation> for OperationView {
    fn from(operation: &Operation) -> Self {
        Self {
            operation: operation.id(),
            kind: operation.request().info().kind(),
            access: operation.access(),
            scope: operation.scope(),
            state: operation.state().clone(),
            cancel: operation.cancel_request(),
            server_version: operation.server_version().clone(),
            accepted_at: operation.accepted_at(),
            finished_at: operation.finished_at(),
            installation_name: None,
            detail: None,
        }
    }
}

/// Position in a Store's change sequence; 0 is before the first change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeCursor(u64);
impl ChangeCursor {
    pub const START: Self = Self(0);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The object a change touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangedObject {
    Release(ReleaseId),
    Installation(InstallationId),
    Revision {
        installation: InstallationId,
        revision: RevisionId,
    },
    Plan {
        installation: InstallationId,
        plan: PlanId,
    },
    Operation(OperationId),
    Network(NetworkId),
}

/// One change: the object, and the operation that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub cursor: ChangeCursor,
    pub object: ChangedObject,
    pub operation: OperationId,
}

/// One page of changes after a cursor; `next` is the cursor to ask from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePage {
    pub records: Vec<ChangeRecord>,
    pub next: ChangeCursor,
}

/// Number of records a page may hold: 1 to 500.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16")]
pub struct PageLimit(u16);
impl PageLimit {
    pub const MAX: u16 = 500;
    pub fn new(value: u16) -> Result<Self, ValueError> {
        if value == 0 || value > Self::MAX {
            return Err(ValueError::new("page limit", "expected 1 to 500"));
        }
        Ok(Self(value))
    }
    pub fn get(self) -> u16 {
        self.0
    }
}
impl TryFrom<u16> for PageLimit {
    type Error = ValueError;
    fn try_from(value: u16) -> Result<Self, ValueError> {
        Self::new(value)
    }
}
