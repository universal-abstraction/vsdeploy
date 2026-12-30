//! The operation journal. Every write of an operation's state is a change of
//! that operation (docs/contracts/store.md, "Changes").
use super::{
    StoreError, Tx, encoding,
    schema::{FAILED_PROMOTE, PREPARE, PREPARED, RAN, REMOVAL, REMOVED, STARTED},
};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row};
use vsdeploy_domain::{
    OperationId, ProjectId, StoreId, Timestamp,
    change::ChangedObject,
    operation::{
        AccessClass, Operation, OperationKind, OperationRecord, OperationResult, OperationState,
        Scope, StepOf,
    },
    symptom::Trouble,
};

const RECORD: &str = "operation";
const COLUMNS: &str = "id, project_id, installation_id, kind, access, request_digest, request, \
                       state, cancel, server_version, accepted_at, finished_at, \
                       chain, chain_first, notices";

/// Store a newly accepted operation. A second unfinished operation of the
/// same Installation is refused by the `operations_busy` index (invariant 3).
pub(crate) fn insert(tx: &mut Tx<'_>, operation: &Operation) -> Result<(), StoreError> {
    let scope = operation.scope();
    if scope.store_id() != tx.store_id() {
        return Err(encoding::invalid(RECORD, "scope names another Store"));
    }
    tx.execute(
        &format!("INSERT INTO operations ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"),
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
            operation.step_of().map(|step| encoding::variant(RECORD, &step.chain)).transpose()?,
            operation.step_of().map(|step| step.first.to_string()),
            notices_json(operation)?,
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
        "UPDATE operations SET state = ?2, cancel = ?3, finished_at = ?4, notices = ?5 \
         WHERE id = ?1 AND finished_at IS NULL",
        (
            operation.id().to_string(),
            encoding::to_json(RECORD, operation.state())?,
            cancel_json(operation)?,
            operation
                .finished_at()
                .map(|at| encoding::time(RECORD, at))
                .transpose()?,
            notices_json(operation)?,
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
    /// Every step of a command by itself.
    pub(crate) steps: bool,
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
    let mut statement = db.prepare_cached(&page_query(page.installation.is_some(), page.steps))?;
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
/// its own index in the order of the rows. A command of several operations is
/// the row of its newest one, unless every step is asked for. The place to go
/// on from is that row and stays there when the command gets another step.
pub(super) fn page_query(of_installation: bool, steps: bool) -> String {
    let of = if of_installation {
        "installation_id = ?2 AND +project_id = ?1"
    } else {
        "project_id = ?1 AND ?2 IS NULL"
    };
    let newest = if steps {
        ""
    } else {
        "AND NOT EXISTS (SELECT 1 FROM operations AS newer \
         WHERE newer.chain_first = operations.chain_first \
         AND newer.rowid > operations.rowid \
         AND newer.project_id IS operations.project_id \
         AND newer.installation_id IS operations.installation_id)"
    };
    format!(
        "SELECT {COLUMNS} FROM operations WHERE {of} {newest} \
         AND (?3 IS NULL OR rowid < (SELECT rowid FROM operations WHERE id = ?3)) \
         ORDER BY rowid DESC LIMIT ?4"
    )
}

/// The operations of the command `operation` is a step of, the first one
/// first; none when it is a command by itself. What another client says is a
/// step of the same command but acts elsewhere does not count.
pub(crate) fn steps(db: &Connection, operation: &Operation) -> Result<Vec<Operation>, StoreError> {
    let Some(step) = operation.step_of() else {
        return Ok(Vec::new());
    };
    let scope = operation.scope();
    let mut statement = db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM operations WHERE chain_first = ?1 \
         AND project_id IS ?2 AND installation_id IS ?3 ORDER BY rowid"
    ))?;
    let of = (
        step.first.to_string(),
        scope.project_id().map(|id| id.to_string()),
        scope.installation_id().map(|id| id.to_string()),
    );
    let rows = statement.query_map(of, StoredOperation::read)?;
    rows.map(|row| row?.restore(scope.store_id())).collect()
}

/// What the operation that removed a Revision or Release, by its ID, recorded
/// of it.
pub(crate) fn removed(
    db: &Connection,
    id: &impl std::fmt::Display,
) -> Result<Option<OperationResult>, StoreError> {
    let state: Option<String> = db
        .prepare_cached(&removed_query())?
        .query_row([id.to_string()], |row| row.get(0))
        .optional()?;
    let state = state.map(|state| encoding::from_json(RECORD, &state));
    Ok(match state.transpose()? {
        Some(OperationState::Succeeded { result }) => Some(result),
        Some(
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. },
        )
        | None => None,
    })
}
/// The Revision a Prepare made a Plan of, also of a Plan that was removed
/// with its Revision since.
pub(crate) fn prepared_revision(
    db: &Connection,
    plan: vsdeploy_domain::PlanId,
) -> Result<Option<vsdeploy_domain::RevisionId>, StoreError> {
    use vsdeploy_domain::operation::OperationRequest;
    let request: Option<String> = db
        .prepare_cached(&prepared_query())?
        .query_row([plan.to_string()], |row| row.get(0))
        .optional()?;
    let request = request.map(|request| encoding::from_json(RECORD, &request));
    Ok(match request.transpose()? {
        Some(OperationRequest::Prepare(prepare)) => Some(prepare.revision),
        Some(_) | None => None,
    })
}
pub(super) fn prepared_query() -> String {
    format!("SELECT request FROM operations WHERE {PREPARE} AND {PREPARED} = ?1")
}

