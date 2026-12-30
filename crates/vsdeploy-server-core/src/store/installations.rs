//! Installations with their resources. The repository loads and saves the
//! aggregate as a whole; every rule is in `vsdeploy_domain::installation`.
use super::{StoreError, Tx, encoding, operations};
use rusqlite::{Connection, OptionalExtension, Row};
use vsdeploy_domain::{
    InstallationId, InstallationName, ProjectId,
    change::ChangedObject,
    installation::{Installation, InstallationRecord, Lifecycle, Selection},
    resource::ResourceRecord,
    settings::SettingsOrigin,
};

const RECORD: &str = "installation";
const COLUMNS: &str = "id, project_id, name, lifecycle, prepared_revision, prepared_plan, \
                       active_revision, active_plan, run_intent, baseline, \
                       latest_revision, attention, created_by, updated_by, newest_number, settings, \
                       rolled_back";

pub(crate) fn insert(tx: &mut Tx<'_>, installation: &Installation) -> Result<(), StoreError> {
    let record = installation.to_record();
    tx.execute(
        &format!(
            "INSERT INTO installations ({COLUMNS}, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"
        ),
        params(&record)?,
    )?;
    write_resources(tx, &record)?;
    register(tx, installation);
    Ok(())
}

/// Save the resources of an Installation before a Revision binds them.
pub(crate) fn save_resources(
    tx: &mut Tx<'_>,
    installation: &Installation,
) -> Result<(), StoreError> {
    write_resources(tx, &installation.to_record())
}

/// Save a changed Installation: its row and its resources. Resources are
/// never removed one by one; removal deletes them all (`delete_contents`).
pub(crate) fn update(tx: &mut Tx<'_>, installation: &Installation) -> Result<(), StoreError> {
    let record = installation.to_record();
    let updated = tx.execute(
        "UPDATE installations SET project_id = ?2, name = ?3, lifecycle = ?4, \
         prepared_revision = ?5, prepared_plan = ?6, active_revision = ?7, active_plan = ?8, \
         run_intent = ?9, baseline = ?10, latest_revision = ?11, attention = ?12, \
         created_by = ?13, updated_by = ?14, newest_number = ?15, settings = ?16, \
         rolled_back = ?17, state = ?18 WHERE id = ?1",
        params(&record)?,
    )?;
    if updated != 1 {
        return Err(encoding::invalid(
            RECORD,
            "the Installation to update is missing",
        ));
    }
    write_resources(tx, &record)?;
    register(tx, installation);
    Ok(())
}

/// Delete the Checks, Plans, Revisions and resources of a removed
/// Installation, whose selections are already cleared; its row stays as
/// `Removed`.
pub(crate) fn delete_contents(tx: &mut Tx<'_>, id: InstallationId) -> Result<(), StoreError> {
    let id = id.to_string();
    tx.execute("DELETE FROM checks WHERE installation_id = ?1", [&id])?;
    tx.execute(
        "DELETE FROM check_runs WHERE operation_id IN \
         (SELECT id FROM operations WHERE installation_id = ?1)",
        [&id],
    )?;
    tx.execute(
        "DELETE FROM plan_ports WHERE plan_id IN (SELECT id FROM plans WHERE installation_id = ?1)",
        [&id],
    )?;
    tx.execute(
        "DELETE FROM plan_networks WHERE plan_id IN (SELECT id FROM plans WHERE installation_id = ?1)",
        [&id],
    )?;
    tx.execute("DELETE FROM plans WHERE installation_id = ?1", [&id])?;
    tx.execute("DELETE FROM revisions WHERE installation_id = ?1", [&id])?;
    tx.execute("DELETE FROM resources WHERE installation_id = ?1", [&id])?;
    Ok(())
}

pub(crate) fn get(db: &Connection, id: InstallationId) -> Result<Option<Installation>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM installations WHERE id = ?1"),
        [id.to_string()],
        Stored::read,
    )
    .optional()?
    .map(|stored| stored.restore(db))
    .transpose()
}

