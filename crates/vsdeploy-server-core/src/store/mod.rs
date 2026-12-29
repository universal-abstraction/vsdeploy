//! The Store (`docs/contracts/store.md`): the only owner of the `SQLite` database
//! and the payload files of one named Store. Repositories load and save domain
//! types only and contain no decisions; every model is loaded through its
//! `restore`.
mod backup;
pub(crate) mod changes;
pub(crate) mod checks;
pub(crate) mod content;
mod encoding;
pub(crate) mod execs;
mod files;
pub(crate) mod images;
pub(crate) mod installations;
pub(crate) mod logs;
pub(crate) mod networks;
pub(crate) mod operations;
pub(crate) mod payloads;
pub(crate) mod plans;
pub(crate) mod prefixes;
pub(crate) mod projects;
pub(crate) mod releases;
pub(crate) mod revisions;
mod schema;
pub(crate) mod scoped;
mod tx;

pub use backup::BackupSummary;
pub(crate) use schema::SCHEMA;
pub(crate) use tx::Tx;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction};
use std::{
    io,
    ops::Deref,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    InstallationId, OperationId, StoreId, StoreKey, StoreName, Timestamp, manifest::BackendKind,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("Store {0} does not exist")]
    NotFound(StoreName),
    #[error("Store {0} already exists")]
    Exists(StoreName),
    /// A restored Store keeps its ID, and with it the running services.
    #[error(
        "Store {name} of this account has the same ID; two would control the same services. \
         Restore on another host, or first move the directory of {name} out of {}", stores.display()
    )]
    SameStore { name: StoreName, stores: PathBuf },
    #[error("{}: {reason}", path.display())]
    Unsafe { path: PathBuf, reason: &'static str },
    #[error("Store schema {found}, this server needs {needed}{}", newer(*.found, *.needed))]
    Schema { found: i64, needed: i64 },
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
    #[error("Store database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("stored {record} is invalid: {reason}")]
    Record {
        record: &'static str,
        reason: String,
    },
    #[error("operation {0} already exists")]
    OperationExists(OperationId),
    #[error("Installation {0} has a running operation")]
    Busy(InstallationId),
    #[error("operation {0} has already finished")]
    Finished(OperationId),
    #[error("received payload does not match its announcement: {0}")]
    PayloadMismatch(&'static str),
    /// A rule refuses what was to be stored; nothing changed.
    #[error(transparent)]
    Rule(vsdeploy_domain::RuleError),
    /// `COMMIT` failed: the transaction may or may not be durable (invariant 9).
    #[error("outcome of the Store commit is unknown: {0}")]
    OutcomeUnknown(rusqlite::Error),
}

/// Why a Store of a later schema is refused and what helps.
fn newer(found: i64, needed: i64) -> &'static str {
    if found > needed {
        ": a newer vsd-server updated it, install that version or a later one"
    } else {
        ""
    }
}

