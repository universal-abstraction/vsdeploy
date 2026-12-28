//! The operation journal. Every write of an operation's state is a change of
//! that operation (docs/contracts/store.md, "Changes").
use super::{
    StoreError, Tx, encoding,
    schema::{RAN, STARTED},
};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row};
use vsdeploy_domain::{
    OperationId, ProjectId, StoreId, Timestamp,
    change::ChangedObject,
    operation::{AccessClass, Operation, OperationKind, OperationRecord, Scope},
};

const RECORD: &str = "operation";
const COLUMNS: &str = "id, project_id, installation_id, kind, access, request_digest, request, \
                       state, cancel, server_version, accepted_at, finished_at";

/// Store a newly accepted operation. A second unfinished operation of the
/// same Installation is refused by the `operations_busy` index (invariant 3).
pub(crate) fn insert(tx: &mut Tx<'_>, operation: &Operation) -> Result<(), StoreError> {
    let scope = operation.scope();
    if scope.store_id() != tx.store_id() {
        return Err(encoding::invalid(RECORD, "scope names another Store"));
    }
    tx.execute(
        &format!("INSERT INTO operations ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"),
        rusqlite::params![
            operation.id().to_string(),
            scope.project_id().map(|id| id.to_string()),
            scope.installation_id().map(|id| id.to_string()),
            encoding::variant(RECORD, &operation.request().info().kind())?,
            encoding::variant(RECORD, &operation.access())?,
            operation.request_digest().to_string(),
            encoding::to_json(RECORD, operation.request())?,
            encoding::to_json(RECORD, operation.state())?,
            cancel_json(operation)?,
            operation.server_version().as_str(),
            encoding::time(RECORD, operation.accepted_at())?,
            operation.finished_at().map(|at| encoding::time(RECORD, at)).transpose()?,
        ],
    )
    .map_err(|error| constraint(error, operation))?;
    register(tx, operation);
    Ok(())
}

/// Write the state of an operation that was unfinished. Refuses one that
/// another process finished meanwhile, so an outcome is never overwritten.
pub(crate) fn save_state(tx: &mut Tx<'_>, operation: &Operation) -> Result<(), StoreError> {
    let updated = tx.execute(
        "UPDATE operations SET state = ?2, cancel = ?3, finished_at = ?4 \
         WHERE id = ?1 AND finished_at IS NULL",
        (
            operation.id().to_string(),
            encoding::to_json(RECORD, operation.state())?,
            cancel_json(operation)?,
            operation
                .finished_at()
                .map(|at| encoding::time(RECORD, at))
                .transpose()?,
        ),
    )?;
    if updated != 1 {
        return Err(StoreError::Finished(operation.id()));
    }
    register(tx, operation);
    Ok(())
}

pub(crate) fn get(
    db: &Connection,
    store: StoreId,
    id: OperationId,
) -> Result<Option<Operation>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM operations WHERE id = ?1"),
        [id.to_string()],
        StoredOperation::read,
    )
    .optional()?
    .map(|stored| stored.restore(store))
    .transpose()
}

/// Operations without an outcome, oldest first.
pub(crate) fn unfinished(db: &Connection, store: StoreId) -> Result<Vec<Operation>, StoreError> {
    let mut statement = db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM operations WHERE finished_at IS NULL ORDER BY accepted_at, id"
    ))?;
    let rows = statement.query_map((), StoredOperation::read)?;
    rows.map(|row| row?.restore(store)).collect()
}

/// The IDs of operations without an outcome.
pub(crate) fn unfinished_ids(
    db: &Connection,
) -> Result<std::collections::BTreeSet<OperationId>, StoreError> {
    let mut statement = db.prepare_cached("SELECT id FROM operations WHERE finished_at IS NULL")?;
    let rows = statement.query_map((), |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse(RECORD, &row?)).collect()
}

/// The operation that keeps an Installation busy, if any.
pub(crate) fn unfinished_of(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
) -> Result<Option<OperationId>, StoreError> {
    db.prepare_cached(
        "SELECT id FROM operations WHERE installation_id = ?1 AND finished_at IS NULL",
    )?
    .query_row([installation.to_string()], |row| row.get::<_, String>(0))
    .optional()?
    .map(|id| encoding::parse(RECORD, &id))
    .transpose()
}

