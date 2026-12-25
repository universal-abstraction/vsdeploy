//! The networks of the Store. Every rule is in `vsdeploy_domain::network`.
use super::{StoreError, Tx, encoding, installations::state};
use rusqlite::{Connection, OptionalExtension, Row};
use vsdeploy_domain::{
    NetworkId, NetworkName,
    installation::Lifecycle,
    network::{Network, NetworkRecord},
};
use vsdeploy_protocol::{ChangedObject, NetworkMember};

const RECORD: &str = "network";
const COLUMNS: &str = "id, name, lifecycle, created_by, updated_by";

pub(crate) fn insert(tx: &mut Tx<'_>, network: &Network) -> Result<(), StoreError> {
    let record = network.to_record();
    tx.execute(
        &format!("INSERT INTO networks ({COLUMNS}, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
        (
            record.id.to_string(),
            record.name.as_str(),
            encoding::to_json(RECORD, &record.lifecycle)?,
            record.created_by.to_string(),
            record.updated_by.to_string(),
            state(&record.lifecycle),
        ),
    )?;
    register(tx, network);
    Ok(())
}

/// Save a changed network; its name never changes.
pub(crate) fn update(tx: &mut Tx<'_>, network: &Network) -> Result<(), StoreError> {
    let record = network.to_record();
    let updated = tx.execute(
        "UPDATE networks SET lifecycle = ?2, updated_by = ?3, state = ?4 WHERE id = ?1",
        (
            record.id.to_string(),
            encoding::to_json(RECORD, &record.lifecycle)?,
            record.updated_by.to_string(),
            state(&record.lifecycle),
        ),
    )?;
    if updated != 1 {
        return Err(encoding::invalid(
            RECORD,
            "the network to update is missing",
        ));
    }
    register(tx, network);
    Ok(())
}

pub(crate) fn get(db: &Connection, id: NetworkId) -> Result<Option<Network>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM networks WHERE id = ?1"),
        [id.to_string()],
        Stored::read,
    )
    .optional()?
    .map(Stored::restore)
    .transpose()
}

/// The network with this name that is not removed.
pub(crate) fn by_name(db: &Connection, name: &NetworkName) -> Result<Option<Network>, StoreError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM networks WHERE name = ?1 AND state <> 'Removed'"),
        [name.as_str()],
        Stored::read,
    )
    .optional()?
    .map(Stored::restore)
    .transpose()
}

/// The networks that are not removed, by name, after `after`.
pub(crate) fn page(
    db: &Connection,
    after: Option<&NetworkName>,
    limit: u16,
) -> Result<Vec<Network>, StoreError> {
    let mut statement = db.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM networks WHERE state <> 'Removed' AND name > ?1 \
         ORDER BY name LIMIT ?2"
    ))?;
    let rows = statement.query_map(
        (after.map_or("", NetworkName::as_str), i64::from(limit)),
        Stored::read,
    )?;
    rows.map(|row| row?.restore()).collect()
}

/// The services whose active or prepared Plan joins the network, by Project,
/// Installation and service. A prepared Plan that changes nothing about one
/// adds no second entry.
pub(crate) fn members(
    db: &Connection,
    network: NetworkId,
) -> Result<Vec<NetworkMember>, StoreError> {
    let mut statement = db.prepare_cached(
        "SELECT p.name, i.name, pn.service, i.id, pn.aliases, pn.plan_id IS NOT i.active_plan \
         FROM plan_networks pn \
         JOIN installations i ON pn.plan_id IN (i.active_plan, i.prepared_plan) \
         JOIN projects p ON p.id = i.project_id \
         WHERE pn.network_id = ?1 ORDER BY 1, 2, 3, 6",
    )?;
    let rows = statement.query_map([network.to_string()], |row| {
        Ok((
            [
                row.get::<_, String>(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
            ],
            row.get::<_, String>(4)?,
            row.get::<_, bool>(5)?,
        ))
    })?;
    let mut members: Vec<NetworkMember> = Vec::new();
    for row in rows {
        let ([project, name, service, id], aliases, prepared) = row?;
        let member = NetworkMember {
            project: encoding::parse(RECORD, &project)?,
            installation: encoding::parse(RECORD, &id)?,
            installation_name: encoding::parse(RECORD, &name)?,
            service: encoding::parse(RECORD, &service)?,
            aliases: encoding::from_json(RECORD, &aliases)?,
            prepared,
        };
        let repeated = members.last().is_some_and(|last| {
            last.installation == member.installation
                && last.service == member.service
                && last.aliases == member.aliases
        });
        if !repeated {
            members.push(member);
        }
    }
    Ok(members)
}

fn register(tx: &mut Tx<'_>, network: &Network) {
    tx.changed(
        None,
        ChangedObject::Network(network.id()),
        network.updated_by(),
    );
}

/// One row as read, before it is checked.
struct Stored {
    id: String,
    name: String,
    lifecycle: String,
    created_by: String,
    updated_by: String,
}
impl Stored {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            lifecycle: row.get(2)?,
            created_by: row.get(3)?,
            updated_by: row.get(4)?,
        })
    }

    fn restore(self) -> Result<Network, StoreError> {
        Ok(Network::restore(NetworkRecord {
            id: encoding::parse(RECORD, &self.id)?,
            name: encoding::parse(RECORD, &self.name)?,
            lifecycle: encoding::from_json::<Lifecycle>(RECORD, &self.lifecycle)?,
            created_by: encoding::parse(RECORD, &self.created_by)?,
            updated_by: encoding::parse(RECORD, &self.updated_by)?,
        }))
    }
}
