//! What an operation came across that is no failure, and that a person may
//! want to act on or would otherwise misread.
use crate::LogicalName;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notice {
    /// The service did not end on its stop signal and was killed after its
    /// stop grace period.
    Killed {
        service: LogicalName,
        grace_seconds: u64,
    },
    /// These services ran before a start, which left them alone.
    AlreadyRan { services: BTreeSet<LogicalName> },
}
