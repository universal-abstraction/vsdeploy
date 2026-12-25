//! IDs by prefix within their scope (D27a). A prefix is a range of the
//! primary key or of the `(installation_id, id)` key: its digits padded with
//! `0` and with `f`, in the lowercase hyphenated form every ID is stored in.
use super::{StoreError, encoding};
use rusqlite::{Connection, types::Value};
use std::str::FromStr;
use vsdeploy_domain::{
    IdPrefix, InstallationId, InstallationName, OperationId, PlanId, ProjectId, ReleaseId,
    RevisionId, Timestamp,
};

const RECORD: &str = "prefix match";

/// One ID that starts with the prefix, with what tells it apart from others.
#[derive(Debug)]
pub(crate) struct Match<T> {
    pub(crate) id: T,
    pub(crate) created_at: Option<Timestamp>,
    pub(crate) name: Option<InstallationName>,
}

/// Where a table keeps the columns a match reports.
struct Table {
    name: &'static str,
    created_at: Option<&'static str>,
    label: Option<&'static str>,
}

const RELEASES: Table = Table {
    name: "releases",
    created_at: Some("created_at"),
    label: None,
};
const INSTALLATIONS: Table = Table {
    name: "installations",
    created_at: None,
    label: Some("name"),
};
const REVISIONS: Table = Table {
    name: "revisions",
    created_at: Some("created_at"),
    label: None,
};
const PLANS: Table = Table {
    name: "plans",
    created_at: Some("created_at"),
    label: None,
};
const OPERATIONS: Table = Table {
    name: "operations",
    created_at: Some("accepted_at"),
    label: None,
};

pub(crate) fn releases(
    db: &Connection,
    project: ProjectId,
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<ReleaseId>>, StoreError> {
    find(
        db,
        &RELEASES,
        &[equals("project_id", &project)],
        prefix,
        limit,
    )
}

/// Removed Installations too: an ID finds them, a name does not.
pub(crate) fn installations(
    db: &Connection,
    project: ProjectId,
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<InstallationId>>, StoreError> {
    find(
        db,
        &INSTALLATIONS,
        &[equals("project_id", &project)],
        prefix,
        limit,
    )
}

pub(crate) fn revisions(
    db: &Connection,
    installation: InstallationId,
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<RevisionId>>, StoreError> {
    let scope = [equals("installation_id", &installation)];
    find(db, &REVISIONS, &scope, prefix, limit)
}

pub(crate) fn plans(
    db: &Connection,
    installation: InstallationId,
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<PlanId>>, StoreError> {
    let scope = [equals("installation_id", &installation)];
    find(db, &PLANS, &scope, prefix, limit)
}

/// The operations a client that expects `project` may see, those of the
/// Store's own objects among them, or only one Installation's.
pub(crate) fn operations(
    db: &Connection,
    project: Option<ProjectId>,
    installation: Option<InstallationId>,
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<OperationId>>, StoreError> {
    let mut scope = Vec::new();
    if let Some(project) = project {
        scope.push(Condition::EqualsOrNull("project_id", project.to_string()));
    } else {
        scope.push(Condition::Null("project_id"));
    }
    if let Some(installation) = installation {
        scope.push(equals("installation_id", &installation));
    }
    find(db, &OPERATIONS, &scope, prefix, limit)
}

/// A condition on a fixed column of this module's tables, never on text from a
/// request.
enum Condition {
    Equals(&'static str, String),
    Null(&'static str),
    EqualsOrNull(&'static str, String),
}

fn equals(column: &'static str, value: &impl ToString) -> Condition {
    Condition::Equals(column, value.to_string())
}

/// At most `limit` matches in ID order.
fn find<T>(
    db: &Connection,
    table: &Table,
    scope: &[Condition],
    prefix: &IdPrefix,
    limit: usize,
) -> Result<Vec<Match<T>>, StoreError>
where
    T: FromStr,
    T::Err: std::fmt::Display,
{
    let (low, high) = prefix.bounds();
    let mut values: Vec<Value> = Vec::new();
    let mut conditions = Vec::new();
    let mut bind = |value: &String| {
        values.push(Value::Text(value.clone()));
        values.len()
    };
    for condition in scope {
        conditions.push(match condition {
            Condition::Equals(column, value) => format!("{column} = ?{}", bind(value)),
            Condition::Null(column) => format!("{column} IS NULL"),
            Condition::EqualsOrNull(column, value) => {
                format!("({column} = ?{} OR {column} IS NULL)", bind(value))
            }
        });
    }
    values.push(Value::Text(low));
    values.push(Value::Text(high));
    conditions.push(format!(
        "id BETWEEN ?{} AND ?{}",
        values.len() - 1,
        values.len()
    ));
    values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    let sql = format!(
        "SELECT id, {created_at}, {label} FROM {table} WHERE {conditions} ORDER BY id LIMIT ?{limit}",
        created_at = table.created_at.unwrap_or("NULL"),
        label = table.label.unwrap_or("NULL"),
        table = table.name,
        conditions = conditions.join(" AND "),
        limit = values.len(),
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(values), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (id, created_at, label) = row?;
        Ok(Match {
            id: encoding::parse(RECORD, &id)?,
            created_at: created_at
                .map(|millis| encoding::from_time(RECORD, millis))
                .transpose()?,
            name: encoding::parse_optional(RECORD, label.as_deref())?,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every lookup is a search of a key range, never a scan of a table.
    #[test]
    fn every_lookup_searches_a_key_range() {
        let fixture = super::super::testing::Fixture::new();
        let db = fixture.store.read().unwrap();
        let prefix: IdPrefix = "9f3e".parse().unwrap();
        for (table, scope) in [
            (&RELEASES, vec!["project_id"]),
            (&INSTALLATIONS, vec!["project_id"]),
            (&REVISIONS, vec!["installation_id"]),
            (&PLANS, vec!["installation_id"]),
            (&OPERATIONS, vec!["project_id", "installation_id"]),
        ] {
            let (low, high) = prefix.bounds();
            let conditions: Vec<String> = scope
                .iter()
                .map(|column| format!("{column} = 'x'"))
                .collect();
            let plan: Vec<String> = db
                .prepare(&format!(
                    "EXPLAIN QUERY PLAN SELECT id FROM {} WHERE {} AND id BETWEEN '{low}' AND '{high}'",
                    table.name,
                    conditions.join(" AND ")
                ))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                plan.iter().all(|step| !step.starts_with("SCAN")),
                "{}: {plan:?}",
                table.name
            );
        }
    }
}
