//! Project registrations. A registration has no change record of its own: the
//! Release published with it announces it.
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension};
use vsdeploy_domain::{ProjectId, ReleaseSequence, release::ProjectRegistration};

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
