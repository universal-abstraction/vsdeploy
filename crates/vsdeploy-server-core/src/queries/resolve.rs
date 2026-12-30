//! What a person typed, as full references in its scope (D27a, D35): the one
//! place that turns a selector, a prefix, a number or a default into an
//! object, for `Resolve` and for the queries that take an Installation
//! selector. Every answer carries the label a person knows the object by.
use crate::{
    pipeline::{Missing, PipelineError, check_project, named},
    store::{
        StoreError, installations, operations, plans, prefixes, projects, releases, revisions,
        scoped,
    },
};
use rusqlite::Connection;
use vsdeploy_domain::{
    IdPrefix, InstallationId, ProjectId, Reference, ReleaseRef, RevisionRef,
    installation::Installation, plan::Plan, release::Release, revision::Revision,
};
use vsdeploy_protocol::{
    InstallationSelector,
    selector::{
        CANDIDATES_MAX, Candidate, Found, LOOKUPS_MAX, Label, Lookup, PlanLookup, ReleaseLabel,
        ReleaseLookup, Resolve, Resolved, RevisionLabel, RevisionLookup,
    },
};

/// Every lookup in one read snapshot; the first that fails fails the query.
pub(super) fn resolve(
    db: &Connection,
    project: Option<ProjectId>,
    query: &Resolve,
) -> Result<Resolved, PipelineError> {
    if query.lookups.is_empty() || query.lookups.len() > LOOKUPS_MAX {
        return Err(PipelineError::Invalid(format!(
            "a resolution takes 1 to {LOOKUPS_MAX} lookups"
        )));
    }
    let found = query
        .lookups
        .iter()
        .map(|lookup| find(db, project, lookup))
        .collect::<Result<_, _>>()?;
    Ok(Resolved { found })
}

fn find(
    db: &Connection,
    project: Option<ProjectId>,
    lookup: &Lookup,
) -> Result<Found, PipelineError> {
    match lookup {
        Lookup::Release(which) => {
            let release = release(db, named(project)?, which)?;
            Ok(Found {
                reference: Reference::Release(release.id()),
                label: Label::Release(release_label(&release)),
            })
        }
        Lookup::Installation(selector) => {
            let installation = installation(db, named(project)?, selector)?;
            Ok(Found {
                reference: Reference::Installation(installation.id()),
                label: Label::Installation {
                    name: installation.name().clone(),
                    project: projects::name(db, installation.project_id())?,
                    newest_number: installation.newest_number(),
                },
            })
        }
        Lookup::Revision {
            installation: selector,
            revision: which,
        } => {
            let installation = installation(db, named(project)?, selector)?;
            let revision = revision(db, &installation, which)?;
            Ok(Found {
                reference: Reference::Revision {
                    installation: installation.id(),
                    revision: revision.id(),
                },
                label: Label::Revision(revision_label(db, &revision)?),
            })
        }
        Lookup::Plan {
            installation: selector,
            plan: which,
        } => found_plan(db, &installation(db, named(project)?, selector)?, which),
        Lookup::Operation {
            installation: selector,
            operation,
        } => {
            let installation = selector
                .as_ref()
                .map(|selector| {
                    Ok::<_, PipelineError>(installation(db, named(project)?, selector)?.id())
                })
                .transpose()?;
            let found =
                prefixes::operations(db, project, installation, operation, CANDIDATES_MAX + 1)?;
            let id = unique("operation", operation, found, Reference::Operation)?;
            Ok(Found {
                reference: Reference::Operation(id),
                label: Label::Operation,
            })
        }
    }
}

/// A Plan with the Revision it was prepared for, which names it.
fn found_plan(
    db: &Connection,
    installation: &Installation,
    which: &PlanLookup,
) -> Result<Found, PipelineError> {
    let plan = plan(db, installation, which)?;
    let revision = revisions::get(db, plan.revision_id())?.ok_or(PipelineError::NotFound(
        Missing::Revision(plan.revision_id()),
    ))?;
    Ok(Found {
        reference: Reference::Plan {
            installation: installation.id(),
            plan: plan.id(),
        },
        label: Label::Plan {
            revision: revision.id(),
            of: revision_label(db, &revision)?,
        },
    })
}

fn release_label(release: &Release) -> ReleaseLabel {
    ReleaseLabel {
        sequence: release.sequence(),
        version: release.definition().version().clone(),
    }
}

fn revision_label(db: &Connection, revision: &Revision) -> Result<RevisionLabel, PipelineError> {
    let release = releases::get(db, revision.release_id())?.ok_or(PipelineError::NotFound(
        Missing::Release(revision.release_id()),
    ))?;
    Ok(RevisionLabel {
        number: revision.number(),
        release: release.id(),
        release_label: release_label(&release),
    })
}

/// A Release of the Project: by ID or prefix, by its number, or the newest.
fn release(
    db: &Connection,
    project: ProjectId,
    which: &ReleaseLookup,
) -> Result<Release, PipelineError> {
    match which {
        ReleaseLookup::Named(ReleaseRef::Id(prefix)) => {
            let found = prefixes::releases(db, project, prefix, CANDIDATES_MAX + 1)?;
            let id = unique("Release", prefix, found, Reference::Release)?;
            scoped::release(db, project, id)?.ok_or(PipelineError::NotFound(Missing::Release(id)))
        }
        ReleaseLookup::Named(ReleaseRef::Number(number)) => {
            releases::by_sequence(db, project, *number)?
                .ok_or(PipelineError::NotFound(Missing::ReleaseNumber(*number)))
        }
        ReleaseLookup::Newest => {
            releases::newest(db, project)?.ok_or(PipelineError::NotFound(Missing::NewestRelease))
        }
    }
}

