//! What a finished operation did (D25): the objects its result names, built
//! by the server from its records when it answers, with the same views the
//! queries of those objects use.
use crate::{InstallationSummary, OperationView, ReleaseDetail, RevisionEntry};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use vsdeploy_domain::{
    LogicalName, PlanId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, Timestamp,
    Version, check::CheckRun, effect::Effects, id::CheckId, plan::PublishedPort,
};

/// The detail of a succeeded operation, by what its result names. Removals
/// carry what they removed in their result and have none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationDetail {
    /// The published Release; each artifact's `made_by` tells whether this
    /// publish built it.
    Published(ReleaseDetail),
    InstallationCreated(InstallationSummary),
    /// The created Revision with what it changed: a push, or a copy of an
    /// earlier Revision (D36).
    RevisionCreated(RevisionEntry),
    Prepared(PlanView),
    Checked(CheckView),
    /// What runs after a Promote, start or restart, and what it did to each
    /// service and why (D37): the effects the Promote recorded, or what the
    /// command asked of every service.
    Started {
        installation: InstallationSummary,
        effects: Effects,
    },
    Stopped(InstallationSummary),
    /// The operation a cancel was recorded on.
    Cancelled(Box<OperationView>),
    /// The object the result names was removed since.
    Gone,
}

/// A Plan with what its Promote does to each service and why, as recorded
/// when it was prepared against the Plan that was active then (D37).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanView {
    pub plan: PlanId,
    pub revision: RevisionId,
    /// The Revision's number (D29).
    pub revision_number: RevisionNumber,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    pub prepared_against: Option<PlanId>,
    pub effects: Effects,
    pub published: Vec<PublishedPort>,
    /// The `confirm` services named with `--restart`.
    pub restart: BTreeSet<LogicalName>,
    /// The volumes its Prepare created.
    pub created: Vec<LogicalName>,
    pub created_at: Timestamp,
}

/// A Check with every check as it ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckView {
    pub check: CheckId,
    pub plan: PlanId,
    pub passed: bool,
    /// In declaration order, up to the first that did not pass.
    pub runs: Vec<CheckRun>,
    pub checked_at: Timestamp,
}