/// Which operations of a Project to read: one Installation's or all, before
/// an operation or from the newest, at most `limit`.
pub(crate) struct Page {
    pub(crate) installation: Option<vsdeploy_domain::InstallationId>,
    pub(crate) before: Option<OperationId>,
    pub(crate) limit: u16,
}

/// Operations of a Project, or of one of its Installations, newest first
/// (in the order they were stored, which two acceptances in the same
/// millisecond cannot blur): at most `limit`, accepted before `before` when it
/// is given.
pub(crate) fn page(
    db: &Connection,
    store: StoreId,
    project: ProjectId,
    page: &Page,
) -> Result<Vec<Operation>, StoreError> {
    let mut statement = db.prepare_cached(&page_query(page.installation.is_some()))?;
    let rows = statement.query_map(
        (
            project.to_string(),
            page.installation.map(|id| id.to_string()),
            page.before.map(|id| id.to_string()),
            page.limit,
        ),
        StoredOperation::read,
    )?;
    rows.map(|row| row?.restore(store)).collect()
}

/// One text for an Installation and one for a whole Project, so that each reads
/// its own index in the order of the rows.
pub(super) fn page_query(of_installation: bool) -> String {
    let of = if of_installation {
        "installation_id = ?2 AND +project_id = ?1"
    } else {
        "project_id = ?1 AND ?2 IS NULL"
    };
    format!(
        "SELECT {COLUMNS} FROM operations WHERE {of} \
         AND (?3 IS NULL OR rowid < (SELECT rowid FROM operations WHERE id = ?3)) \
         ORDER BY rowid DESC LIMIT ?4"
    )
}

/// Whether a Revision of an Installation has run: whether a Promote, start
/// or restart that succeeded (it became ready) names it as its result.
pub(crate) fn has_run(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
    revision: vsdeploy_domain::RevisionId,
) -> Result<bool, StoreError> {
    let ran = db
        .prepare_cached(&has_run_query())?
        .query_row([installation.to_string(), revision.to_string()], |row| {
            row.get(0)
        })?;
    Ok(ran)
}
pub(super) fn has_run_query() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM operations WHERE installation_id = ?1 AND {STARTED} \
         AND {RAN} = ?2)"
    )
}

/// The Revisions that ran on an Installation, the one that ran last first,
/// each once: the results of its successful Promotes, starts and restarts. An
/// Installation runs one operation at a time, so the order they were stored in
/// is the order they ran in, also when the host's clock was set back.
pub(crate) fn runs(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
) -> Result<Vec<vsdeploy_domain::RevisionId>, StoreError> {
    let mut statement = db.prepare_cached(&runs_query())?;
    let rows = statement.query_map([installation.to_string()], |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse(RECORD, &row?)).collect()
}

pub(super) fn runs_query() -> String {
    format!(
        "SELECT {RAN} FROM operations WHERE installation_id = ?1 AND {STARTED} \
         AND {RAN} IS NOT NULL GROUP BY 1 ORDER BY max(rowid) DESC"
    )
}

/// When an operation finished, if it has.
pub(crate) fn finished_at(
    db: &Connection,
    id: OperationId,
) -> Result<Option<Timestamp>, StoreError> {
    let finished: Option<Option<i64>> = db
        .prepare_cached("SELECT finished_at FROM operations WHERE id = ?1")?
        .query_row([id.to_string()], |row| row.get(0))
        .optional()?;
    finished
        .flatten()
        .map(|millis| encoding::from_time(RECORD, millis))
        .transpose()
}

