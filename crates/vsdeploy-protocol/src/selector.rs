//! Resolution of what a person typed into full IDs (D27a, D35): one
//! [`Resolve`] per command, read in one snapshot, before the client builds a
//! request. Every reference of a command goes through it: an ID, a prefix, a
//! number, and the defaults a command leaves to the server.
use crate::{InstallationSelector, query::Query};
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{
    IdPrefix, InstallationName, ProjectName, Reference, ReleaseId, ReleaseRef, ReleaseSequence,
    RevisionId, RevisionNumber, RevisionRef, Timestamp, Version, operation::Subject,
};

/// The most lookups one [`Resolve`] may carry; a command names a few objects.
pub const LOOKUPS_MAX: usize = 8;
/// The most candidates an ambiguous prefix reports.
pub const CANDIDATES_MAX: usize = 10;

/// One object to find, in its scope. A Revision or Plan is looked up in its
/// Installation, which the same lookup selects; an operation optionally in
/// one Installation (a history filter), otherwise in the Project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lookup {
    Release(ReleaseLookup),
    Installation(InstallationSelector),
    Revision {
        installation: InstallationSelector,
        revision: RevisionLookup,
    },
    Plan {
        installation: InstallationSelector,
        plan: PlanLookup,
    },
    Operation {
        installation: Option<InstallationSelector>,
        operation: IdPrefix,
    },
}

/// Which Release of the Project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseLookup {
    Named(ReleaseRef),
    /// The newest Release of the Project.
    Newest,
}

/// Which Revision of an Installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevisionLookup {
    Named(RevisionRef),
    /// The newest Revision that is not removed: what `deploy` takes.
    Newest,
    /// The Revision that ran last before the active one and still exists:
    /// what `rollback` takes (D36).
    Previous,
}

/// Which Plan of an Installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanLookup {
    Named(IdPrefix),
    /// The prepared Plan: what `check` and `promote` take.
    Prepared,
}

/// Find each lookup in the expected Project. The answer has one entry per
/// lookup, in order; the first lookup that matches nothing or several objects
/// fails the query with `NotFound` or `AmbiguousPrefix`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolve {
    pub lookups: Vec<Lookup>,
}
impl Query for Resolve {
    fn subject(&self) -> Subject {
        Subject::Project
    }
}

/// What each lookup found, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub found: Vec<Found>,
}

/// One object a lookup found: its full reference and what a person calls it,
/// for the line they confirm and for the journal (D31, D35).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub reference: Reference,
    pub label: Label,
}

/// How a person names a found object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Label {
    Release(ReleaseLabel),
    Installation {
        name: InstallationName,
        /// The Project it belongs to.
        project: ProjectName,
        /// The newest Revision number given: the base a new Revision names
        /// (D29).
        newest_number: Option<RevisionNumber>,
    },
    Revision(RevisionLabel),
    /// A Plan is named by the Revision it was prepared for.
    Plan {
        revision: RevisionId,
        of: RevisionLabel,
    },
    Operation,
}

/// "Release 5 (1.0.1)".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseLabel {
    pub sequence: ReleaseSequence,
    pub version: Version,
}

/// "Revision #3 · Release 5 (1.0.1)".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionLabel {
    pub number: RevisionNumber,
    pub release: ReleaseId,
    pub release_label: ReleaseLabel,
}

/// One object an ambiguous prefix matches, with what tells it apart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub reference: Reference,
    /// When it was created, where the Store records it.
    pub created_at: Option<Timestamp>,
    /// An Installation's name.
    pub name: Option<InstallationName>,
}
