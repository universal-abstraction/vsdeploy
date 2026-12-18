//! The change sequence clients poll (`Changes { project, since, limit }`).
//! Rows are appended only by [`super::Tx::commit`].
use super::{StoreError, encoding};
use rusqlite::Connection;
use vsdeploy_domain::ProjectId;
use vsdeploy_protocol::{ChangeCursor, ChangePage, ChangeRecord, PageLimit};

const RECORD: &str = "change";

/// Changes of one Project after `since`, oldest first; `next` is the cursor of
/// the last record, or `since` when there is none.
pub(crate) fn page(
    db: &Connection,
    project: ProjectId,
    since: ChangeCursor,
    limit: PageLimit,
) -> Result<ChangePage, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT cursor, object, operation_id FROM changes \
         WHERE project_id = ?1 AND cursor > ?2 ORDER BY cursor LIMIT ?3",
    )?;
    let rows = statement.query_map(
        (
            project.to_string(),
            encoding::count(RECORD, since.get())?,
            i64::from(limit.get()),
        ),
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let records = rows
        .map(|row| {
            let (cursor, object, operation) = row?;
            Ok(ChangeRecord {
                cursor: ChangeCursor::new(encoding::from_count(RECORD, cursor)?),
                object: encoding::from_json(RECORD, &object)?,
                operation: encoding::parse(RECORD, &operation)?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    let next = records.last().map_or(since, |record| record.cursor);
    Ok(ChangePage { records, next })
}
