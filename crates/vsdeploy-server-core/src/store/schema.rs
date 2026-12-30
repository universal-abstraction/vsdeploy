//! Tables, constraints and pragmas of the Store: the one place they are
//! written (docs/contracts/store.md, "Tables").
use super::StoreError;
use rusqlite::Connection;
use std::time::Duration;

/// `PRAGMA user_version` of the Stores this server reads and writes.
pub(crate) const SCHEMA: i64 = 18;

/// The oldest schema this server migrates forward: the Store of 0.8.0 (D1).
pub(super) const OLDEST: i64 = 11;

macro_rules! ran {
    () => {
        "coalesce(json_extract(state, '$.Succeeded.result.Promoted.selection.revision'), \
         json_extract(state, '$.Succeeded.result.Selection.revision'))"
    };
}
macro_rules! started {
    () => {
        "finished_at IS NOT NULL AND kind IN ('Promote', 'Start', 'Restart')"
    };
}

macro_rules! failed_promote {
    () => {
        "kind = 'Promote' AND json_extract(state, '$.Failed') IS NOT NULL"
    };
}

macro_rules! removed {
    () => {
        "coalesce(json_extract(state, '$.Succeeded.result.RevisionRemoved.revision'), \
         json_extract(state, '$.Succeeded.result.ReleaseRemoved.release'), \
         json_extract(state, '$.Succeeded.result.Prepared.displaced.revision'))"
    };
}
macro_rules! prepared {
    () => {
        "json_extract(state, '$.Succeeded.result.Prepared.plan')"
    };
}
macro_rules! prepare {
    () => {
        "finished_at IS NOT NULL AND kind = 'Prepare'"
    };
}
macro_rules! removal {
    () => {
        "finished_at IS NOT NULL AND kind IN ('RevisionRemove', 'ReleaseRemove', 'Prepare')"
    };
}

/// How long a writer waits for another process's write transaction.
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// The tables of schema [`OLDEST`]; [`MIGRATIONS`] makes them those of
/// [`SCHEMA`], in a new Store too, so a new and a migrated Store are the same.
const TABLES: &str = "
CREATE TABLE store (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  id TEXT NOT NULL,
  backend TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  config_key BLOB NOT NULL CHECK (length(config_key) = 32)
) STRICT;
CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  registered_at INTEGER NOT NULL,
  newest_sequence INTEGER NOT NULL CHECK (newest_sequence >= 1)
) STRICT;
CREATE TABLE operations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  installation_id TEXT REFERENCES installations(id),
  kind TEXT NOT NULL,
  access TEXT NOT NULL,
  request_digest TEXT NOT NULL,
  request TEXT NOT NULL,
  state TEXT NOT NULL,
  cancel TEXT,
  server_version TEXT NOT NULL,
  accepted_at INTEGER NOT NULL,
  finished_at INTEGER
) STRICT;
CREATE UNIQUE INDEX operations_busy ON operations(installation_id)
  WHERE finished_at IS NULL AND installation_id IS NOT NULL AND kind <> 'Cancel';