/// When the Installation last started or stopped: the end of its newest
/// Promote, start, restart or stop that succeeded, and whether it started.
/// Ordered as [`runs`].
pub(crate) fn last_run_change(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
) -> Result<Option<(Timestamp, bool)>, StoreError> {
    use vsdeploy_domain::operation::OperationState;
    let mut statement = db.prepare_cached(
        "SELECT kind, state, finished_at FROM operations WHERE installation_id = ?1 \
         AND finished_at IS NOT NULL AND kind IN ('Promote', 'Start', 'Restart', 'Stop') \
         ORDER BY rowid DESC",
    )?;
    let rows = statement.query_map([installation.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (kind, state, finished) = row?;
        let kind: OperationKind = encoding::from_variant(RECORD, &kind)?;
        let Some(started) = kind.run_change() else {
            continue;
        };
        if let OperationState::Succeeded { .. } = encoding::from_json(RECORD, &state)? {
            return Ok(Some((encoding::from_time(RECORD, finished)?, started)));
        }
    }
    Ok(None)
}

fn cancel_json(operation: &Operation) -> Result<Option<String>, StoreError> {
    operation
        .cancel_request()
        .map(|cancel| encoding::to_json(RECORD, &cancel))
        .transpose()
}

fn register(tx: &mut Tx<'_>, operation: &Operation) {
    tx.changed(
        operation.scope().project_id(),
        ChangedObject::Operation(operation.id()),
        operation.id(),
    );
}

fn constraint(error: rusqlite::Error, operation: &Operation) -> StoreError {
    let code = match error.sqlite_error() {
        Some(failure) if failure.code == ErrorCode::ConstraintViolation => failure.extended_code,
        Some(_) | None => return StoreError::Database(error),
    };
    match (code, operation.scope().installation_id()) {
        (rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY, _) => {
            StoreError::OperationExists(operation.id())
        }
        (rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE, Some(installation)) => {
            StoreError::Busy(installation)
        }
        (_, Some(_) | None) => StoreError::Database(error),
    }
}

/// One row as read, before it is checked.
struct StoredOperation {
    id: String,
    project: Option<String>,
    installation: Option<String>,
    kind: String,
    access: String,
    request_digest: String,
    request: String,
    state: String,
    cancel: Option<String>,
    server_version: String,
    accepted_at: i64,
    finished_at: Option<i64>,
}
impl StoredOperation {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            project: row.get(1)?,
            installation: row.get(2)?,
            kind: row.get(3)?,
            access: row.get(4)?,
            request_digest: row.get(5)?,
            request: row.get(6)?,
            state: row.get(7)?,
            cancel: row.get(8)?,
            server_version: row.get(9)?,
            accepted_at: row.get(10)?,
            finished_at: row.get(11)?,
        })
    }

    fn restore(self, store: StoreId) -> Result<Operation, StoreError> {
        let project: Option<ProjectId> = encoding::parse_optional(RECORD, self.project.as_deref())?;
        let scope = match (
            project,
            encoding::parse_optional(RECORD, self.installation.as_deref())?,
        ) {
            (None, None) => Scope::store(store),
            (Some(project), None) => Scope::project(store, project),
            (Some(project), Some(installation)) => {
                Scope::installation(store, project, installation)
            }
            (None, Some(_)) => {
                return Err(encoding::invalid(
                    RECORD,
                    "an Installation without a Project",
                ));
            }
        };
        let record = OperationRecord {
            id: encoding::parse(RECORD, &self.id)?,
            request_digest: encoding::parse(RECORD, &self.request_digest)?,
            request: encoding::from_json(RECORD, &self.request)?,
            scope,
            access: encoding::from_variant::<AccessClass>(RECORD, &self.access)?,
            state: encoding::from_json(RECORD, &self.state)?,
            cancel: self
                .cancel
                .as_deref()
                .map(|cancel| encoding::from_json(RECORD, cancel))
                .transpose()?,
            server_version: encoding::parse(RECORD, &self.server_version)?,
            accepted_at: encoding::from_time(RECORD, self.accepted_at)?,
            finished_at: encoding::from_optional_time(RECORD, self.finished_at)?,
        };
        let kind: OperationKind = encoding::from_variant(RECORD, &self.kind)?;
        if kind != record.request.info().kind() {
            return Err(encoding::invalid(RECORD, "kind does not match the request"));
        }
        Operation::restore(record).map_err(|error| encoding::invalid(RECORD, error))
    }
}