/// Where the Stores of the runtime account live:
/// `HOME/.local/share/vsdeploy/stores`, with `HOME` from the account database
/// (S1). No other code builds a Store path.
#[derive(Clone, Debug)]
pub struct StoresDir(PathBuf);
impl StoresDir {
    pub fn of_home(home: &Path) -> Self {
        Self(home.join(".local/share/vsdeploy/stores"))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn root(&self, name: &StoreName) -> StoreRoot {
        StoreRoot(self.0.join(name.as_str()))
    }
    /// Names of the Stores present, sorted; other entries are ignored.
    pub fn names(&self) -> Result<Vec<StoreName>, StoreError> {
        let entries = match std::fs::read_dir(&self.0) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(files::io("cannot read", &self.0)(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(files::io("cannot read", &self.0))?;
            if let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|n| StoreName::new(n).ok())
            {
                names.push(name);
            }
        }
        names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(names)
    }
}

/// The directory of one Store and the layout inside it.
#[derive(Clone, Debug)]
pub struct StoreRoot(PathBuf);
impl StoreRoot {
    pub fn path(&self) -> &Path {
        &self.0
    }
    fn database(&self) -> PathBuf {
        self.0.join("store.sqlite3")
    }
    pub(crate) fn sources(&self) -> PathBuf {
        self.0.join("payloads/sources")
    }
    /// Configuration sets put for a push, one directory per Installation (D28).
    pub(crate) fn sets(&self) -> PathBuf {
        self.0.join("payloads/sets")
    }
    /// Configuration payloads, one directory per Installation.
    pub(crate) fn configs(&self) -> PathBuf {
        self.0.join("payloads/configs")
    }
    pub(crate) fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }
    pub(crate) fn tmp(&self) -> PathBuf {
        self.0.join("tmp")
    }
    /// Bytes an unprivileged writer can still use on the Store's file system.
    pub(crate) fn available_bytes(&self) -> Result<u64, StoreError> {
        let stats = rustix::fs::statvfs(&self.0)
            .map_err(|errno| files::io("cannot read the free space of", &self.0)(errno.into()))?;
        Ok(stats.f_bavail.saturating_mul(stats.f_frsize))
    }
    fn private_dirs(&self) -> [PathBuf; 6] {
        [
            self.0.join("payloads"),
            self.sources(),
            self.sets(),
            self.configs(),
            self.logs(),
            self.tmp(),
        ]
    }
}

/// The single row of the `store` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreInfo {
    pub id: StoreId,
    pub backend: BackendKind,
    pub created_at: Timestamp,
}

/// A Store as it is on disk, of this server's schema or of an older one it
/// can migrate: one connection, its identity and its directory. Finding one
/// changes nothing (D42), so it is what `doctor`, `store show` and `store
/// backup` work with.
pub struct FoundStore {
    root: StoreRoot,
    db: Connection,
    info: StoreInfo,
    key: StoreKey,
}
impl FoundStore {
    /// Open an existing Store as it is: its directory must be private, its
    /// schema one this server reads or migrates (D1).
    pub fn open(stores: &StoresDir, name: &StoreName) -> Result<Self, StoreError> {
        let root = stores.root(name);
        if !root.path().exists() {
            return Err(StoreError::NotFound(name.clone()));
        }
        files::check_private_dir(root.path())?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(root.database(), flags)?;
        schema::configure(&db)?;
        schema::check(&db)?;
        let (info, key) = load_info(&db)?;
        Ok(Self {
            root,
            db,
            info,
            key,
        })
    }

    /// Move it forward to this server's schema if it has an older one (D1).
    /// A server of the older schema cannot open it afterwards.
    pub fn migrate(mut self) -> Result<Store, StoreError> {
        schema::migrate(&mut self.db)?;
        Ok(Store {
            found: self,
            #[cfg(test)]
            faults: testing::Faults::default(),
        })
    }

    pub fn info(&self) -> StoreInfo {
        self.info
    }
    /// The schema number it has now.
    pub fn schema(&self) -> Result<u32, StoreError> {
        Ok(u32::try_from(schema::version(&self.db)?).unwrap_or(u32::MAX))
    }
    pub fn root(&self) -> &StoreRoot {
        &self.root
    }
}

