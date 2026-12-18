//! The Store's images by content (D22): one native image per content, which
//! Releases reference through `release_artifacts`, and the build keys that
//! produced each content (D24).
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{Digest, OperationId, release::ArtifactIdentity};

const RECORD: &str = "image";

/// The recorded image of `content`.
pub(crate) fn get(db: &Connection, content: Digest) -> Result<Option<Digest>, StoreError> {
    db.query_row(
        "SELECT image FROM images WHERE content = ?1",
        [content.to_string()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|image| encoding::parse(RECORD, &image))
    .transpose()
}

/// Record `identity`, made by operation `by`, as the image of its content,
/// replacing an earlier one.
pub(crate) fn put(
    tx: &mut Tx<'_>,
    identity: ArtifactIdentity,
    by: OperationId,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO images (content, image, created_by) VALUES (?1, ?2, ?3) \
         ON CONFLICT (content) DO UPDATE SET image = excluded.image, \
         created_by = excluded.created_by",
        (
            identity.content().to_string(),
            identity.image_digest().to_string(),
            by.to_string(),
        ),
    )?;
    Ok(())
}

/// The operation that made the recorded image of `content`.
pub(crate) fn made_by(db: &Connection, content: Digest) -> Result<Option<OperationId>, StoreError> {
    db.query_row(
        "SELECT created_by FROM images WHERE content = ?1",
        [content.to_string()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|by| encoding::parse(RECORD, &by))
    .transpose()
}

/// Record that a build with `key` produced `content`, replacing an earlier
/// content of the same key. The content must be recorded.
pub(crate) fn put_build(tx: &mut Tx<'_>, key: Digest, content: Digest) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO builds (key, content) VALUES (?1, ?2) \
         ON CONFLICT (key) DO UPDATE SET content = excluded.content",
        (key.to_string(), content.to_string()),
    )?;
    Ok(())
}

/// Every recorded build key with the identity of its image.
pub(crate) fn builds(db: &Connection) -> Result<BTreeMap<Digest, ArtifactIdentity>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT b.key, i.image, i.content FROM builds b JOIN images i ON i.content = b.content",
    )?;
    let rows = statement.query_map((), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (key, image, content) = row?;
        let identity = ArtifactIdentity::new(
            encoding::parse(RECORD, &image)?,
            encoding::parse(RECORD, &content)?,
        );
        Ok((encoding::parse(RECORD, &key)?, identity))
    })
    .collect()
}

/// Delete the images no Release references, with their build keys; answers
/// how many images went.
pub(crate) fn delete_unreferenced(tx: &mut Tx<'_>) -> Result<usize, StoreError> {
    Ok(tx.execute(
        "DELETE FROM images WHERE content NOT IN (SELECT content FROM release_artifacts)",
        (),
    )?)
}

/// Every recorded image ID.
pub(crate) fn all(db: &Connection) -> Result<BTreeSet<Digest>, StoreError> {
    let mut statement = db.prepare_cached("SELECT image FROM images")?;
    let rows = statement.query_map((), |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse(RECORD, &row?)).collect()
}