/// The Installation of a Project with this name that is not removed.
pub(crate) fn by_name(
    db: &Connection,
    project: ProjectId,
    name: &InstallationName,
) -> Result<Option<Installation>, StoreError> {
    db.query_row(
        &format!(
            "SELECT {COLUMNS} FROM installations \
             WHERE project_id = ?1 AND name = ?2 AND state <> 'Removed'"
        ),
        (project.to_string(), name.as_str()),
        Stored::read,
    )
    .optional()?
    .map(|stored| stored.restore(db))
    .transpose()
}

/// Installations of a Project that are not removed, by name, after `after`.
pub(crate) fn page(
    db: &Connection,
    project: ProjectId,
    after: Option<&InstallationName>,
    limit: u16,
) -> Result<Vec<Installation>, StoreError> {
    let mut statement = db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM installations WHERE project_id = ?1 AND state <> 'Removed' \
         AND name > ?2 ORDER BY name LIMIT ?3"
    ))?;
    let rows = statement.query_map(
        (
            project.to_string(),
            after.map_or("", InstallationName::as_str),
            i64::from(limit),
        ),
        Stored::read,
    )?;
    rows.map(|row| row?.restore(db)).collect()
}

/// The column that the unique names of what is not removed are kept by.
pub(super) fn state(lifecycle: &Lifecycle) -> &'static str {
    match lifecycle {
        Lifecycle::Active => "Active",
        Lifecycle::Deleting { .. } => "Deleting",
        Lifecycle::Removed { .. } => "Removed",
    }
}

fn params(record: &InstallationRecord) -> Result<[rusqlite::types::Value; 18], StoreError> {
    use rusqlite::types::Value;
    let text = |value: String| Value::Text(value);
    let optional = |value: Option<String>| value.map_or(Value::Null, Value::Text);
    let revision =
        |selection: Option<Selection>| optional(selection.map(|s| s.revision().to_string()));
    let plan = |selection: Option<Selection>| optional(selection.map(|s| s.plan().to_string()));
    Ok([
        text(record.id.to_string()),
        text(record.project_id.to_string()),
        text(record.name.as_str().to_owned()),
        text(encoding::to_json(RECORD, &record.lifecycle)?),
        revision(record.prepared),
        plan(record.prepared),
        revision(record.active),
        plan(record.active),
        text(encoding::variant(RECORD, &record.run_intent)?),
        record
            .baseline
            .map(|sequence| encoding::count(RECORD, sequence.get()))
            .transpose()?
            .map_or(Value::Null, Value::Integer),
        optional(record.latest_revision.map(|id| id.to_string())),
        optional(
            record
                .attention
                .as_ref()
                .map(|attention| encoding::to_json(RECORD, attention))
                .transpose()?,
        ),
        text(record.created_by.to_string()),
        text(record.updated_by.to_string()),
        record
            .newest_number
            .map(|number| encoding::count(RECORD, number.get()))
            .transpose()?
            .map_or(Value::Null, Value::Integer),
        text(encoding::to_json(RECORD, &record.settings)?),
        text(encoding::to_json(RECORD, &record.rolled_back)?),
        text(state(&record.lifecycle).to_owned()),
    ])
}

/// Insert new resources and write the state of existing ones.
fn write_resources(tx: &mut Tx<'_>, record: &InstallationRecord) -> Result<(), StoreError> {
    let mut statement = tx.prepare_cached(
        "INSERT INTO resources (id, installation_id, name, spec, state) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (id) DO UPDATE SET state = excluded.state \
         WHERE installation_id = excluded.installation_id AND name = excluded.name \
         AND spec = excluded.spec",
    )?;
    for resource in &record.resources {
        let changed = statement.execute((
            resource.id.to_string(),
            record.id.to_string(),
            resource.name.as_str(),
            encoding::to_json(RECORD, &resource.spec)?,
            encoding::to_json(RECORD, &resource.state)?,
        ))?;
        if changed != 1 {
            return Err(encoding::invalid(
                RECORD,
                "a resource changed its name or storage",
            ));
        }
    }
    Ok(())
}