CREATE INDEX operations_unfinished ON operations(accepted_at) WHERE finished_at IS NULL;
CREATE INDEX operations_installation ON operations(installation_id, finished_at);
CREATE TABLE releases (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  sequence INTEGER NOT NULL CHECK (sequence >= 1),
  source_kind TEXT NOT NULL CHECK (source_kind IN ('directory', 'git')),
  git_commit TEXT CHECK ((source_kind = 'git') = (git_commit IS NOT NULL)),
  package TEXT NOT NULL,
  manifest BLOB NOT NULL,
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE UNIQUE INDEX releases_project ON releases(project_id, sequence);
CREATE TABLE images (
  content TEXT PRIMARY KEY,
  image TEXT NOT NULL UNIQUE,
  created_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE TABLE release_artifacts (
  release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  content TEXT NOT NULL REFERENCES images(content),
  PRIMARY KEY (release_id, name)
) STRICT;
CREATE INDEX release_artifacts_content ON release_artifacts(content);
CREATE TABLE builds (
  key TEXT PRIMARY KEY,
  content TEXT NOT NULL REFERENCES images(content) ON DELETE CASCADE
) STRICT;
CREATE INDEX builds_content ON builds(content);
CREATE TABLE release_starts (
  release_id TEXT PRIMARY KEY REFERENCES releases(id) ON DELETE CASCADE,
  started_at INTEGER NOT NULL,
  started_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE TABLE installations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  name TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('Active', 'Deleting', 'Removed')),
  lifecycle TEXT NOT NULL,
  prepared_revision TEXT,
  prepared_plan TEXT,
  active_revision TEXT,
  active_plan TEXT,
  run_intent TEXT NOT NULL,
  baseline INTEGER CHECK (baseline >= 1),
  latest_revision TEXT,
  attention TEXT,
  created_by TEXT NOT NULL REFERENCES operations(id),
  updated_by TEXT NOT NULL REFERENCES operations(id),
  newest_number INTEGER CHECK (newest_number >= 1),
  CHECK (latest_revision IS NULL OR newest_number IS NOT NULL),
  CHECK ((prepared_revision IS NULL) = (prepared_plan IS NULL)),
  CHECK ((active_revision IS NULL) = (active_plan IS NULL)),
  FOREIGN KEY (id, prepared_revision) REFERENCES revisions(installation_id, id),
  FOREIGN KEY (id, active_revision) REFERENCES revisions(installation_id, id),
  FOREIGN KEY (id, latest_revision) REFERENCES revisions(installation_id, id),
  FOREIGN KEY (id, prepared_revision, prepared_plan)
    REFERENCES plans(installation_id, revision_id, id),
  FOREIGN KEY (id, active_revision, active_plan)
    REFERENCES plans(installation_id, revision_id, id)
) STRICT;
CREATE UNIQUE INDEX installations_name ON installations(project_id, name)
  WHERE state <> 'Removed';
CREATE TABLE resources (
  id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  name TEXT NOT NULL,
  spec TEXT NOT NULL,
  state TEXT NOT NULL,
  UNIQUE (installation_id, name),
  UNIQUE (installation_id, id)
) STRICT;
CREATE TABLE revisions (
  id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE RESTRICT,
  number INTEGER NOT NULL CHECK (number >= 1),
  settings TEXT NOT NULL,
  derived_from TEXT,
  copied_from TEXT,
  copied_number INTEGER,
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id),
  UNIQUE (installation_id, id),
  UNIQUE (installation_id, number),
  CHECK ((copied_from IS NULL) = (copied_number IS NULL)),
  CHECK (copied_number >= 1 AND copied_number < number)
) STRICT;
CREATE INDEX revisions_release ON revisions(release_id);
CREATE TABLE revision_configs (
  revision_id TEXT NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  digest TEXT NOT NULL,
  PRIMARY KEY (revision_id, name)
) STRICT;
CREATE TABLE revision_bindings (
  revision_id TEXT NOT NULL,
  installation_id TEXT NOT NULL,
  name TEXT NOT NULL,
  resource_id TEXT NOT NULL,
  PRIMARY KEY (revision_id, name),
  FOREIGN KEY (installation_id, revision_id) REFERENCES revisions(installation_id, id)
    ON DELETE CASCADE,
  FOREIGN KEY (installation_id, resource_id) REFERENCES resources(installation_id, id)
) STRICT;
CREATE TABLE plans (
  id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  revision_id TEXT NOT NULL,
  strategy TEXT NOT NULL,
  instance INTEGER NOT NULL CHECK (instance = 0),
  services TEXT NOT NULL,
  effects TEXT NOT NULL,
  backend TEXT NOT NULL CHECK (length(backend) BETWEEN 1 AND 1048576),
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id),
  prepared_against TEXT,
  FOREIGN KEY (installation_id, revision_id) REFERENCES revisions(installation_id, id),
  UNIQUE (installation_id, id),
  UNIQUE (installation_id, revision_id, id)
) STRICT;
CREATE TABLE plan_ports (
  plan_id TEXT NOT NULL REFERENCES plans(id),
  service TEXT NOT NULL,
  port TEXT NOT NULL,
  container_port INTEGER NOT NULL CHECK (container_port BETWEEN 1 AND 65535),
  address TEXT NOT NULL,
  host_port INTEGER NOT NULL CHECK (host_port BETWEEN 1 AND 65535),
  PRIMARY KEY (plan_id, service, port)
) STRICT;
CREATE INDEX plan_ports_binding ON plan_ports(host_port, address);
CREATE TABLE checks (
  id TEXT PRIMARY KEY REFERENCES operations(id),
  installation_id TEXT NOT NULL,
  plan_id TEXT NOT NULL,
  active_revision TEXT,
  active_plan TEXT,
  data_transition TEXT NOT NULL,
  result TEXT NOT NULL,
  checked_at INTEGER NOT NULL,
  CHECK ((active_revision IS NULL) = (active_plan IS NULL)),
  FOREIGN KEY (installation_id, plan_id) REFERENCES plans(installation_id, id),
  FOREIGN KEY (installation_id, active_revision, active_plan)
    REFERENCES plans(installation_id, revision_id, id)
) STRICT;
CREATE INDEX checks_plan ON checks(plan_id, checked_at);
CREATE TABLE changes (
  cursor INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id TEXT NOT NULL,
  object TEXT NOT NULL,
  operation_id TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE INDEX changes_project ON changes(project_id, cursor);
";

/// The runs of a Check operation while it runs (D40): one row per check
/// that ended, written when it ends; the Check's record replaces them.
/// Schema 12.
const CHECK_RUNS: &str = "
CREATE TABLE check_runs (
  operation_id TEXT NOT NULL REFERENCES operations(id),
  position INTEGER NOT NULL CHECK (position >= 1),
  run TEXT NOT NULL,
  PRIMARY KEY (operation_id, position)
) STRICT;
";

/// The networks of the Store, and operations and changes without a Project:
/// those of the Store's own objects. Schema 13.
const NETWORKS: &str = "
ALTER TABLE operations ALTER COLUMN project_id DROP NOT NULL;
ALTER TABLE changes ALTER COLUMN project_id DROP NOT NULL;
CREATE TABLE networks (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('Active', 'Deleting', 'Removed')),
  lifecycle TEXT NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id),
  updated_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE UNIQUE INDEX networks_name ON networks(name) WHERE state <> 'Removed';
