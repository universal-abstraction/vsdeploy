//! Checks of Plans. A Check is immutable and deleted only with its
//! Installation; its operation's change row announces it (S4).
use super::{StoreError, Tx, encoding};
use rusqlite::Connection;
use vsdeploy_domain::{
    OperationId, PlanId,
    check::{Check, CheckRecord, CheckRun},
    id::CheckId,
    installation::Selection,
};

const RECORD: &str = "check";
const RUN: &str = "check run";

pub(crate) fn insert(tx: &mut Tx<'_>, check: &Check) -> Result<(), StoreError> {
    let record = check.to_record();
    let active = record.active_at_check;
    tx.execute(
        "INSERT INTO checks (id, installation_id, plan_id, active_revision, active_plan, \
         data_transition, result, checked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            record.id.to_string(),
            record.installation_id.to_string(),
            record.plan_id.to_string(),
            active.map(|s| s.revision().to_string()),
            active.map(|s| s.plan().to_string()),
            encoding::variant(RECORD, &record.data_transition)?,
            encoding::to_json(RECORD, &record.result)?,
            encoding::time(RECORD, record.checked_at)?,
        ),
    )?;
    Ok(())
}

/// Every Check of `plan` in the order they were recorded.
pub(crate) fn of_plan(db: &Connection, plan: PlanId) -> Result<Vec<Check>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id, installation_id, active_revision, active_plan, data_transition, result, \
         checked_at FROM checks WHERE plan_id = ?1 ORDER BY rowid",
    )?;
    let rows = statement.query_map([plan.to_string()], |row| {
        Ok((
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            (
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ),
            (row.get::<_, String>(4)?, row.get::<_, String>(5)?),
            row.get::<_, i64>(6)?,
        ))
    })?;
    rows.map(|row| {
        let ((id, installation), (revision, active_plan), (transition, result), at) = row?;
        let active_at_check = match (revision, active_plan) {
            (Some(revision), Some(active)) => Some(Selection::new(
                encoding::parse(RECORD, &revision)?,
                encoding::parse(RECORD, &active)?,
            )),
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => {
                return Err(encoding::invalid(RECORD, "half an active selection"));
            }
        };
        Ok(Check::restore(CheckRecord {
            id: CheckId::from_operation(encoding::parse(RECORD, &id)?),
            installation_id: encoding::parse(RECORD, &installation)?,
            plan_id: plan,
            active_at_check,
            data_transition: encoding::from_variant(RECORD, &transition)?,
            result: encoding::from_json(RECORD, &result)?,
            checked_at: encoding::from_time(RECORD, at)?,
        }))
    })
    .collect()
}

/// Record the run at `position` (from 1) of a Check operation that still
/// runs (D40); writing the same run again changes nothing.
pub(crate) fn record_run(
    tx: &mut Tx<'_>,
    operation: OperationId,
    position: u16,
    run: &CheckRun,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR REPLACE INTO check_runs (operation_id, position, run) VALUES (?1, ?2, ?3)",
        (
            operation.to_string(),
            i64::from(position),
            encoding::to_json(RUN, run)?,
        ),
    )?;
    Ok(())
}

/// The runs a Check operation recorded so far, in their order; none once
/// its Check is recorded, which holds them.
pub(crate) fn runs_of(
    db: &Connection,
    operation: OperationId,
) -> Result<Vec<CheckRun>, StoreError> {
    let mut statement =
        db.prepare_cached("SELECT run FROM check_runs WHERE operation_id = ?1 ORDER BY position")?;
    let rows = statement.query_map([operation.to_string()], |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::from_json(RUN, &row?)).collect()
}

/// Drop the runs of an operation whose Check now holds them.
pub(crate) fn forget_runs(tx: &mut Tx<'_>, operation: OperationId) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM check_runs WHERE operation_id = ?1",
        [operation.to_string()],
    )?;
    Ok(())
}