fn register(tx: &mut Tx<'_>, installation: &Installation) {
    tx.changed(
        installation.project_id(),
        ChangedObject::Installation(installation.id()),
        installation.updated_by(),
    );
}

fn resources(db: &Connection, installation: &str) -> Result<Vec<ResourceRecord>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT id, name, spec, state FROM resources WHERE installation_id = ?1 ORDER BY name",
    )?;
    let rows = statement.query_map([installation], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, name, spec, state) = row?;
        Ok(ResourceRecord {
            id: encoding::parse(RECORD, &id)?,
            name: encoding::parse(RECORD, &name)?,
            spec: encoding::from_json(RECORD, &spec)?,
            state: encoding::from_json(RECORD, &state)?,
        })
    })
    .collect()
}

/// One row as read, before it is checked.
struct Stored {
    id: String,
    project: String,
    name: String,
    lifecycle: String,
    prepared: (Option<String>, Option<String>),
    active: (Option<String>, Option<String>),
    run_intent: String,
    baseline: Option<i64>,
    latest_revision: Option<String>,
    attention: Option<String>,
    created_by: String,
    updated_by: String,
    newest_number: Option<i64>,
    settings: String,
    rolled_back: String,
}
impl Stored {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            project: row.get(1)?,
            name: row.get(2)?,
            lifecycle: row.get(3)?,
            prepared: (row.get(4)?, row.get(5)?),
            active: (row.get(6)?, row.get(7)?),
            run_intent: row.get(8)?,
            baseline: row.get(9)?,
            latest_revision: row.get(10)?,
            attention: row.get(11)?,
            created_by: row.get(12)?,
            updated_by: row.get(13)?,
            newest_number: row.get(14)?,
            settings: row.get(15)?,
            rolled_back: row.get(16)?,
        })
    }

    fn restore(self, db: &Connection) -> Result<Installation, StoreError> {
        let id = encoding::parse(RECORD, &self.id)?;
        let active = selection(self.active)?;
        let mut settings: SettingsOrigin = encoding::from_json(RECORD, &self.settings)?;
        if let Some(newest) = settings.outdated() {
            let switched = active.is_some_and(|active| active.revision() == newest)
                || operations::has_run(db, id, newest)?;
            settings = settings.upgraded(switched);
        }
        let record = InstallationRecord {
            id,
            project_id: encoding::parse(RECORD, &self.project)?,
            name: encoding::parse(RECORD, &self.name)?,
            lifecycle: encoding::from_json(RECORD, &self.lifecycle)?,
            resources: resources(db, &self.id)?,
            prepared: selection(self.prepared)?,
            active,
            run_intent: encoding::from_variant(RECORD, &self.run_intent)?,
            baseline: self
                .baseline
                .map(|value| {
                    encoding::from_count(RECORD, value).map(vsdeploy_domain::ReleaseSequence::new)
                })
                .transpose()?,
            latest_revision: encoding::parse_optional(RECORD, self.latest_revision.as_deref())?,
            newest_number: self
                .newest_number
                .map(|value| {
                    encoding::from_count(RECORD, value).map(vsdeploy_domain::RevisionNumber::new)
                })
                .transpose()?,
            attention: self
                .attention
                .as_deref()
                .map(|attention| encoding::from_json(RECORD, attention))
                .transpose()?,
            settings,
            rolled_back: encoding::from_json(RECORD, &self.rolled_back)?,
            created_by: encoding::parse(RECORD, &self.created_by)?,
            updated_by: encoding::parse(RECORD, &self.updated_by)?,
        };
        Installation::restore(record).map_err(|error| encoding::invalid(RECORD, error))
    }
}

fn selection(columns: (Option<String>, Option<String>)) -> Result<Option<Selection>, StoreError> {
    match columns {
        (Some(revision), Some(plan)) => Ok(Some(Selection::new(
            encoding::parse(RECORD, &revision)?,
            encoding::parse(RECORD, &plan)?,
        ))),
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => Err(encoding::invalid(
            RECORD,
            "a selection without its Plan or Revision",
        )),
    }
}
