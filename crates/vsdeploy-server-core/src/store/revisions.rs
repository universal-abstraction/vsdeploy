//! Revisions with their configuration digests and resource bindings. A
//! Revision is immutable: it is inserted once and deleted by `revision
//! remove` (with its Plans and their Checks) or with its Installation.
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeMap;
use vsdeploy_domain::{
    InstallationId, ProjectId, ReleaseId, RevisionId, RevisionNumber,
    revision::{CopiedFrom, Revision, RevisionRecord},
};
use vsdeploy_protocol::ChangedObject;

const RECORD: &str = "revision";

pub(crate) fn insert(
    tx: &mut Tx<'_>,
    project: ProjectId,
    revision: &Revision,
) -> Result<(), StoreError> {
    let record = revision.to_record();
    let id = record.id.to_string();
    let installation = record.installation_id.to_string();
    tx.execute(
        "INSERT INTO revisions (id, installation_id, release_id, settings, derived_from, \
         created_at, created_by, number, copied_from, copied_number) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        (
            &id,
            &installation,
            record.release_id.to_string(),
            encoding::to_json(RECORD, &record.settings)?,
            record.derived_from.map(|id| id.to_string()),
            encoding::time(RECORD, record.created_at)?,
            record.created_by.to_string(),
            encoding::count(RECORD, record.number.get())?,
            record.copied_from.map(|source| source.revision.to_string()),
            record
                .copied_from
                .map(|source| encoding::count(RECORD, source.number.get()))
                .transpose()?,
        ),
    )?;
    let mut config = tx.prepare_cached(
        "INSERT INTO revision_configs (revision_id, name, digest) VALUES (?1, ?2, ?3)",
    )?;
    for (name, digest) in &record.config {
        config.execute((&id, name.as_str(), digest.to_string()))?;
    }
    drop(config);
    let mut binding = tx.prepare_cached(
        "INSERT INTO revision_bindings (revision_id, installation_id, name, resource_id) \
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (name, resource) in &record.bindings {
        binding.execute((&id, &installation, name.as_str(), resource.to_string()))?;
    }
    drop(binding);
    tx.changed(
        project,
        ChangedObject::Revision {
            installation: record.installation_id,
            revision: record.id,
        },
        record.created_by,
    );
    Ok(())
}

pub(crate) fn get(db: &Connection, id: RevisionId) -> Result<Option<Revision>, StoreError> {
    let row = db
        .query_row(
            "SELECT installation_id, release_id, derived_from, created_at, created_by, settings, \
             number, copied_from, copied_number FROM revisions WHERE id = ?1",
            [id.to_string()],
            Stored::read,
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let record = RevisionRecord {
        id,
        installation_id: encoding::parse(RECORD, &row.installation)?,
        number: number(row.number)?,
        release_id: encoding::parse(RECORD, &row.release)?,
        config: pairs(
            db,
            "SELECT name, digest FROM revision_configs WHERE revision_id = ?1",
            id,
        )?,
        bindings: pairs(
            db,
            "SELECT name, resource_id FROM revision_bindings WHERE revision_id = ?1",
            id,
        )?,
        settings: encoding::from_json(RECORD, &row.settings)?,
        derived_from: encoding::parse_optional(RECORD, row.derived_from.as_deref())?,
        copied_from: row.copied_from()?,
        created_at: encoding::from_time(RECORD, row.created_at)?,
        created_by: encoding::parse(RECORD, &row.created_by)?,
    };
    Revision::restore(record)
        .map(Some)
        .map_err(|error| encoding::invalid(RECORD, error))
}

fn number(stored: i64) -> Result<RevisionNumber, StoreError> {
    encoding::from_count(RECORD, stored).map(RevisionNumber::new)
}

/// One row as read, before it is checked.
struct Stored {
    installation: String,
    release: String,
    derived_from: Option<String>,
    created_at: i64,
    created_by: String,
    settings: String,
    number: i64,
    copied: (Option<String>, Option<i64>),
}
impl Stored {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            installation: row.get(0)?,
            release: row.get(1)?,
            derived_from: row.get(2)?,
            created_at: row.get(3)?,
            created_by: row.get(4)?,
            settings: row.get(5)?,
            number: row.get(6)?,
            copied: (row.get(7)?, row.get(8)?),
        })
    }

    /// The source of a copy: its ID and its number, or neither.
    fn copied_from(&self) -> Result<Option<CopiedFrom>, StoreError> {
        match &self.copied {
            (Some(revision), Some(stored)) => Ok(Some(CopiedFrom {
                revision: encoding::parse(RECORD, revision)?,
                number: number(*stored)?,
            })),
            (None, None) => Ok(None),
            (Some(_), None) | (None, Some(_)) => Err(encoding::invalid(
                RECORD,
                "a copy records its source's ID and number together",
            )),
        }
    }
}

/// The Revision of an Installation with this number (D29, D35).
pub(crate) fn by_number(
    db: &Connection,
    installation: InstallationId,
    number: RevisionNumber,
) -> Result<Option<Revision>, StoreError> {
    let id: Option<String> = db
        .query_row(
            "SELECT id FROM revisions WHERE installation_id = ?1 AND number = ?2",
            (
                installation.to_string(),
                encoding::count(RECORD, number.get())?,
            ),
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => get(db, encoding::parse(RECORD, &id)?),
        None => Ok(None),
    }
}

