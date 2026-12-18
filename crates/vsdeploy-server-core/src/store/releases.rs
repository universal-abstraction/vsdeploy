//! Releases and their artifact identities. A Release keeps the exact manifest
//! bytes and is parsed again by the one manifest parser on load (S3).
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension, Row};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    Digest, LogicalName, ProjectId, ReleaseId, ReleaseSequence,
    manifest::ProjectManifest,
    release::{ArtifactIdentity, Release, ReleaseRecord, SourceProvenance},
};
use vsdeploy_protocol::ChangedObject;

const RECORD: &str = "release";
const COLUMNS: &str = "id, project_id, sequence, source_kind, git_commit, package, manifest, \
                       created_at, created_by";

/// The source archives of every Release of the Store.
pub(crate) fn packages(db: &Connection) -> Result<BTreeSet<Digest>, StoreError> {
    let mut statement = db.prepare_cached("SELECT DISTINCT package FROM releases")?;
    let rows = statement.query_map((), |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse(RECORD, &row?)).collect()
}

pub(crate) fn insert(tx: &mut Tx<'_>, release: &Release) -> Result<(), StoreError> {
    let (source_kind, git_commit) = match release.source() {
        SourceProvenance::Directory => ("directory", None),
        SourceProvenance::Git { commit } => ("git", Some(commit.as_str())),
    };
    tx.execute(
        &format!("INSERT INTO releases ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"),
        rusqlite::params![
            release.id().to_string(),
            release.project_id().to_string(),
            encoding::count(RECORD, release.sequence().get())?,
            source_kind,
            git_commit,
            release.package().to_string(),
            release.definition().manifest_bytes(),
            encoding::time(RECORD, release.created_at())?,
            release.created_by().to_string(),
        ],
    )?;
    let mut artifact = tx.prepare_cached(
        "INSERT INTO release_artifacts (release_id, name, content) VALUES (?1, ?2, ?3)",
    )?;
    for (name, identity) in release.artifacts() {
        artifact.execute((
            release.id().to_string(),
            name.as_str(),
            identity.content().to_string(),
        ))?;
    }
    drop(artifact);
    register(tx, release);
    Ok(())
}

/// Delete a Release with its artifact rows; the foreign keys of later steps
/// refuse one that is still referenced. Its images stay recorded until
/// [`super::images::delete_unreferenced`].
pub(crate) fn delete(
    tx: &mut Tx<'_>,
    release: &Release,
    by: vsdeploy_domain::OperationId,
) -> Result<(), StoreError> {
    let deleted = tx.execute(
        "DELETE FROM releases WHERE id = ?1",
        [release.id().to_string()],
    )?;
    if deleted != 1 {
        return Err(encoding::invalid(
            RECORD,
            "the Release to delete is missing",
        ));
    }
    tx.changed(
        release.project_id(),
        ChangedObject::Release(release.id()),
        by,
    );
    Ok(())
}

pub(crate) fn get(db: &Connection, id: ReleaseId) -> Result<Option<Release>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM releases WHERE id = ?1"),
        [id.to_string()],
        StoredRelease::read,
    )
    .optional()?
    .map(|stored| stored.restore(db))
    .transpose()
}

/// The Release of a Project with this number (D35).
pub(crate) fn by_sequence(
    db: &Connection,
    project: ProjectId,
    sequence: ReleaseSequence,
) -> Result<Option<Release>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM releases WHERE project_id = ?1 AND sequence = ?2"),
        (
            project.to_string(),
            encoding::count(RECORD, sequence.get())?,
        ),
        StoredRelease::read,
    )
    .optional()?
    .map(|stored| stored.restore(db))
    .transpose()
}

/// The newest Release of a Project.
pub(crate) fn newest(db: &Connection, project: ProjectId) -> Result<Option<Release>, StoreError> {
    Ok(page(db, project, None, 1)?.pop())
}

