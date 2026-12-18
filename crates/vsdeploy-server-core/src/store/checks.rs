//! Checks of Plans. A Check is immutable and deleted only with its
//! Installation; its operation's change row announces it (S4).
use super::{StoreError, Tx, encoding};
use rusqlite::Connection;
use vsdeploy_domain::{
    PlanId,
    check::{Check, CheckRecord},
    id::CheckId,
    installation::Selection,
};

const RECORD: &str = "check";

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

/// Every Check of `plan`, oldest first.
pub(crate) fn of_plan(db: &Connection, plan: PlanId) -> Result<Vec<Check>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id, installation_id, active_revision, active_plan, data_transition, result, \
         checked_at FROM checks WHERE plan_id = ?1 ORDER BY checked_at, id",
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