/// An open Store of this server's schema, to read and write.
pub struct Store {
    found: FoundStore,
    #[cfg(test)]
    pub(crate) faults: testing::Faults,
}
impl Store {
    /// Create a Store with a new ID. It is built in a hidden sibling directory
    /// and renamed into place, so a crash never leaves a half-made Store under
    /// its name; an existing name is refused.
    pub fn init(
        stores: &StoresDir,
        name: &StoreName,
        backend: BackendKind,
        now: Timestamp,
    ) -> Result<StoreInfo, StoreError> {
        let root = stores.root(name);
        if root.path().exists() {
            return Err(StoreError::Exists(name.clone()));
        }
        files::create_private_dirs(stores.path())?;
        let staging = StoreRoot(
            stores
                .path()
                .join(format!(".init-{name}-{}", uuid::Uuid::new_v4())),
        );
        let info = StoreInfo {
            id: StoreId::generate(),
            backend,
            created_at: now,
        };
        let built = build(&staging, &info).and_then(|()| {
            files::rename_new(staging.path(), root.path()).map_err(|source| {
                if source.kind() == io::ErrorKind::AlreadyExists {
                    StoreError::Exists(name.clone())
                } else {
                    files::io("cannot rename to", root.path())(source)
                }
            })
        });
        if let Err(error) = built {
            // Best effort: a leftover hidden directory is never read as a Store.
            let _ = std::fs::remove_dir_all(staging.path());
            return Err(error);
        }
        files::sync_dir(stores.path())?;
        Ok(info)
    }

    /// [`FoundStore::open`], then [`FoundStore::migrate`].
    pub fn open(stores: &StoresDir, name: &StoreName) -> Result<Self, StoreError> {
        FoundStore::open(stores, name)?.migrate()
    }

    /// The key of names that must not reveal their content; it never leaves
    /// the server.
    pub(crate) fn key(&self) -> StoreKey {
        self.key
    }

    /// A consistent read snapshot.
    pub(crate) fn read(&self) -> Result<Snapshot<'_>, StoreError> {
        Ok(Snapshot(self.db.unchecked_transaction()?))
    }

    /// A write transaction; see [`Tx`].
    pub(crate) fn write(&mut self) -> Result<Tx<'_>, StoreError> {
        Tx::begin(
            &mut self.found.db,
            self.found.info.id,
            #[cfg(test)]
            &mut self.faults,
        )
    }
}

impl Deref for Store {
    type Target = FoundStore;
    fn deref(&self) -> &FoundStore {
        &self.found
    }
}

/// A read-only view of one moment of the Store.
pub(crate) struct Snapshot<'a>(Transaction<'a>);
impl Deref for Snapshot<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.0
    }
}

fn build(root: &StoreRoot, info: &StoreInfo) -> Result<(), StoreError> {
    files::create_private_dir(root.path())?;
    for dir in root.private_dirs() {
        files::create_private_dir(&dir)?;
    }
    // SQLite gives the WAL and shared-memory files the mode of the database.
    files::create_private_file(&root.database())?;
    let mut db = Connection::open(root.database())?;
    schema::configure(&db)?;
    schema::create(&mut db)?;
    db.execute(
        "INSERT INTO store (singleton, id, backend, created_at, config_key) \
         VALUES (1, ?1, ?2, ?3, ?4)",
        (
            info.id.to_string(),
            encoding::variant("store", &info.backend)?,
            encoding::time("store", info.created_at)?,
            new_key().as_slice(),
        ),
    )?;
    db.close()
        .map_err(|(_, error)| StoreError::Database(error))?;
    files::sync_dir(&root.0.join("payloads"))?;
    files::sync_dir(root.path())
}

/// 32 random bytes from the operating system (two version-4 UUIDs: 244 random
/// bits, more than the key needs).
fn new_key() -> [u8; 32] {
    let mut key = [0; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key
}

fn load_info(db: &Connection) -> Result<(StoreInfo, StoreKey), StoreError> {
    let row = db
        .query_row(
            "SELECT id, backend, created_at, config_key FROM store",
            (),
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    let (id, backend, created_at, key) =
        row.ok_or_else(|| encoding::invalid("store", "the store row is missing"))?;
    let key: [u8; 32] = key
        .try_into()
        .map_err(|_| encoding::invalid("store", "the configuration key is not 32 bytes"))?;
    let info = StoreInfo {
        id: encoding::parse("store", &id)?,
        backend: encoding::from_variant("store", &backend)?,
        created_at: encoding::from_time("store", created_at)?,
    };
    Ok((info, StoreKey::from_bytes(key)))
}

#[cfg(test)]
mod compatibility_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
