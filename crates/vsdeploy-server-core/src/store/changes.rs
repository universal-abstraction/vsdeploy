//! The change sequence clients poll (`Changes { project, since, limit }`).
//! Rows are appended only by [`super::Tx::commit`].
use super::{StoreError, encoding};
use rusqlite::Connection;
use vsdeploy_domain::{OperationId, ProjectId, change::ChangedObject};

const RECORD: &str = "change";

/// One change: the object, the operation that made it and its place in the
/// sequence, which counts from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) position: u64,
    pub(crate) object: ChangedObject,
    pub(crate) operation: OperationId,
}

/// At most `limit` changes of one Project after `since`, oldest first.
pub(crate) fn page(
    db: &Connection,
    project: ProjectId,
    since: u64,
    limit: u16,
) -> Result<Vec<Change>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT cursor, object, operation_id FROM changes \
         WHERE project_id = ?1 AND cursor > ?2 ORDER BY cursor LIMIT ?3",
    )?;
    let rows = statement.query_map(
        (
            project.to_string(),
            encoding::count(RECORD, since)?,
            i64::from(limit),
        ),
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    rows.map(|row| {
        let (cursor, object, operation) = row?;
        Ok(Change {
            position: encoding::from_count(RECORD, cursor)?,
            object: encoding::from_json(RECORD, &object)?,
            operation: encoding::parse(RECORD, &operation)?,
        })
    })
    .collect()
}
