//! The networks of the Store. Every rule is in `vsdeploy_domain::network`.
use super::{StoreError, Tx, encoding, installations::state};
use rusqlite::{Connection, OptionalExtension, Row};
use vsdeploy_domain::{
    NetworkId, NetworkName,
    installation::Lifecycle,
    network::{Network, NetworkRecord},
};
use vsdeploy_protocol::ChangedObject;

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
