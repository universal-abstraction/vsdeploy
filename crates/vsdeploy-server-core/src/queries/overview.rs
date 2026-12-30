//! The reads that name no Project (D61): what a whole Store runs, and which
//! Projects a person means by a name.
use super::{bounded_page, resolve, runtimes, views};
use crate::{
    pipeline::{Missing, PipelineError},
    queries::Probe,
    store::{Store, installations, projects},
};
use rusqlite::Connection;
use vsdeploy_domain::{ProjectId, installation::Installation};
use vsdeploy_protocol::{
    ErrorCode, FOUND_MAX, Find, FoundInstallation, FoundProject, FoundProjects, InstallationEntry,
    InstallationSelector, Overview, OverviewCursor, OverviewPage, OverviewRow, ProjectLabel,
    RuntimeView, StoreDescription,
};

/// A row before its view is built.
struct Row {
    project: ProjectLabel,
    installation: Option<(Installation, RuntimeView)>,
}

pub(super) fn overview(
    db: &Connection,
    query: &Overview,
    probe: Option<&mut Probe<'_>>,
) -> Result<OverviewPage, PipelineError> {
    let limit = usize::from(query.limit.get());
    let after = query.after.as_ref().map(|after| {
        let ProjectLabel { name, id } = &after.project;
        (name, *id, after.installation.as_ref())
    });
    let found = projects::overview(db, after, query.limit.get().saturating_add(1))?;
    let more = found.len() > limit;
    let mut labels = Vec::new();
    let mut loaded = Vec::new();
    for (name, id, installation) in found.into_iter().take(limit) {
        labels.push(ProjectLabel { name, id });
        loaded.push(installation.map(|id| resolve::load(db, id)).transpose()?);
    }
    // One look at the backend for the whole page.
    let present: Vec<&Installation> = loaded.iter().flatten().collect();
    let mut observed = runtimes(db, &present, probe)?.into_iter();
    let rows: Vec<Row> = labels
        .into_iter()
        .zip(loaded)
        .map(|(project, installation)| Row {
            project,
            // Only a row with an Installation has a state to take.
            installation: installation
                .and_then(|installation| Some((installation, observed.next()?))),
        })
        .collect();
    let cursor = |row: &Row| OverviewCursor {
        project: row.project.clone(),
        installation: row.installation.as_ref().map(|(it, _)| it.name().clone()),
    };
    let (views, next) = bounded_page(&rows, limit, cursor, |row| {
        let entry = row.installation.as_ref().map(|(installation, runtime)| {
            let summary = views::installation_summary(db, installation)?;
            Ok::<_, PipelineError>(InstallationEntry {
                summary,
                runtime: runtime.clone(),
            })
        });
        Ok(OverviewRow {
            project: row.project.clone(),
            installation: entry.transpose()?,
        })
    })?;
    // `bounded_page` saw only the rows of this page.
    let last = || rows.last().filter(|_| more).map(cursor);
    let next = next.or_else(last);
    Ok(OverviewPage { rows: views, next })
}

/// What the Store is; a fact that cannot be read is left out.
pub(super) fn describe(store: &Store, probe: Option<&mut Probe<'_>>) -> StoreDescription {
    StoreDescription {
        backend: store.info().backend,
        backend_version: probe.and_then(|probe| probe.observation.version(probe.work).ok()),
        free_bytes: store.root().available_bytes().ok(),
    }
}

/// The Projects called so. A Project without the Installation asked for is
/// an answer too: it tells a wrong Installation from a wrong Project.
pub(super) fn find(db: &Connection, query: &Find) -> Result<FoundProjects, PipelineError> {
    let prefix = query.project.as_str().parse().ok();
    let found = projects::called(db, &query.project, prefix.as_ref(), FOUND_MAX + 1)?;
    let more = found.len() > FOUND_MAX;
    let projects = found.into_iter().take(FOUND_MAX).map(|(name, id)| {
        let installations = selected(db, id, query.installation.as_ref())?;
        let installations = installations.iter().map(|installation| FoundInstallation {
            id: installation.id(),
            name: installation.name().clone(),
        });
        Ok::<_, PipelineError>(FoundProject {
            project: ProjectLabel { name, id },
            installations: installations.collect(),
        })
    });
    Ok(FoundProjects {
        projects: projects.collect::<Result<_, _>>()?,
        more,
    })
}

fn selected(
    db: &Connection,
    project: ProjectId,
    selector: Option<&InstallationSelector>,
) -> Result<Vec<Installation>, PipelineError> {
    let Some(selector) = selector else {
        let limit = u16::try_from(FOUND_MAX).unwrap_or(u16::MAX);
        return Ok(installations::page(db, project, None, limit)?);
    };
    match resolve::installation(db, project, selector) {
        Ok(installation) => Ok(vec![installation]),
        // It belongs to another Project of the Store.
        Err(error) if error.code() == ErrorCode::ProjectMismatch => Ok(Vec::new()),
        Err(PipelineError::NotFound(
            Missing::Installation(_) | Missing::InstallationName { .. } | Missing::Prefix { .. },
        )) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}