/// A Revision of the Installation: by ID or prefix, by its number, the
/// newest, or the one that ran before the active one.
fn revision(
    db: &Connection,
    installation: &Installation,
    which: &RevisionLookup,
) -> Result<Revision, PipelineError> {
    let id = installation.id();
    let name = || installation.name().clone();
    let load = |revision| {
        scoped::revision(db, id, revision)?
            .ok_or(PipelineError::NotFound(Missing::Revision(revision)))
    };
    match which {
        RevisionLookup::Named(RevisionRef::Id(prefix)) => {
            let found = prefixes::revisions(db, id, prefix, CANDIDATES_MAX + 1)?;
            load(unique("Revision", prefix, found, |revision| {
                Reference::Revision {
                    installation: id,
                    revision,
                }
            })?)
        }
        RevisionLookup::Named(RevisionRef::Number(number)) => {
            revisions::by_number(db, id, *number)?.ok_or_else(|| {
                PipelineError::NotFound(Missing::RevisionNumber {
                    installation: name(),
                    number: *number,
                    // A number is given once: one not above the newest given
                    // named a Revision that is gone (D29).
                    removed: installation
                        .newest_number()
                        .is_some_and(|newest| *number <= newest),
                })
            })
        }
        RevisionLookup::Newest => load(
            installation
                .latest_revision()
                .ok_or_else(|| PipelineError::NotFound(Missing::NewestRevision(name())))?,
        ),
        RevisionLookup::Previous => previous(db, installation)?
            .ok_or_else(|| PipelineError::NotFound(Missing::PreviousRevision(name()))),
    }
}

/// The Revision that ran last before the active one and still exists.
pub(super) fn previous(
    db: &Connection,
    installation: &Installation,
) -> Result<Option<Revision>, StoreError> {
    let active = installation.active().map(|selection| selection.revision());
    for ran in operations::runs(db, installation.id())? {
        if Some(ran) != active
            && let Some(revision) = scoped::revision(db, installation.id(), ran)?
        {
            return Ok(Some(revision));
        }
    }
    Ok(None)
}

/// A Plan of the Installation: by ID or prefix, or the prepared one.
fn plan(
    db: &Connection,
    installation: &Installation,
    which: &PlanLookup,
) -> Result<Plan, PipelineError> {
    let id = installation.id();
    let plan = match which {
        PlanLookup::Named(prefix) => {
            let found = prefixes::plans(db, id, prefix, CANDIDATES_MAX + 1)?;
            unique("Plan", prefix, found, |plan| Reference::Plan {
                installation: id,
                plan,
            })?
        }
        PlanLookup::Prepared => installation
            .prepared()
            .map(|selection| selection.plan())
            .ok_or_else(|| {
                PipelineError::NotFound(Missing::PreparedPlan(installation.name().clone()))
            })?,
    };
    plans::get(db, plan)?
        .filter(|found| found.installation_id() == id)
        .ok_or(PipelineError::NotFound(Missing::Reference(
            Reference::Plan {
                installation: id,
                plan,
            },
        )))
}

/// An Installation of the expected Project by ID or prefix (also a removed
/// one) or by name (only one that is not removed).
pub(super) fn installation(
    db: &Connection,
    project: ProjectId,
    selector: &InstallationSelector,
) -> Result<Installation, PipelineError> {
    let id = match selector {
        InstallationSelector::Id(id) => *id,
        InstallationSelector::Prefix(prefix) => {
            let found = prefixes::installations(db, project, prefix, CANDIDATES_MAX + 1)?;
            unique("Installation", prefix, found, Reference::Installation)?
        }
        InstallationSelector::Name(name) => {
            return match installations::by_name(db, project, name)? {
                Some(installation) => Ok(installation),
                None => Err(PipelineError::NotFound(unnamed(db, project, name)?)),
            };
        }
    };
    let installation = load(db, id)?;
    check_project(Some(project), Some(installation.project_id()))?;
    Ok(installation)
}

/// How many of the Project's Installations an error names.
const OTHERS: u16 = 10;

fn unnamed(
    db: &Connection,
    project: ProjectId,
    name: &vsdeploy_domain::InstallationName,
) -> Result<Missing, PipelineError> {
    let others = installations::page(db, project, None, OTHERS)?;
    Ok(Missing::InstallationName {
        name: name.clone(),
        others: others.iter().map(|other| other.name().clone()).collect(),
    })
}

pub(super) fn load(db: &Connection, id: InstallationId) -> Result<Installation, PipelineError> {
    installations::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Installation(id)))
}

/// The one match, or why there is not exactly one.
fn unique<T: Copy>(
    kind: &'static str,
    prefix: &IdPrefix,
    found: Vec<prefixes::Match<T>>,
    reference: impl Fn(T) -> Reference,
) -> Result<T, PipelineError> {
    match found.as_slice() {
        [] => Err(PipelineError::NotFound(Missing::Prefix {
            kind,
            prefix: prefix.clone(),
        })),
        [only] => Ok(only.id),
        _ => Err(PipelineError::Ambiguous {
            kind,
            prefix: prefix.clone(),
            candidates: found
                .into_iter()
                .map(|found| Candidate {
                    reference: reference(found.id),
                    created_at: found.created_at,
                    name: found.name,
                })
                .collect(),
        }),
    }
}
