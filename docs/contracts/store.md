# Store format

The Store format, schema 18 (14 in 0.9.0, 11 in 0.8.0). The tables, durability and repositories below
are implemented in `crates/vsdeploy-server-core/src/store`. Background: [decision 10](../decisions.md#d10-sqlite-for-store-metadata)
(SQLite through `rusqlite`, bundled), [decision 1](../decisions.md#d1-compatibility-stores-migrate-forward-from-080) (forward migrations from 0.8.0), the
invariants in [architecture](../architecture.md#failure-model-and-safety-invariants),
the models in [domain](../domain.md).

## Place

**S1.** A runtime account holds any number of named Stores, each at
`HOME/.local/share/vsdeploy/stores/NAME`, where `HOME` comes from the account
database ([decision 18](../decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)), never from the environment. A name has 1–32 bytes of lowercase
ASCII letters, digits and `-`, starting with a letter. The server resolves the
root from the name in one function and passes it on as a value; no other code
builds a Store path. The client names a Store, never a path, and the handshake
checks its ID.

Use: the environments of one application (staging, production) are
Installations in one Store, so a Release is built once and the tested image is the
one deployed. Several Stores serve unrelated groups, such as different teams or a
different backend; separate trust domains need separate runtime accounts.

Each Store has one backend, chosen at `store init` and never changed: its
Releases, Revisions and Plans hold that backend's data. The server creates one
backend instance per Store, so a backend labels and touches only that Store's
native objects.

**Stores of one runtime account are not isolated from each other.** They share
the account's files, Podman storage and user manager; Store IDs in native names
and labels keep vsd from confusing their objects, nothing more. Anything that
gains the account's authority controls every Store in it. Separate trust domains
(for example production and experiments) need separate runtime accounts.

```text
stores/NAME/
  store.sqlite3              metadata, WAL mode
  payloads/sources/SHA256    verified source archives, read-only after writing
  payloads/sets/INSTALLATION_ID/SHA256
                             configuration sets put for that Installation and not yet
                             taken by a Revision, mode 0600, never shared between
                             Installations
  payloads/configs/INSTALLATION_ID/SHA256
                             configuration files of that Installation's Revisions,
                             mode 0600; never shared between Installations, so removing
                             an Installation's directory races with nothing
  logs/OPERATION_ID.log      operation log, mode 0600: UTF-8 lines `TIME TEXT` (UTC,
                             RFC 3339 with milliseconds): notes, `$ COMMAND`, output as
                             `| LINE`, `exit N after S s`; at most 16 MiB, then one
                             truncation line and nothing more; synced to disk when
                             the operation's worker closes it
  tmp/incoming/UUID.part     the bytes of one `Put` while they arrive, owned by that
                             request: removed when it fails or its session ends, renamed
                             to the content's address when its bytes are checked;
                             one left by a killed session is collected after a day
  tmp/OPERATION_ID/…         private workspace of one operation from its acceptance
                             (a build's tmp/OPERATION_ID/ARTIFACT/, the configuration
                             set of a new Revision, configuration files being stored), mode
                             0700; removed when the operation ends
  tmp/backup-UUID/           the copy of the database a running `store backup` reads
```

Several processes use a Store at once (sessions and one worker per operation,
[decision 5](../decisions.md#d5-server-process-model)), so `tmp/` is never emptied as a whole: whoever handles an operation holds an
exclusive `flock` on its workspace, and a workspace left by a crash is removed by
the recovery of a later session, after what the operation left running has ended
([architecture](../architecture.md#operation-model)).

## Durability

- `PRAGMA journal_mode=WAL`, `synchronous=FULL`, `foreign_keys=ON`,
  `trusted_schema=OFF`; one write transaction per mutation step (invariant 4),
  started with `BEGIN IMMEDIATE` so it never fails halfway on another process's
  write; a writer waits up to 10 s (`busy_timeout`) for the lock. A failure of
  `COMMIT` itself is reported as "outcome unknown" (invariant 9).
- `store init` builds the Store in a hidden sibling directory
  (`stores/.init-NAME-UUID`) and renames it into place without replacing
  (`RENAME_NOREPLACE`), then fsyncs `stores/`; a crash never leaves a half-made
  Store under its name, and hidden leftovers are never read as a Store.
- A payload is written to `tmp/`, fsynced, renamed to its content address and the
  directory fsynced **before** the transaction that references it. Content of a
  `Put` is renamed into place, or an existing copy gets a new modification time,
  while the Store's write lock is held, which acceptance holds when it checks
  that the content is stored ([decision 28](../decisions.md#d28-content-before-intent)). A crash can
  leave an unreferenced payload, never a reference without a payload. Each session
  collects, under the write lock, sources no Release and no unfinished publish
  refers to and configuration sets no Revision took, once they are a day old
  ([decision 28](../decisions.md#d28-content-before-intent)). It also removes
  what a killed `store init`, `store backup` or `store restore` left a day ago:
  `stores/.init-NAME-UUID`, `tmp/backup-UUID` and `stores/.restore-NAME-UUID`.
- `PRAGMA user_version` holds the schema number. A server refuses a Store with
  another number ("Store schema N, this server needs M"), except an older
  schema it can migrate ([decision 1](../decisions.md#d1-compatibility-stores-migrate-forward-from-080)). A Store of schema 11
  (0.8.0) gets the tables `check_runs`, `networks` and `plan_networks`, and `project_id` of
  `operations` and `changes` may be NULL from then on; `installations` gets the columns
  `settings` and `rolled_back`. Schema 15 changes indexes: those of `operations` by
  Installation and by Project, and the one of the Revision each start made run. Schema 16 adds the table `execs`.
  Schema 17 adds the columns `chain`, `chain_first` and `notices` to `operations`, and indexes by
  the first step of a command, for the Promotes that failed, for the Plan each Prepare made and
  for what each removal removed. Schema 18 adds the version a Prepare displaced to that last index. A
  migration is one write transaction, and `store restore` of a backup of an older schema does the same to
  the restored database. A migrated Store keeps its Checks; their runs
  are read from `checks.result`, named after their services.
- Only a session whose client the server accepted, or a worker, migrates a
  Store ([decision 42](../decisions.md#d42-looking-at-a-store-changes-nothing)). A refused client, `store show`, `doctor` and
  `store backup` leave it as it is.
- Every write transaction checks the schema number again after it has the
  lock, so a process of an earlier server that is still running fails instead
  of writing into a Store a newer one migrated (servers from 0.9.0 on; one of
  0.8.0 does not check, and the changes up to schema 18 leave every row it knows as it
  is).
- A migration that changes existing rows, and does not only add tables or
  columns, must refuse a Store with unfinished operations.
- A step that is on `main` is never edited, also not before a release: a Store that a build of
  `main` moved would keep its number and lack the change. Another change takes the next number.

## Private data

Configuration files hold secrets in plain text in the first release (a vault is
deferred). Invariants, each covered by a test:

- Store directories are mode 0700 and configuration payloads 0600, owned by the
  runtime account; the database is created 0600 before SQLite opens it (its WAL
  and shared-memory files take its mode), and source archives are 0400 once
  stored. Opening a Store refuses a root that is not a directory of the runtime
  account with mode exactly 0700.
- Configuration contents never enter an operation log, an error message or a
  change record; command output that may echo them (checks) is logged only as the
  application writes it, and the person is told so.
- A configuration set lives no longer than its operation: acceptance moves it into
  the operation's workspace, which goes at every outcome. A set of an
  Installation that is being removed or was removed is refused
  ([decision 44](../decisions.md#d44-a-configuration-set-goes-with-its-push)).
- `private get` is the only way to read a configuration back.

## Backup

`vsd-server store backup NAME FILE` writes one tar archive (mode 0600, created
as `FILE.partial` and renamed without replacing): `manifest.json` (backup format
1, schema of the copied database, Store ID, SHA-256 of every other member), `store.sqlite3` (an
online copy through SQLite's backup API, consistent under WAL), the source
payloads its Releases reference, the configuration payloads its Revisions
reference and the operation logs. Operations may run meanwhile: a log is taken
up to the length it had when the backup listed it. A payload that no longer
matches its digest refuses the backup, and the archive is read back and checked
against its manifest before it gets its name. A backup that fails removes
`FILE.partial`; one that is killed leaves it, and the next backup to the same
FILE is refused until it is deleted. FILE is an absolute path, because the
server works in the home of its account. `store restore NAME FILE`
refuses an existing name, and a backup of a Store the account still has, whatever its
name: both would have one ID and control the same services. A Store whose database cannot be
read is not compared, because a restore may be there to replace it. It unpacks into a hidden `stores/.restore-NAME-UUID`,
checks every member against the manifest, the format and schema, the database and
every referenced payload, and only then renames the Store into place; the Store
keeps its ID, so Remote profiles stay valid. Native objects (images,
volumes) are not in the backup: images are rebuilt by a new publish, volume data
is the application's (deferred: managed backup).

## Encoding

**S2.** Identifiers, kinds, states and times that queries, constraints
or indexes use are typed columns (`STRICT` tables): IDs and digests in their text
form ([decision 19](../decisions.md#d19-uuids-in-the-standard-hyphenated-form)), kinds and access classes as the variant name (`ReleasePublish`,
`Mutation`), times as Unix milliseconds. Commands, operation states and results are
stored as JSON text through serde: readable with `sqlite3`, and a changed layout
fails loudly when a row is loaded, never silently as with a binary encoding.
Everything is loaded through the models' `restore`, which checks it again.

**S3.** A Release keeps the exact bytes of its `deploy/project.toml`.
Loading parses them with the one manifest parser and checks the result like any
other input; there is no second serialized form of the definition.

## Tables

The executable copy is `crates/vsdeploy-server-core/src/store/schema.rs`; change
both together. All tables are `STRICT`. Every reference
is a foreign key; a reference that must stay within one Installation is a
composite key with the Installation's ID.

```sql
CREATE TABLE store (  -- exactly one row
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  id TEXT NOT NULL,                -- StoreId
  backend TEXT NOT NULL,           -- BackendKind, fixed at init
  created_at INTEGER NOT NULL,
  config_key BLOB NOT NULL CHECK (length(config_key) = 32) -- names mounted configs
) STRICT;
CREATE TABLE projects (
  id TEXT PRIMARY KEY,             -- ProjectId
  name TEXT NOT NULL,              -- first registered name
  registered_at INTEGER NOT NULL,
  newest_sequence INTEGER NOT NULL CHECK (newest_sequence >= 1)  -- the newest Release
                                   -- number given; removals do not lower it
) STRICT;
CREATE TABLE operations (
  id TEXT PRIMARY KEY,             -- client-chosen OperationId
  project_id TEXT,                 -- NULL: an operation of the Store itself; no
                                   -- foreign key: a first publish runs before its
                                   -- Project is registered
  installation_id TEXT REFERENCES installations(id),  -- scope
  kind TEXT NOT NULL,
  access TEXT NOT NULL,
  request_digest TEXT NOT NULL,
  request TEXT NOT NULL,           -- JSON command
  state TEXT NOT NULL,             -- JSON OperationState
  cancel TEXT,                     -- JSON CancelRequest, set by a Cancel
  server_version TEXT NOT NULL,
  accepted_at INTEGER NOT NULL,
  finished_at INTEGER,
  chain TEXT,                      -- the command it is a step of: Deploy, Configure,
                                   -- Rollback or Prune; NULL for one by itself and
                                   -- in rows of schema 16 and older
  chain_first TEXT,                -- that command's first operation, as its client says
  notices TEXT                     -- JSON array of Notice; NULL when there is none
) STRICT;
CREATE INDEX operations_chain ON operations(chain_first) WHERE chain_first IS NOT NULL;
-- One running operation per Installation (invariant 3); Cancel must reach it.
CREATE UNIQUE INDEX operations_busy ON operations(installation_id)
  WHERE finished_at IS NULL AND installation_id IS NOT NULL AND kind <> 'Cancel';
CREATE INDEX operations_unfinished ON operations(accepted_at) WHERE finished_at IS NULL;
-- In the order of acceptance: the pages of `operation list`.
CREATE INDEX operations_installation ON operations(installation_id);
CREATE INDEX operations_project ON operations(project_id);
-- The Revision each finished start made run, which only its outcome names.
CREATE INDEX operations_ran ON operations(installation_id,
  coalesce(json_extract(state, '$.Succeeded.result.Promoted.selection.revision'),
           json_extract(state, '$.Succeeded.result.Selection.revision')))
  WHERE finished_at IS NOT NULL AND kind IN ('Promote', 'Start', 'Restart');
-- The failed Promotes: which Revision did not come up.
CREATE INDEX operations_failed_promote ON operations(installation_id)
  WHERE kind = 'Promote' AND json_extract(state, '$.Failed') IS NOT NULL;
-- The Prepare that made each Plan: the history names the Revision of a Plan that is gone.
CREATE INDEX operations_prepared ON operations(json_extract(state, '$.Succeeded.result.Prepared.plan'))
  WHERE finished_at IS NOT NULL AND kind = 'Prepare';
-- What each removal removed: the history names Revisions and Releases that are gone.
CREATE INDEX operations_removed ON operations(
  coalesce(json_extract(state, '$.Succeeded.result.RevisionRemoved.revision'),
           json_extract(state, '$.Succeeded.result.ReleaseRemoved.release')))
  WHERE finished_at IS NOT NULL AND kind IN ('RevisionRemove', 'ReleaseRemove');
CREATE TABLE releases (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  sequence INTEGER NOT NULL CHECK (sequence >= 1),  -- its number in the Project:
                                   -- publication order (downgrade guard)
  source_kind TEXT NOT NULL CHECK (source_kind IN ('directory', 'git')),
  git_commit TEXT CHECK ((source_kind = 'git') = (git_commit IS NOT NULL)),
  package TEXT NOT NULL,           -- SHA-256 of payloads/sources/…
  manifest BLOB NOT NULL,          -- exact project.toml bytes
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE UNIQUE INDEX releases_project ON releases(project_id, sequence);
CREATE TABLE images (  -- one native image per content
  content TEXT PRIMARY KEY,        -- content digest reported by the backend
  image TEXT NOT NULL UNIQUE,      -- the one native image ID of that content
  created_by TEXT NOT NULL REFERENCES operations(id)  -- the publish that made it
) STRICT;
CREATE TABLE release_artifacts (
  release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
  name TEXT NOT NULL,              -- LogicalName
  content TEXT NOT NULL REFERENCES images(content),
  PRIMARY KEY (release_id, name)
) STRICT;
CREATE INDEX release_artifacts_content ON release_artifacts(content);
CREATE TABLE builds (  -- what earlier builds produced
  key TEXT PRIMARY KEY,            -- build key reported by the backend
  content TEXT NOT NULL REFERENCES images(content) ON DELETE CASCADE
) STRICT;
CREATE INDEX builds_content ON builds(content);
CREATE TABLE release_starts (  -- the last start of a Revision of the Release
  release_id TEXT PRIMARY KEY REFERENCES releases(id) ON DELETE CASCADE,
  started_at INTEGER NOT NULL,
  started_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE TABLE installations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  name TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('Active', 'Deleting', 'Removed')),
  lifecycle TEXT NOT NULL,         -- JSON Lifecycle
  prepared_revision TEXT,          -- a Selection: Revision and Plan
  prepared_plan TEXT,
  active_revision TEXT,
  active_plan TEXT,
  run_intent TEXT NOT NULL,
  baseline INTEGER CHECK (baseline >= 1),  -- ReleaseSequence a Promote is compared with
  latest_revision TEXT,            -- the newest Revision that is not removed
  attention TEXT,                  -- JSON Attention
  created_by TEXT NOT NULL REFERENCES operations(id),
  updated_by TEXT NOT NULL REFERENCES operations(id),
  newest_number INTEGER CHECK (newest_number >= 1),  -- the newest RevisionNumber given;
                                   -- removals do not lower it
  settings TEXT NOT NULL DEFAULT …,  -- JSON SettingsOrigin: the first values, what a file delivered
  rolled_back TEXT NOT NULL DEFAULT '[]',  -- JSON: package digests older code replaced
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
-- Names are unique among a Project's Installations that are not removed.
CREATE UNIQUE INDEX installations_name ON installations(project_id, name)
  WHERE state <> 'Removed';
CREATE TABLE resources (
  id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  name TEXT NOT NULL,              -- LogicalName
  spec TEXT NOT NULL,              -- JSON ResourceSpec (storage, management)
  state TEXT NOT NULL,             -- JSON ResourceState
  UNIQUE (installation_id, name),
  UNIQUE (installation_id, id)
) STRICT;
CREATE TABLE revisions (
  id TEXT PRIMARY KEY,
  installation_id TEXT NOT NULL REFERENCES installations(id),
  release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE RESTRICT,
  number INTEGER NOT NULL CHECK (number >= 1),  -- RevisionNumber
  settings TEXT NOT NULL,          -- JSON InstallationSettings (ports, connections, aliases)
  derived_from TEXT,               -- the Revision it was made over; no foreign key
  copied_from TEXT,                -- the Revision a copy repeats; no foreign key
  copied_number INTEGER,           -- its RevisionNumber, readable after it is removed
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
  name TEXT NOT NULL,              -- ConfigName
  digest TEXT NOT NULL,            -- payloads/configs/INSTALLATION_ID/DIGEST
  PRIMARY KEY (revision_id, name)
) STRICT;
CREATE TABLE revision_bindings (
  revision_id TEXT NOT NULL,
  installation_id TEXT NOT NULL,
  name TEXT NOT NULL,              -- LogicalName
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
  strategy TEXT NOT NULL,          -- JSON Strategy
  instance INTEGER NOT NULL CHECK (instance = 0),
  services TEXT NOT NULL,          -- JSON: name -> on_change, depends_on, digest by part
  effects TEXT NOT NULL,           -- JSON: name -> ServiceEffect, what its Promote does
  backend TEXT NOT NULL CHECK (length(backend) BETWEEN 1 AND 1048576),  -- BackendPlan: the backend's JSON, at most 1 MiB
  created_at INTEGER NOT NULL,
  created_by TEXT NOT NULL REFERENCES operations(id),
  prepared_against TEXT,           -- the Plan active when it was prepared
  FOREIGN KEY (installation_id, revision_id) REFERENCES revisions(installation_id, id),
  UNIQUE (installation_id, id),
  UNIQUE (installation_id, revision_id, id)
) STRICT;
CREATE TABLE plan_ports (
  plan_id TEXT NOT NULL REFERENCES plans(id),
  service TEXT NOT NULL,           -- LogicalName
  port TEXT NOT NULL,              -- port name
  container_port INTEGER NOT NULL CHECK (container_port BETWEEN 1 AND 65535),
  address TEXT NOT NULL,           -- host IP address
  host_port INTEGER NOT NULL CHECK (host_port BETWEEN 1 AND 65535),
  PRIMARY KEY (plan_id, service, port)
) STRICT;
CREATE INDEX plan_ports_binding ON plan_ports(host_port, address);
CREATE TABLE checks (
  id TEXT PRIMARY KEY REFERENCES operations(id),  -- CheckId: the Check operation
  installation_id TEXT NOT NULL,
  plan_id TEXT NOT NULL,
  active_revision TEXT,            -- the active Selection when checked
  active_plan TEXT,
  data_transition TEXT NOT NULL,   -- 'ApplicationManaged'
  result TEXT NOT NULL,            -- JSON CheckResult: every check as it ran
  checked_at INTEGER NOT NULL,
  CHECK ((active_revision IS NULL) = (active_plan IS NULL)),
  FOREIGN KEY (installation_id, plan_id) REFERENCES plans(installation_id, id),
  FOREIGN KEY (installation_id, active_revision, active_plan)
    REFERENCES plans(installation_id, revision_id, id)
) STRICT;
CREATE INDEX checks_plan ON checks(plan_id, checked_at);
CREATE TABLE check_runs (
  operation_id TEXT NOT NULL REFERENCES operations(id),  -- the Check operation
  position INTEGER NOT NULL CHECK (position >= 1),       -- 1 for the first check
  run TEXT NOT NULL,               -- JSON CheckRun, written when the check ends
  PRIMARY KEY (operation_id, position)
) STRICT;
CREATE TABLE networks (  -- networks of the Store, joined by services of any Installation
  id TEXT PRIMARY KEY,             -- NetworkId
  name TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('Active', 'Deleting', 'Removed')),
  lifecycle TEXT NOT NULL,         -- JSON Lifecycle
  created_by TEXT NOT NULL REFERENCES operations(id),
  updated_by TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE UNIQUE INDEX networks_name ON networks(name) WHERE state <> 'Removed';
CREATE TABLE plan_networks (
  plan_id TEXT NOT NULL REFERENCES plans(id),
  service TEXT NOT NULL,           -- LogicalName
  network_id TEXT NOT NULL REFERENCES networks(id),
  aliases TEXT NOT NULL,           -- JSON: the names it has there
  PRIMARY KEY (plan_id, service, network_id)
) STRICT;
CREATE INDEX plan_networks_network ON plan_networks(network_id);
CREATE TABLE execs (  -- who ran a command inside a service, never which command
  position INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,         -- ExecId, also the mark on its processes
  installation_id TEXT NOT NULL REFERENCES installations(id),
  service TEXT NOT NULL,           -- LogicalName
  caller TEXT NOT NULL,            -- JSON Caller: the login, and what the client calls itself
  terminal INTEGER NOT NULL CHECK (terminal IN (0, 1)),
  started_at INTEGER NOT NULL,
  ended TEXT                       -- JSON Ended { at, how }; NULL while it runs
) STRICT;
CREATE INDEX execs_installation ON execs(installation_id, position);
CREATE INDEX execs_unfinished ON execs(position) WHERE ended IS NULL;
CREATE TABLE changes (
  cursor INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id TEXT,                 -- NULL for an object of the Store
  object TEXT NOT NULL,            -- JSON ChangedObject
  operation_id TEXT NOT NULL REFERENCES operations(id)
) STRICT;
CREATE INDEX changes_project ON changes(project_id, cursor);
```

### Configuration key and Plans

- `store.config_key` holds 32 random bytes made by `store init`, the key of
  the names of mounted configuration files ([server](../server.md#backend-port)). It is in the backup with the database and never leaves the server.
- `installations` refers to `plans` for its prepared and active selection,
  so a selection always names a Plan of its own Installation and Revision.
  The reference between the two tables is circular, which SQLite allows
  because keys are checked when rows are written.
- `BackendPlan` is UTF-8 JSON text written by the backend and opaque to the
  core, so a Plan can be read with `sqlite3` like other records (S2).
- The host bindings a Plan publishes are rows of `plan_ports`, so Prepare
  finds a binding another Installation uses with one query. The networks its
  services join are rows of `plan_networks`: the members of a network are those
  of active and prepared Plans. Settings written before 0.9.0 have no
  `connections` and no `aliases` and read as none.
- Plans and Checks are removed with their Revision or their Installation
  (below); no other cleanup exists yet ([extensions](../extensions.md)).
- Changes (S4): a Plan is announced like other objects; a Check by its
  operation's row, whose outcome carries the result.

### Images and builds

- `images` holds one row per content digest (layers and configuration without
  vsd's labels) with the native image that holds it and the publish that made
  it; `release_artifacts` references the content, so Releases of equal
  content share one image ([decision 22](../decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)).
- A publish uses the recorded image of a built content while the host still
  has it (`Artifacts::list`); otherwise it records its new image for that
  content, which every Release of it then uses. Both happen in the
  transaction that inserts the Release.
- `builds` maps a build key (the digest of what a build reads, computed by
  the backend) to the content it produced; several keys may name one content
  ([decision 24](../decisions.md#d24-a-build-whose-inputs-did-not-change-is-not-run-again)). A publish passes the backend the keys whose image the host has; an
  artifact whose key is among them is not built. The transaction that
  records the Release refuses a reused image whose `images` row is gone (a
  Release removal deleted it meanwhile) and records the key of every built
  artifact, replacing an earlier content of the same key.
- Images go by reachability: the transaction that deletes a Release deletes
  the `images` rows no `release_artifacts` row references, and their `builds`
  rows with them. The collection at the start of every publish and after
  every Release removal removes the Store's labelled native images that no
  `images` row names and that no unfinished operation built; it reads the
  native list before the records, so an image recorded meanwhile is kept.
  It also has the backend protect the images that are recorded from cleanups other than vsd's
  (`Artifacts::protect`).

### What operations record

What an operation's answer shows ([decision 25](../decisions.md#d25-a-finished-operation-answers-with-what-it-did)) and nothing else records:

- `checks.result` is every check as it ran: name, service, command, outcome,
  duration and the newest 4 KiB of its output, cleaned of terminal control
  sequences, and the names of every declared check.
- `check_runs` holds the same runs one by one while the Check works: each
  is written in its own transaction when its check ends, so a Check that
  fails, is interrupted or still runs shows the checks that ended
  ([decision 40](../decisions.md#d40-a-check-is-named-recorded-as-it-ends-and-shown-when-it-fails)). The rows go when the Check's Installation is
  removed.
- `plans.effects` is what a Promote of the Plan does to each service and why,
  recorded when the Plan was prepared against the Plan then active
  (`plans.prepared_against`, which may be removed since), so it is shown
  later as it was ([decision 37](../decisions.md#d37-a-deploy-records-what-it-does-to-each-service)).
- `execs` has a row for each command of `vsd exec`, written before the command starts and completed at
  its end. An Installation keeps its newest 1000. The command itself is not in it, since its
  words may hold a password; they are on no log either. No change entry announces a row.
- A `Run` keeps its command in the journal and its output in the operation log, as every operation.
- `release_starts` is the last successful Promote, start or restart of a
  Revision of the Release, written in that operation's last transaction.
- The results in `operations.state`: a Prepare records the volumes it
  created, a Promote the effects of its Plan, and the removals what they
  removed, since their objects are gone afterwards.

A Release's `sequence` is its number in its Project: one more than the
Project's `newest_sequence`, which the publishing transaction raises with it
and which never goes down, so a number is not given again after its Release
is removed ([decision 35](../decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)).

Lifecycles kept by these tables:

- **Release removal.** `release remove` deletes the Release and the images no
  other Release references in the transaction that checks that no Revision
  uses it (invariant 7); the collection then removes those images natively. An
  interruption or a failed native removal leaves them to the next collection.
- **Revision.** `RevisionCreate` checks every rule on a read snapshot first, so a
  refused one stores nothing; it then stores each file under
  `payloads/configs/INSTALLATION_ID/` before the transaction that inserts the
  resources it reserves, the Revision with its configs and bindings, and the
  Installation's new `latest_revision`, in that order.
- **Revision removal.** `revision remove` refuses the active Revision, and
  a prune also the prepared one. One transaction moves `latest_revision` to the newest other
  Revision when it named the removed one, then deletes the Checks of the
  Revision's Plans and the Checks that name one of them as running when they
  were made, the Plans with their ports and networks, the configs and bindings, and the
  Revision. Afterwards the configuration payloads no remaining Revision uses
  are deleted, and the backend keeps only the mounted copies of the remaining
  Revisions' configs. The names of those copies come from the files' content,
  which is read before the transaction: a file that cannot be read refuses the
  removal and nothing changes. What to keep is computed from what the records
  still hold, so any later removal finishes an interrupted one; no intermediate
  state is stored. Resources stay: their data belongs to the Installation.
- **Installation removal.** `Deleting` is recorded first and blocks every other
  operation and every `Put` of a configuration set. Then the Installation's
  native objects, its configuration directory and the sets no Revision took are
  removed (already absent counts as done), and the last
  transaction deletes its Revisions and resources and keeps the row as
  `Removed`, so its Releases can be removed and no configuration stays on disk.
  Native objects are units, containers, its own networks and volumes; a network
  of the Store stays
  ([server](../server.md#backend-port), removal).

## Changes

**S4.** A change record is a notification, not a copy: it names the object and
the operation that wrote it, and the client reads the object again (`NotFound`
means removed). One rule, applied by the write transaction itself rather than by
handlers:

- every transaction appends one row per object it inserts, updates or deletes
  (Release, Installation, Revision, Plan, network) and one `Operation` row whenever it
  writes an operation's state: acceptance, each phase, the outcome;
- an object appears once per transaction; object rows come before the
  operation's row, so a client that sees an outcome also sees what it wrote;
- a Project registration has no row of its own: the Release published with it
  announces it;
- the table is append-only in the first release (cleanup is deferred).

`Changes { since }` reads `cursor > since` of one Project.

## Bootstrap

`vsd-server store init NAME --backend KIND` creates the directory and the
database with a new Store ID and the backend kind, and refuses an existing name.
It is a bootstrap command, not an operation, and prints the Store ID for the
Remote profile. `vsd-server store show NAME` prints ID, backend and the schema the
Store has now, without changing anything; `vsd-server store list` prints the names. These print one JSON
document, `StoreFacts` or `StoreNames` of `crates/vsdeploy-protocol/src/bootstrap.rs`.
Every command of `vsd-server` takes the runtime account from the account database,
refuses to run as root and changes into the account's home first ([decision 18](../decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)). `vsd-server session
--store NAME` serves one Store per session and refuses an unknown name.
