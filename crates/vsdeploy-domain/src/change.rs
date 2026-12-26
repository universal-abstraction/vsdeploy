//! What a change of the Store is about: the Store keeps it with every change,
//! and a client learns from it what to read again.
use crate::id::{InstallationId, NetworkId, OperationId, PlanId, ReleaseId, RevisionId};
use serde::{Deserialize, Serialize};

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