/// The Revisions of an Installation, newest first (in the order they were
/// stored): at most `limit`, created before `before` when it is given.
pub(crate) fn page(
    db: &Connection,
    installation: InstallationId,
    before: Option<RevisionId>,
    limit: u16,
) -> Result<Vec<Revision>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id FROM revisions WHERE installation_id = ?1 \
         AND (?2 IS NULL OR rowid < (SELECT rowid FROM revisions WHERE id = ?2)) \
         ORDER BY rowid DESC LIMIT ?3",
    )?;
    let ids = statement
        .query_map(
            (
                installation.to_string(),
                before.map(|id| id.to_string()),
                limit,
            ),
            |row| row.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let id: RevisionId = encoding::parse(RECORD, &id)?;
        found.push(
            get(db, id)?.ok_or_else(|| encoding::invalid(RECORD, "a listed Revision vanished"))?,
        );
    }
    Ok(found)
}

/// Delete a Revision that is neither active nor prepared (the caller's rule)
/// with its configuration digests and bindings, its Plans with their ports and
/// networks,
/// the Checks of those Plans and the Checks that name one of them as what ran
/// when they were made (only history: such a Check can no longer let a Plan
/// be promoted, because something else runs now).
pub(crate) fn delete(
    tx: &mut Tx<'_>,
    project: ProjectId,
    installation: InstallationId,
    revision: RevisionId,
    by: vsdeploy_domain::OperationId,
) -> Result<(), StoreError> {
    let id = revision.to_string();
    tx.execute(
        "DELETE FROM checks WHERE plan_id IN (SELECT id FROM plans WHERE revision_id = ?1) \
         OR active_revision = ?1",
        [&id],
    )?;
    tx.execute(
        "DELETE FROM plan_ports WHERE plan_id IN (SELECT id FROM plans WHERE revision_id = ?1)",
        [&id],
    )?;
    tx.execute(
        "DELETE FROM plan_networks WHERE plan_id IN (SELECT id FROM plans WHERE revision_id = ?1)",
        [&id],
    )?;
    tx.execute("DELETE FROM plans WHERE revision_id = ?1", [&id])?;
    tx.execute("DELETE FROM revision_configs WHERE revision_id = ?1", [&id])?;
    tx.execute(
        "DELETE FROM revision_bindings WHERE revision_id = ?1",
        [&id],
    )?;
    let deleted = tx.execute(
        "DELETE FROM revisions WHERE id = ?1 AND installation_id = ?2",
        (&id, installation.to_string()),
    )?;
    if deleted != 1 {
        return Err(encoding::invalid(
            RECORD,
            "the Revision to delete is missing",
        ));
    }
    tx.changed(
        project,
        ChangedObject::Revision {
            installation,
            revision,
        },
        by,
    );
    Ok(())
}

/// The newest Revision of an Installation other than `except`.
pub(crate) fn newest_other(
    db: &Connection,
    installation: InstallationId,
    except: RevisionId,
) -> Result<Option<RevisionId>, StoreError> {
    db.query_row(
        "SELECT id FROM revisions WHERE installation_id = ?1 AND id <> ?2 \
         ORDER BY rowid DESC LIMIT 1",
        (installation.to_string(), except.to_string()),
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|id| encoding::parse(RECORD, &id))
    .transpose()
}

/// Every Revision of an Installation, newest first.
pub(crate) fn of_installation(
    db: &Connection,
    installation: InstallationId,
) -> Result<Vec<Revision>, StoreError> {
    page(db, installation, None, u16::MAX)
}

/// The Installations whose Revisions use a Release, with the Revisions.
pub(crate) fn users(
    db: &Connection,
    release: ReleaseId,
) -> Result<BTreeMap<InstallationId, Vec<RevisionId>>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT installation_id, id FROM revisions WHERE release_id = ?1 \
         ORDER BY installation_id, created_at, id",
    )?;
    let rows = statement.query_map([release.to_string()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut users: BTreeMap<InstallationId, Vec<RevisionId>> = BTreeMap::new();
    for row in rows {
        let (installation, revision) = row?;
        users
            .entry(encoding::parse(RECORD, &installation)?)
            .or_default()
            .push(encoding::parse(RECORD, &revision)?);
    }
    Ok(users)
}

/// Every configuration payload a Revision of the Store references, by
/// Installation: what a backup holds.
pub(crate) fn config_payloads(
    db: &Connection,
) -> Result<Vec<(InstallationId, vsdeploy_domain::Digest)>, StoreError> {
    let mut statement = db.prepare(
        "SELECT DISTINCT r.installation_id, c.digest FROM revision_configs c \
         JOIN revisions r ON r.id = c.revision_id ORDER BY 1, 2",
    )?;
    let rows = statement.query_map((), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (installation, digest) = row?;
        Ok((
            encoding::parse(RECORD, &installation)?,
            encoding::parse(RECORD, &digest)?,
        ))
    })
    .collect()
}

fn pairs<K, V>(db: &Connection, sql: &str, id: RevisionId) -> Result<BTreeMap<K, V>, StoreError>
where
    K: std::str::FromStr + Ord,
    K::Err: std::fmt::Display,
    V: std::str::FromStr,
    V::Err: std::fmt::Display,
{
    let mut statement = db.prepare_cached(sql)?;
    let rows = statement.query_map([id.to_string()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (key, value) = row?;
        Ok((
            encoding::parse(RECORD, &key)?,
            encoding::parse(RECORD, &value)?,
        ))
    })
    .collect()
}
