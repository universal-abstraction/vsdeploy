//! The two reads that name no Project (D61): everything a Store runs, and
//! the Projects of a Store by what a person calls them. Every other read of
//! an Installation starts with a Project the client already knows.
use crate::{InstallationEntry, InstallationSelector, PageLimit, Query};
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{
    InstallationId, InstallationName, ProjectId, ProjectName, Version, manifest::BackendKind,
    operation::Subject,
};

/// A Project as a Store knows it. The name is a label: two Projects of one
/// Store may share it, their IDs tell them apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProjectLabel {
    pub name: ProjectName,
    pub id: ProjectId,
}

/// The Projects of the Store with their Installations that are not removed
/// and what runs, by Project name, Project ID and Installation name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overview {
    pub limit: PageLimit,
    /// Only rows after this one.
    pub after: Option<OverviewCursor>,
}
impl Query for Overview {
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// A place in the order of [`Overview`]; without an Installation it is
/// before the Project's first one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewCursor {
    pub project: ProjectLabel,
    pub installation: Option<InstallationName>,
}

/// One Installation, or a Project that has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewRow {
    pub project: ProjectLabel,
    pub installation: Option<InstallationEntry>,
}

/// One page of the overview; `next` is the `after` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewPage {
    pub rows: Vec<OverviewRow>,
    pub next: Option<OverviewCursor>,
}

/// What a Store is besides what it holds, for a person who looks at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreDescribe {}
impl Query for StoreDescribe {
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// The answer to [`StoreDescribe`]. A fact the server cannot read is absent
/// and fails nothing: `doctor` says why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreDescription {
    pub backend: BackendKind,
    /// The version of the software the backend drives.
    pub backend_version: Option<Version>,
    /// What the runtime account can still write on the Store's file system.
    pub free_bytes: Option<u64>,
}

/// The free space of the Store's file system below which a publish is refused:
/// sources, the build and the new images all need room.
pub const PUBLISH_MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The most Projects one [`Find`] answers with, and the most Installations
/// of each.
pub const FOUND_MAX: usize = 20;

/// The Projects a person means: those with this name, and those whose ID
/// starts with it when it reads as an ID prefix. It observes nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Find {
    pub project: ProjectName,
    /// Only the Installation this selects; `None` finds all that are not
    /// removed.
    pub installation: Option<InstallationSelector>,
}
impl Query for Find {
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// What [`Find`] found, by name and ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundProjects {
    pub projects: Vec<FoundProject>,
    /// There are more Projects than [`FOUND_MAX`], so what is here does not
    /// show that an Installation is the only one that fits.
    pub more: bool,
}

/// A Project with the Installations that were asked for; none when it has no
/// such Installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundProject {
    pub project: ProjectLabel,
    pub installations: Vec<FoundInstallation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundInstallation {
    pub id: InstallationId,
    pub name: InstallationName,
}