/// Releases of a Project, newest first, published before `before` if given.
pub(crate) fn page(
    db: &Connection,
    project: ProjectId,
    before: Option<ReleaseSequence>,
    limit: u16,
) -> Result<Vec<Release>, StoreError> {
    let before = before.map_or(Ok(i64::MAX), |before| encoding::count(RECORD, before.get()))?;
    let mut statement = db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM releases WHERE project_id = ?1 AND sequence < ?2 \
         ORDER BY sequence DESC LIMIT ?3"
    ))?;
    let rows = statement.query_map(
        (project.to_string(), before, i64::from(limit)),
        StoredRelease::read,
    )?;
    rows.map(|row| row?.restore(db)).collect()
}

fn register(tx: &mut Tx<'_>, release: &Release) {
    tx.changed(
        release.project_id(),
        ChangedObject::Release(release.id()),
        release.created_by(),
    );
}

fn artifacts(
    db: &Connection,
    release: &str,
) -> Result<BTreeMap<LogicalName, ArtifactIdentity>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT a.name, i.image, a.content FROM release_artifacts a \
         JOIN images i ON i.content = a.content WHERE a.release_id = ?1",
    )?;
    let rows = statement.query_map([release], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (name, image, content) = row?;
        Ok((
            encoding::parse(RECORD, &name)?,
            ArtifactIdentity::new(
                encoding::parse(RECORD, &image)?,
                encoding::parse(RECORD, &content)?,
            ),
        ))
    })
    .collect()
}

struct StoredRelease {
    id: String,
    project: String,
    sequence: i64,
    source_kind: String,
    git_commit: Option<String>,
    package: String,
    manifest: Vec<u8>,
    created_at: i64,
    created_by: String,
}
impl StoredRelease {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            project: row.get(1)?,
            sequence: row.get(2)?,
            source_kind: row.get(3)?,
            git_commit: row.get(4)?,
            package: row.get(5)?,
            manifest: row.get(6)?,
            created_at: row.get(7)?,
            created_by: row.get(8)?,
        })
    }

    fn source(&self) -> Result<SourceProvenance, StoreError> {
        match (self.source_kind.as_str(), &self.git_commit) {
            ("directory", None) => Ok(SourceProvenance::Directory),
            ("git", Some(commit)) => Ok(SourceProvenance::Git {
                commit: encoding::parse(RECORD, commit)?,
            }),
            _ => Err(encoding::invalid(RECORD, "invalid source provenance")),
        }
    }

    fn restore(self, db: &Connection) -> Result<Release, StoreError> {
        let definition = ProjectManifest::parse(&self.manifest)
            .and_then(ProjectManifest::into_definition)
            .map_err(|error| encoding::invalid(RECORD, error))?;
        let record = ReleaseRecord {
            id: encoding::parse(RECORD, &self.id)?,
            project_id: encoding::parse(RECORD, &self.project)?,
            sequence: ReleaseSequence::new(encoding::from_count(RECORD, self.sequence)?),
            source: self.source()?,
            package: encoding::parse(RECORD, &self.package)?,
            definition,
            artifacts: artifacts(db, &self.id)?,
            created_at: encoding::from_time(RECORD, self.created_at)?,
            created_by: encoding::parse(RECORD, &self.created_by)?,
        };
        Release::restore(record).map_err(|error| encoding::invalid(RECORD, error))
    }
}

/// Record that operation `by` started (promoted, started or restarted) a
/// Revision of `release` at `at`, replacing an earlier start.
pub(crate) fn record_start(
    tx: &mut Tx<'_>,
    release: &Release,
    at: vsdeploy_domain::Timestamp,
    by: vsdeploy_domain::OperationId,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO release_starts (release_id, started_at, started_by) VALUES (?1, ?2, ?3) \
         ON CONFLICT (release_id) DO UPDATE SET started_at = excluded.started_at, \
         started_by = excluded.started_by",
        (
            release.id().to_string(),
            encoding::time(RECORD, at)?,
            by.to_string(),
        ),
    )?;
    tx.changed(
        release.project_id(),
        ChangedObject::Release(release.id()),
        by,
    );
    Ok(())
}

/// When a Revision of `release` last started, if one ever did.
pub(crate) fn last_start(
    db: &Connection,
    release: ReleaseId,
) -> Result<Option<vsdeploy_domain::Timestamp>, StoreError> {
    db.query_row(
        "SELECT started_at FROM release_starts WHERE release_id = ?1",
        [release.to_string()],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(|at| encoding::from_time(RECORD, at))
    .transpose()
}
