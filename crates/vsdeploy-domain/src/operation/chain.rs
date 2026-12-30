//! Commands a client runs as several operations.
use crate::id::OperationId;
use serde::{Deserialize, Serialize};

/// A command that is several operations, each waited for (D11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chain {
    /// Prepare, Check, Promote.
    Deploy,
    /// Make a Revision with other settings, then deploy it.
    Configure,
    /// Copy an earlier Revision, then deploy the copy (D36).
    Rollback,
    /// Remove what retention drops, one operation each (D11).
    Prune,
    /// Make a Revision with edited config files, then deploy it.
    Apply,
    /// Make a Revision and prepare it, for a later Promote.
    Prepare,
}
impl std::fmt::Display for Chain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Deploy => "deploy",
            Self::Configure => "change of the installation config",
            Self::Rollback => "rollback",
            Self::Prune => "prune",
            Self::Apply => "change of the config files",
            Self::Prepare => "prepare",
        })
    }
}

/// The command an operation is a step of, as the client that sent it says.
/// It only groups the history: nothing is allowed or refused for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOf {
    pub chain: Chain,
    /// The command's first operation, which stands for the command; the first
    /// step names itself.
    pub first: OperationId,
}
