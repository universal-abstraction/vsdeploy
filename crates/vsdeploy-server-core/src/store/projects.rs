//! Project registrations. A registration has no change record of its own: the
//! Release published with it announces it.
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension, Row};
use vsdeploy_domain::{
    IdPrefix, InstallationId, InstallationName, ProjectId, ProjectName, ReleaseSequence,
    release::ProjectRegistration,
};

const RECORD: &str = "project";

pub(crate) fn get(
    db: &Connection,
    id: ProjectId,
) -> Result<Option<ProjectRegistration>, StoreError> {
    let row = db
        .query_row(
            "SELECT name, registered_at, newest_sequence FROM projects WHERE id = ?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    row.map(|(name, registered_at, newest_sequence)| {
        Ok(ProjectRegistration::restore(
            id,
            encoding::parse(RECORD, &name)?,
            encoding::from_time(RECORD, registered_at)?,
            ReleaseSequence::new(encoding::from_count(RECORD, newest_sequence)?),
        ))
    })
    .transpose()
}

/// The name of the Project of an object that is stored.
pub(crate) fn name(db: &Connection, id: ProjectId) -> Result<ProjectName, StoreError> {
    get(db, id)?
        .map(|found| found.name().clone())
        .ok_or_else(|| encoding::invalid(RECORD, format!("Project {id} is missing")))
}

fn label(row: &Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((row.get(0)?, row.get(1)?))
}

fn read((name, id): (String, String)) -> Result<(ProjectName, ProjectId), StoreError> {
    Ok((
        encoding::parse(RECORD, &name)?,
        encoding::parse(RECORD, &id)?,
    ))
}

/// The Projects with this name, and those whose ID starts with `prefix`, by
/// name and ID, at most `limit`.
pub(crate) fn called(
    db: &Connection,
    name: &ProjectName,
    prefix: Option<&IdPrefix>,
    limit: usize,
) -> Result<Vec<(ProjectName, ProjectId)>, StoreError> {
    // Without a prefix the range holds no ID.
    let (low, high) = prefix.map_or_default(IdPrefix::bounds);
    let mut statement = db.prepare_cached(
        "SELECT name, id FROM projects WHERE name = ?1 OR id BETWEEN ?2 AND ?3 \
         ORDER BY name, id LIMIT ?4",
    )?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = statement.query_map((name.as_str(), low, high, limit), label)?;
    rows.map(|row| read(row?)).collect()
}

/// A place in the order of [`overview`]: a Project's name and ID, and the
/// name of its Installation, if the row had one.
pub(crate) type Position<'a> = (&'a ProjectName, ProjectId, Option<&'a InstallationName>);

/// The Projects by name and ID, each with its Installations that are not
/// removed by name, or once without any.
pub(crate) fn overview(
    db: &Connection,
    after: Option<Position<'_>>,
    limit: u16,
) -> Result<Vec<(ProjectName, ProjectId, Option<InstallationId>)>, StoreError> {
    let (name, id, installation) = after.map_or_else(Default::default, |(name, id, at)| {
        let at = at.map_or("", InstallationName::as_str);
        (name.as_str(), id.to_string(), at)
    });
    let mut statement = db.prepare_cached(
        "SELECT p.name, p.id, i.id FROM projects p LEFT JOIN installations i \
         ON i.project_id = p.id AND i.state <> 'Removed' \
         WHERE (p.name, p.id, COALESCE(i.name, '')) > (?1, ?2, ?3) \
         ORDER BY p.name, p.id, i.name LIMIT ?4",
    )?;
    let rows = statement.query_map((name, id, installation, i64::from(limit)), |row| {
        Ok((label(row)?, row.get::<_, Option<String>>(2)?))
    })?;
    rows.map(|row| {
        let (project, installation) = row?;
        let (name, id) = read(project)?;
        let installation = encoding::parse_optional(RECORD, installation.as_deref())?;
        Ok((name, id, installation))
    })
    .collect()
}

pub(crate) fn insert(tx: &mut Tx<'_>, project: &ProjectRegistration) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO projects (id, name, registered_at, newest_sequence) VALUES (?1, ?2, ?3, ?4)",
        (
            project.project_id().to_string(),
            project.name().as_str(),
            encoding::time(RECORD, project.registered_at())?,
            encoding::count(RECORD, project.newest_sequence().get())?,
        ),
    )?;
    Ok(())
}

/// Store the newest Release number a registration gave (D35).
pub(crate) fn save_numbering(
    tx: &mut Tx<'_>,
    project: &ProjectRegistration,
) -> Result<(), StoreError> {
    let updated = tx.execute(
        "UPDATE projects SET newest_sequence = ?2 WHERE id = ?1",
        (
            project.project_id().to_string(),
            encoding::count(RECORD, project.newest_sequence().get())?,
        ),
    )?;
    if updated != 1 {
        return Err(encoding::invalid(
            RECORD,
            "the Project to number is missing",
        ));
    }
    Ok(())
}
