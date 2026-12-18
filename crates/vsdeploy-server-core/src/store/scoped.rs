//! Objects loaded within the scope they belong to (D27b): a Release of a
//! Project, a Revision or Plan of an Installation. Acceptance, workers and
//! queries use these loaders, so what belongs to what is decided once.
use super::{StoreError, plans, releases, revisions};
use rusqlite::Connection;
use vsdeploy_domain::{
    InstallationId, PlanId, ProjectId, Reference, ReleaseId, RevisionId, StoreId, plan::Plan,
    release::Release, revision::Revision,
};

pub(crate) fn release(
    db: &Connection,
    project: ProjectId,
    id: ReleaseId,
) -> Result<Option<Release>, StoreError> {
    Ok(releases::get(db, id)?.filter(|release| release.project_id() == project))
}

pub(crate) fn revision(
    db: &Connection,
    installation: InstallationId,
    id: RevisionId,
) -> Result<Option<Revision>, StoreError> {
    Ok(revisions::get(db, id)?.filter(|revision| revision.installation_id() == installation))
}

pub(crate) fn plan(
    db: &Connection,
    installation: InstallationId,
    id: PlanId,
) -> Result<Option<Plan>, StoreError> {
    Ok(plans::get(db, id)?.filter(|plan| plan.installation_id() == installation))
}

/// Whether a reference a command declares names an object in its scope. An
/// Installation must belong to the Project; an operation is checked as a
/// subject, where its Project is compared (Cancel).
pub(crate) fn exists(
    db: &Connection,
    store: StoreId,
    project: ProjectId,
    reference: Reference,
) -> Result<bool, StoreError> {
    Ok(match reference {
        Reference::Release(id) => release(db, project, id)?.is_some(),
        Reference::Installation(id) => super::installations::get(db, id)?
            .is_some_and(|installation| installation.project_id() == project),
        Reference::Revision {
            installation,
            revision: id,
        } => revision(db, installation, id)?.is_some(),
        Reference::Plan {
            installation,
            plan: id,
        } => plan(db, installation, id)?.is_some(),
        Reference::Operation(id) => super::operations::get(db, store, id)?
            .is_some_and(|operation| operation.scope().project_id() == project),
    })
}