CREATE TABLE plan_networks (
  plan_id TEXT NOT NULL REFERENCES plans(id),
  service TEXT NOT NULL,
  network_id TEXT NOT NULL REFERENCES networks(id),
  aliases TEXT NOT NULL,
  PRIMARY KEY (plan_id, service, network_id)
) STRICT;
CREATE INDEX plan_networks_network ON plan_networks(network_id);
";

/// What an Installation keeps between its Revisions: where its settings come
/// from, and the code its rollbacks left. Schema 14.
const SETTINGS: &str = "
ALTER TABLE installations ADD COLUMN settings TEXT NOT NULL
  DEFAULT '{\"initial\":[],\"file\":{\"values\":[],\"commit\":null,\"touched\":[]},\"waiting\":[],\"before\":null}';
ALTER TABLE installations ADD COLUMN rolled_back TEXT NOT NULL DEFAULT '[]';
";

/// Indexes for a long history: the operations of one Installation or Project
/// in the order they were stored, and the Revision each start made run, which
/// only the outcome names ([`RAN`], [`STARTED`]). Schema 15.
const HISTORY: &str = concat!(
    "
DROP INDEX operations_installation;
CREATE INDEX operations_installation ON operations(installation_id);
CREATE INDEX operations_project ON operations(project_id);
CREATE INDEX operations_ran ON operations(installation_id, ",
    ran!(),
    ") WHERE ",
    started!(),
    ";
"
);

/// Who ran a command inside a service, when, and how it ended. Schema 16; a
/// server of an earlier one does not know operations of the kind `Run` either.
const EXECS: &str = "
CREATE TABLE execs (
  position INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  service TEXT NOT NULL,
  caller TEXT NOT NULL,
  terminal INTEGER NOT NULL CHECK (terminal IN (0, 1)),
  started_at INTEGER NOT NULL,
  ended TEXT
) STRICT;
CREATE INDEX execs_installation ON execs(installation_id, position);
CREATE INDEX execs_unfinished ON execs(position) WHERE ended IS NULL;
";

/// The command each step belongs to (`StepOf`) and what a step has to say
/// beside its outcome; indexes for the Promotes that failed
/// ([`FAILED_PROMOTE`]), for the Plan each Prepare made ([`PREPARED`]) and for
/// what each removal removed. Schema 17.
const COMMANDS: &str = concat!(
    "
ALTER TABLE operations ADD COLUMN chain TEXT;
ALTER TABLE operations ADD COLUMN chain_first TEXT;
ALTER TABLE operations ADD COLUMN notices TEXT;
CREATE INDEX operations_chain ON operations(chain_first) WHERE chain_first IS NOT NULL;
CREATE INDEX operations_failed_promote ON operations(installation_id) WHERE ",
    failed_promote!(),
    ";
CREATE INDEX operations_prepared ON operations(",
    prepared!(),
    ") WHERE ",
    prepare!(),
    ";
CREATE INDEX operations_removed ON operations(\
     coalesce(json_extract(state, '$.Succeeded.result.RevisionRemoved.revision'), \
     json_extract(state, '$.Succeeded.result.ReleaseRemoved.release'))) \
     WHERE finished_at IS NOT NULL AND kind IN ('RevisionRemove', 'ReleaseRemove');
"
);

/// A Prepare removes the version it displaces, so it is in the index of the
/// removals too. Schema 18.
const DISPLACED: &str = concat!(
    "
DROP INDEX operations_removed;
CREATE INDEX operations_removed ON operations(",
    removed!(),
    ") WHERE ",
    removal!(),
    ";
"
);

/// The Revision a finished start made run, as an expression on a row of
/// `operations`; NULL when it did not succeed. A query uses the index
/// `operations_ran` only with the same text.
pub(super) const RAN: &str = ran!();
/// The operations that make a Revision run, once they finished
/// (`OperationKind::run_change`).
pub(super) const STARTED: &str = started!();
/// The Promotes that failed.
pub(super) const FAILED_PROMOTE: &str = failed_promote!();
/// The Plan a [`PREPARE`] made; NULL when it did not succeed.
pub(super) const PREPARED: &str = prepared!();
pub(super) const PREPARE: &str = prepare!();
/// The Revision or Release a [`REMOVAL`] removed; NULL when it did not
/// succeed.
pub(super) const REMOVED: &str = removed!();
pub(super) const REMOVAL: &str = removal!();

/// What moves a Store of schema N to N + 1, from [`OLDEST`] on.
const MIGRATIONS: &[(i64, &str)] = &[
    (11, CHECK_RUNS),
    (12, NETWORKS),
    (13, SETTINGS),
    (14, HISTORY),
    (15, EXECS),
    (16, COMMANDS),
    (17, DISPLACED),
];

/// Settings of every connection; WAL itself is persistent and set at creation.
pub(super) fn configure(db: &Connection) -> Result<(), StoreError> {
    db.busy_timeout(BUSY_TIMEOUT)?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "synchronous", "FULL")?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(())
}

/// The schema the database has now.
pub(super) fn version(db: &Connection) -> Result<i64, StoreError> {
    Ok(db.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Turn a new, empty database into a Store database of [`SCHEMA`].
pub(super) fn create(db: &mut Connection) -> Result<(), StoreError> {
    let mode: String = db.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Record {
            record: "database",
            reason: format!("journal mode {mode} instead of WAL"),
        });
    }
    let tx = db.transaction()?;
    tx.execute_batch(TABLES)?;
    advance(&tx, OLDEST)?;
    tx.commit()?;
    Ok(())
}

/// Move a Store of an older schema forward to [`SCHEMA`] (D1), in one write
/// transaction; a Store of this schema is left alone, any other is refused.
pub(super) fn migrate(db: &mut Connection) -> Result<(), StoreError> {
    if (OLDEST..SCHEMA).contains(&version(db)?) {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Another process may have migrated it meanwhile.
        let found = version(&tx)?;
        advance(&tx, found)?;
        tx.commit()?;
    }
    current(db)
}

/// Take every step of [`MIGRATIONS`] from schema `found` on.
fn advance(tx: &Connection, mut found: i64) -> Result<(), StoreError> {
    while let Some((_, step)) = MIGRATIONS.iter().find(|(from, _)| *from == found) {
        tx.execute_batch(step)?;
        found += 1;
        tx.pragma_update(None, "user_version", found)?;
    }
    Ok(())
}

/// Refuse a database of any other schema than [`SCHEMA`].
pub(super) fn current(db: &Connection) -> Result<(), StoreError> {
    match version(db)? {
        SCHEMA => Ok(()),
        found => Err(other(found)),
    }
}

/// Refuse a database this server neither reads nor migrates, before reading
/// anything else of it.
pub(super) fn check(db: &Connection) -> Result<(), StoreError> {
    let found = version(db)?;
    if !(OLDEST..=SCHEMA).contains(&found) {
        return Err(other(found));
    }
    let mode: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::Record {
            record: "database",
            reason: format!("journal mode {mode} instead of WAL"),
        });
    }
    Ok(())
}

fn other(found: i64) -> StoreError {
    StoreError::Schema {
        found,
        needed: SCHEMA,
    }
}