pub(super) fn removed_query() -> String {
    format!("SELECT state FROM operations WHERE {REMOVAL} AND {REMOVED} = ?1")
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

/// What went wrong in the newest failed Promote of each Revision, unless it
/// ran since.
pub(crate) fn troubles(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
) -> Result<std::collections::BTreeMap<vsdeploy_domain::RevisionId, Trouble>, StoreError> {
    use vsdeploy_domain::operation::{OperationRequest, OperationState};
    let mut statement = db.prepare_cached(&troubles_query())?;
    let rows = statement.query_map([installation.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut ran_since = db.prepare_cached(&ran_since_query())?;
    let mut troubles = std::collections::BTreeMap::new();
    for row in rows {
        let (request, state, position) = row?;
        let OperationState::Failed { symptoms, .. } = encoding::from_json(RECORD, &state)? else {
            continue;
        };
        if let Some(symptom) = symptoms.first()
            && let OperationRequest::Promote(promote) = encoding::from_json(RECORD, &request)?
            && let Some(plan) = super::plans::get(db, promote.plan)?
        {
            let revision = plan.revision_id();
            let of = (installation.to_string(), revision.to_string(), position);
            if ran_since.query_row(of, |row| row.get(0))? {
                troubles.remove(&revision);
            } else {
                troubles.insert(revision, symptom.trouble);
            }
        }
    }
    Ok(troubles)
}
/// Whether a Promote that ended in `phase` had switched versions.
fn after_the_switch(phase: vsdeploy_domain::operation::Phase) -> bool {
    use vsdeploy_domain::operation::{Phase, PromotePhase};
    match phase {
        Phase::Promote(phase) => phase != PromotePhase::StoppingApplication,
        // All of its own phases are done.
        Phase::Recording => true,
        Phase::Publish(_)
        | Phase::Prepare(_)
        | Phase::Check(_)
        | Phase::Control(_)
        | Phase::Removal(_)
        | Phase::Run(_) => false,
    }
}

/// The Revisions a Promote switched to and did not bring up: it failed or was
/// interrupted once it had stopped what ran before.
pub(crate) fn switched(
    db: &Connection,
    installation: vsdeploy_domain::InstallationId,
) -> Result<std::collections::BTreeSet<vsdeploy_domain::RevisionId>, StoreError> {
    use vsdeploy_domain::operation::OperationRequest;
    let mut statement = db.prepare_cached(&switched_query())?;
    let rows = statement.query_map([installation.to_string()], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut switched = std::collections::BTreeSet::new();
    for row in rows {
        let (request, state) = row?;
        let phase = match encoding::from_json(RECORD, &state)? {
            OperationState::Failed { phase, .. }
            | OperationState::Interrupted { phase }
            | OperationState::Unknown { phase, .. } => phase,
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Succeeded { .. } => None,
        };
        if phase.is_some_and(after_the_switch)
            && let OperationRequest::Promote(promote) = encoding::from_json(RECORD, &request)?
            && let Some(plan) = super::plans::get(db, promote.plan)?
        {
            switched.insert(plan.revision_id());
        }
    }
    Ok(switched)
}
/// Every Promote that did not succeed: one that was interrupted is in no index
/// of its own, and an Installation has few.
pub(super) fn switched_query() -> String {
    "SELECT request, state FROM operations \
     WHERE installation_id = ?1 AND kind = 'Promote' AND finished_at IS NOT NULL \
     AND json_extract(state, '$.Succeeded') IS NULL"
        .to_owned()
}

pub(super) fn troubles_query() -> String {
    format!(
        "SELECT request, state, rowid FROM operations \
         WHERE installation_id = ?1 AND {FAILED_PROMOTE} ORDER BY rowid"
    )
}

pub(super) fn ran_since_query() -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM operations WHERE installation_id = ?1 AND {STARTED} \
         AND {RAN} = ?2 AND rowid > ?3)"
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

fn notices_json(operation: &Operation) -> Result<Option<String>, StoreError> {
    let notices = operation.notices();
    (!notices.is_empty())
        .then(|| encoding::to_json(RECORD, &notices))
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
    chain: Option<String>,
    chain_first: Option<String>,
    notices: Option<String>,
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
            chain: row.get(12)?,
            chain_first: row.get(13)?,
            notices: row.get(14)?,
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
        let step_of = match (self.chain.as_deref(), self.chain_first.as_deref()) {
            (Some(chain), Some(first)) => Some(StepOf {
                chain: encoding::from_variant(RECORD, chain)?,
                first: encoding::parse(RECORD, first)?,
            }),
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => {
                return Err(encoding::invalid(RECORD, "half of a command"));
            }
        };
        let record = OperationRecord {
            step_of,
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
            notices: self
                .notices
                .as_deref()
                .map(|notices| encoding::from_json(RECORD, notices))
                .transpose()?
                .unwrap_or_default(),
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
