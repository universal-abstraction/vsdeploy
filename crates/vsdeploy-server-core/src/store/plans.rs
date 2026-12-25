//! Plans with the host bindings they publish. A Plan is immutable: it is
//! inserted once and deleted only with its Installation.
use super::{StoreError, Tx, encoding};
use rusqlite::{Connection, OptionalExtension};
use vsdeploy_domain::{
    InstallationId, PlanId, ProjectId,
    plan::{BackendPlan, Plan, PlanRecord, PublishedPort},
    settings::HostBinding,
};
use vsdeploy_protocol::ChangedObject;

const RECORD: &str = "plan";

pub(crate) fn insert(tx: &mut Tx<'_>, project: ProjectId, plan: &Plan) -> Result<(), StoreError> {
    let record = plan.to_record();
    let id = record.id.to_string();
    tx.execute(
        "INSERT INTO plans (id, installation_id, revision_id, strategy, instance, services, \
         backend, created_at, created_by, prepared_against, effects) \
         VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, ?9, ?10)",
        (
            &id,
            record.installation_id.to_string(),
            record.revision_id.to_string(),
            encoding::to_json(RECORD, &record.strategy)?,
            encoding::to_json(RECORD, &record.services)?,
            record.backend.as_str(),
            encoding::time(RECORD, record.created_at)?,
            record.created_by.to_string(),
            record.prepared_against.map(|plan| plan.to_string()),
            encoding::to_json(RECORD, &record.effects)?,
        ),
    )?;
    let mut port = tx.prepare_cached(
        "INSERT INTO plan_ports (plan_id, service, port, container_port, address, host_port) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for published in &record.published {
        port.execute((
            &id,
            published.service.as_str(),
            published.port.as_str(),
            published.container_port,
            published.binding.address().to_string(),
            published.binding.port(),
        ))?;
    }
    drop(port);
    tx.changed(
        project,
        ChangedObject::Plan {
            installation: record.installation_id,
            plan: record.id,
        },
        record.created_by,
    );
    Ok(())
}

pub(crate) fn get(db: &Connection, id: PlanId) -> Result<Option<Plan>, StoreError> {
    let row = db
        .query_row(
            "SELECT installation_id, revision_id, strategy, services, backend, created_at, \
             created_by, prepared_against, effects FROM plans WHERE id = ?1",
            [id.to_string()],
            Stored::read,
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let record = PlanRecord {
        id,
        installation_id: encoding::parse(RECORD, &row.installation)?,
        revision_id: encoding::parse(RECORD, &row.revision)?,
        prepared_against: encoding::parse_optional(RECORD, row.prepared_against.as_deref())?,
        strategy: encoding::from_json(RECORD, &row.strategy)?,
        instance: vsdeploy_domain::InstanceIndex::FIRST,
        services: encoding::from_json(RECORD, &row.services)?,
        effects: encoding::from_json(RECORD, &row.effects)?,
        published: published(db, id)?,
        backend: BackendPlan::new(row.backend).map_err(|error| encoding::invalid(RECORD, error))?,
        created_at: encoding::from_time(RECORD, row.created_at)?,
        created_by: encoding::parse(RECORD, &row.created_by)?,
    };
    Plan::restore(record)
        .map(Some)
        .map_err(|error| encoding::invalid(RECORD, error))
}

/// One row as read, before it is checked.
struct Stored {
    installation: String,
    revision: String,
    strategy: String,
    services: String,
    backend: String,
    created_at: i64,
    created_by: String,
    prepared_against: Option<String>,
    effects: String,
}
impl Stored {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            installation: row.get(0)?,
            revision: row.get(1)?,
            strategy: row.get(2)?,
            services: row.get(3)?,
            backend: row.get(4)?,
            created_at: row.get(5)?,
            created_by: row.get(6)?,
            prepared_against: row.get(7)?,
            effects: row.get(8)?,
        })
    }
}

fn published(db: &Connection, id: PlanId) -> Result<Vec<PublishedPort>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT service, port, container_port, address, host_port FROM plan_ports \
         WHERE plan_id = ?1 ORDER BY service, port",
    )?;
    let rows = statement.query_map([id.to_string()], |row| {
        Ok((
            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
            row.get::<_, u16>(2)?,
            (row.get::<_, String>(3)?, row.get::<_, u16>(4)?),
        ))
    })?;
    rows.map(|row| {
        let ((service, port), container_port, (address, host_port)) = row?;
        Ok(PublishedPort {
            service: encoding::parse(RECORD, &service)?,
            port: encoding::parse(RECORD, &port)?,
            container_port,
            binding: binding(&address, host_port)?,
        })
    })
    .collect()
}

fn binding(address: &str, port: u16) -> Result<HostBinding, StoreError> {
    HostBinding::new(encoding::parse(RECORD, address)?, port)
        .map_err(|error| encoding::invalid(RECORD, error))
}

/// The host bindings that the active or prepared Plans of other Installations
/// of the Store publish, with the Installation that publishes each. One that
/// is being removed holds them until it is gone.
pub(crate) fn bindings_of_others(
    db: &Connection,
    installation: InstallationId,
) -> Result<Vec<(InstallationId, HostBinding)>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT DISTINCT i.id, pp.address, pp.host_port FROM installations i \
         JOIN plan_ports pp ON pp.plan_id IN (i.active_plan, i.prepared_plan) \
         WHERE i.id <> ?1 ORDER BY 1, 3, 2",
    )?;
    let rows = statement.query_map([installation.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, u16>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (id, address, port) = row?;
        Ok((encoding::parse(RECORD, &id)?, binding(&address, port)?))
    })
    .collect()
}
