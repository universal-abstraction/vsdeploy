//! What a `Resolve` found, as the typed IDs and labels a command needs
//! (D27a, D35). A front end resolves everything a command names in one
//! batch ([`crate::link::Link::resolve`]) and reads each answer here; the
//! commands of this crate take the IDs.
use crate::error::{Result, WorkspaceError};
use vsdeploy_domain::{
    InstallationId, InstallationName, OperationId, PlanId, Reference, ReleaseId, RevisionId,
    RevisionNumber,
};
use vsdeploy_protocol::selector::{Found, Label, ReleaseLabel, RevisionLabel};

fn unexpected(found: &Found, wanted: &str) -> WorkspaceError {
    WorkspaceError::Transport(format!(
        "the server resolved a {} where {wanted} was asked for",
        found.reference.kind()
    ))
}

/// An Installation with its name and the newest Revision number given in
/// it: the base a new Revision names (D29).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundInstallation {
    pub id: InstallationId,
    pub name: InstallationName,
    pub newest_number: Option<RevisionNumber>,
}

impl BoundInstallation {
    /// Without one there is nothing to deploy as it is: the first `deploy`
    /// makes it.
    pub fn has_revision(&self) -> bool {
        self.newest_number.is_some()
    }
}

/// A Release with its number and version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundRelease {
    pub id: ReleaseId,
    pub label: ReleaseLabel,
}

/// A Revision of an Installation with its number and Release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundRevision {
    pub installation: InstallationId,
    pub id: RevisionId,
    pub label: RevisionLabel,
}

/// A Plan, named by the Revision it was prepared for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundPlan {
    pub installation: InstallationId,
    pub id: PlanId,
    pub revision: RevisionId,
    pub of: RevisionLabel,
}

pub fn installation(found: Found) -> Result<BoundInstallation> {
    match (found.reference, found.label) {
        (
            Reference::Installation(id),
            Label::Installation {
                name,
                newest_number,
            },
        ) => Ok(BoundInstallation {
            id,
            name,
            newest_number,
        }),
        (reference, label) => Err(unexpected(&Found { reference, label }, "an Installation")),
    }
}

pub fn release(found: Found) -> Result<BoundRelease> {
    match (found.reference, found.label) {
        (Reference::Release(id), Label::Release(label)) => Ok(BoundRelease { id, label }),
        (reference, label) => Err(unexpected(&Found { reference, label }, "a Release")),
    }
}

pub fn revision(found: Found) -> Result<BoundRevision> {
    match (found.reference, found.label) {
        (
            Reference::Revision {
                installation,
                revision,
            },
            Label::Revision(label),
        ) => Ok(BoundRevision {
            installation,
            id: revision,
            label,
        }),
        (reference, label) => Err(unexpected(&Found { reference, label }, "a Revision")),
    }
}

pub fn plan(found: Found) -> Result<BoundPlan> {
    match (found.reference, found.label) {
        (Reference::Plan { installation, plan }, Label::Plan { revision, of }) => Ok(BoundPlan {
            installation,
            id: plan,
            revision,
            of,
        }),
        (reference, label) => Err(unexpected(&Found { reference, label }, "a Plan")),
    }
}

pub fn operation(found: &Found) -> Result<OperationId> {
    if let Reference::Operation(id) = found.reference {
        Ok(id)
    } else {
        Err(unexpected(found, "an operation"))
    }
}
