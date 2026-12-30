# Decisions

Short records of decisions that shape the project. Each entry says what was decided,
why, and what follows. Change a decision by editing its entry (status and
reason); Git keeps the history. Status values: **Accepted**, **Proposed**,
**Superseded**. Code comments refer to entries by their number, such as `D3`.
Numbers are not given again: D45, D48, D49 and D53 were never used.

## D1. Compatibility: Stores migrate forward from 0.8.0

**Accepted**. 0.8.0 is the compatibility baseline. A later release that
changes the Store's schema migrates Stores written by earlier releases
forward and documents the upgrade. Every other published format (the
manifest, Remote profiles, local state, CLI JSON) carries a schema number; a
release that changes one says how to upgrade. Client and server versions stay
equal. Between releases the version carries a `-dev` suffix, so a build
between releases never reports the version of a release whose formats it does
not speak. The version only names a build; `vsd` and `vsd-server` also
compare the protocol number before they trust each other. Correctness, authorization and crash safety are never relaxed for
compatibility.

Consequence: the bytes each release writes, from 0.8.0 on, are kept as fixtures
in `fixtures/compatibility/VERSION/`, and every migration is tested against them.
[Release qualification](native-testing.md#release-qualification)

## D2. Design lives in a few documents

**Accepted**. The design is described by [architecture](architecture.md),
[domain](domain.md) and this file, not by per-subsystem plans.

## D3. One adapter per boundary, validation once at the edge

**Accepted**. Every external boundary (project directory, local vsd
state, user-supplied files, wire protocol, Store, native backend) has exactly one
adapter. Reading is `bytes → parse → validate → model`; writing is
`model → encode → atomic write`. Inside the core only typed models circulate; no raw
dictionaries, wire types or paths. Rules live in the model or the use case that owns
them, not in persistence code.

## D4. A Rust server with shared crates

**Accepted**. The server is a Rust binary in the same workspace as the client.
Domain models, IDs, the project manifest parser and the protocol are defined once
in shared crates and used by both client and server. No rule (manifest, patterns,
receipts, framing) exists twice, and the type system enforces D3. The server
ships as one static binary; the host needs no language runtime.
Backends are separate crates behind one port crate (`vsdeploy-backend`);
Podman/Quadlet is one of them (`vsdeploy-backend-podman-quadlet`). Layout in
[server](server.md).

## D5. Server process model

**Accepted**. A detached worker per operation: a session accepts and records an
operation and starts `vsd-server worker` through a `Launcher`; the worker runs the
pipeline and exits. Operations are crash-only, so a lost worker means
`Interrupted`, never an inconsistent Store. The first release has one launcher, a
transient unit of the runtime account's user manager offered by the Podman/Quadlet
backend, and requires linger. The daemon's specific advantages were mostly
deferred features, while it added critical invariants (single instance, memory
equal to disk) and a Store-wide blast radius. Comparison and experiments:
[architecture](architecture.md#server-process-model).

Still settled: the server side is reached only by starting `vsd-server` as the
runtime account with its standard input and output as the channel, over SSH
directly or through `sudo -n -u RUNTIME` (D18; how a transport and a launch
combine: D38); any local socket lives in a private directory with a
peer-credential check; there is no TCP listener; operations survive the client
connection.

## D6. The core does not depend on systemd

**Accepted**. The core and the lifecycle of the
vsd server process never require systemd. A backend may use systemd and its
mechanisms; the Podman/Quadlet backend does, and may use it to contain and observe
its own native work (for example to guarantee that no child process keeps
changing state after an interruption). The core only asks the backend whether an
operation's native work is quiescent.

## D7. Operations are tickets

**Accepted** (direction). The client generates the operation ID and
records it locally before sending. A mutation returns *accepted* with that ticket;
progress is a stream that can be left and re-joined; the final outcome is a separate
fact available by ID. Request/response stays honest: "accepted" and "finished" are
two different answers.

## D8. One operation pipeline in the client

**Accepted** (direction). Every operation is a type that declares its
properties next to its definition (query or mutation, access class, scope, output
model, encoding and decoding). One fixed pipeline executes all of them; steps are
selected by those properties. No per-operation knowledge in scattered `match`
statements, and no pluggable middleware chain.

## D9. Scope of the first release

**Accepted**. Keep the full
Project / Release / Installation / Revision / Config / Resource model.
Configuration is sent as a whole set from the working copy
(`RevisionCreate`). One domain rule creates every Revision and guards its base
number (D29). Deploy keeps separate Prepare, Check and Promote
with one strategy (Replace). Check and Promote refer to the prepared Plan ID.
Promoting a Release older than the Installation's baseline requires an explicit
downgrade (D36, `--allow-downgrade`). Live log follow is included.
Deferred items and their hooks are in
[extensions](extensions.md).

The reduced server Draft (create, put, remove, show, list,
private get, commit; Draft generation) moved to the next stage. Why: a whole set
from the working copy needs no server-side editing state and no Draft commands
in the protocol, and gives the same immutable Revisions; the Draft, when it
comes, commits through the same rule.

## D10. SQLite for Store metadata

**Accepted**. Store records (Releases,
Installations, Revisions, operations, changes) live in SQLite through `rusqlite`
with the bundled, statically linked library; large payloads (sources, config
snapshots, logs) stay files written before the transaction that references them.
Why: transactions with honest fsync, access from several processes, foreign keys
and unique indexes that enforce invariants 3 and 8 inside the database, and
queries for lists, change polling and cleanup. Pure-Rust embedded stores (redb,
fjall, sled, LMDB bindings) are key-value only, so these rules would move back into
code; a Rust rewrite of SQLite was not production-ready when this was decided.
Cost: an embedded C dependency and records that are not readable with `cat`
(a `vsd-server store dump` command can cover inspection later).

## D11. Only the client chains operations

**Accepted**. Shortcuts such as "publish and redeploy" or a deployment
group are sequences of ordinary operations run by the client. A server operation
may be complex (for example a future blue/green deploy with several phases), but it
is always one operation of one Installation.

## D12. Several servers are aggregated by the client

**Accepted**. Each server has its own Store. A CLI or TUI that shows
several servers holds one session per server. No server-to-server operations.

## D13. Configurable session authorization

**Accepted** (direction). One SSH + sudo authorization opens a session.
The server enforces a configurable policy: a session lifetime and/or a separate
approval for chosen operation classes. The exact policy shape is open.

## D14. Native names reserve an instance component

**Accepted**. Names of native runtime objects (containers, units,
targets) are derived only from IDs and include an instance component after the
Installation ID; the first release always uses instance `0`. Installation-level
objects that hold data or shared infrastructure (volumes, networks) carry no
instance component: they belong to the Installation, not to one runtime copy.
Names never contain Revision or Plan IDs. Why: later strategies (blue/green,
rolling, canary) run a second copy without renaming running objects, and an
unchanged service keeps its name across deploys. The exact format is defined by
each backend.

## D15. Per-service definition digests

**Accepted**. A Plan lists its services, each with a service definition
digest computed by the backend from everything that affects the running service
(image digest, normalized unit, mounted configuration content, environment,
volume bindings, dependencies) and never from Plan or Revision IDs. Mounted
configuration files are named by a keyed digest of their content (HMAC-SHA256 with the Store's key, so a shown Plan never reveals the
digest of a short secret), so unchanged configuration gives the same path. Running containers and units carry the digest as a label, not
the Plan ID, and observation reports the digest each service runs with.
Why: a later selective strategy can restart only services whose digest changed;
already now status can show services that run an outdated definition, and
Prepare can detect a changed dependency service.

The image part of the digest is the image's content (its
layers and its configuration without the labels vsd adds), not the image ID.
Every build labels its image with its Release and operation, so the image ID
changes with every publication even when nothing else does; the digest
leaves these labels out for that reason. The backend reports each service's digest by part
(image, configuration, the rest of the definition), so a refusal can name what
changed.

## D16. Superseded

**Superseded** by D1.

## D17. Protocol messages are Rust types, not Protobuf

**Accepted** (direction). Both sides are Rust and released together, so
the protocol is a set of Rust enums and structs in `vsdeploy-protocol`, encoded with
`serde`. Frames keep a length prefix and carry a frame kind; binary payloads
(uploads, downloads, log bytes) travel as raw chunk frames, never inside encoded
messages. Client and server must have the same protocol version; a mismatch is a
clear error at session start. Messages are encoded with **`postcard`** (compact,
serde-based, stable 1.0 wire format). It is not self-describing, so a changed
message layout is only safe because versions must match; a frame decoder for
debugging (a command or a logging mode) is part of the protocol crate. Removes the
external `protoc` dependency and the generated code.

## D18. Server access: SSH as the runtime user, or `sudo -n`

**Accepted**. Two access modes:

- **direct**: SSH with a key straight to the runtime account;
- **sudo**: SSH to an administrator account and `sudo -n -u RUNTIME` (a NOPASSWD
  rule limited to the server binary).

A password-prompt bridge (separate PTY channel, descriptor passing) is
planned ([extensions](extensions.md)). Note: a runtime account with a `nologin`
shell cannot run commands over direct SSH. It either uses the sudo mode, or gets a
shell that only runs the server (for example the server binary as a restricted
login shell, like `git-shell`, together with `restrict` in `authorized_keys`).
A non-standard home directory is not a problem.

Host requirements and server behavior, whatever the host:

- sudo mode needs a narrow NOPASSWD rule: the administrator may run only the
  server binary, and only as the runtime account (not root);
- the server never relies on the environment or working directory passed by sudo
  or SSH: at start it takes `HOME` from the account database, changes into a
  directory it owns, and lets the backend set what the backend needs (for
  Podman/Quadlet: `XDG_RUNTIME_DIR=/run/user/UID` and the user bus address);
- a backend that needs a running user manager (Podman/Quadlet does) checks for it
  at start and reports a clear error, for example when linger is disabled.

## D19. UUIDs in the standard hyphenated form

**Accepted**. Every UUID is written in the standard lowercase
hyphenated form (`123e4567-e89b-12d3-a456-426614174000`) in the CLI, protocol,
Store, files and native names. Native names embed full UUIDs, never truncated
parts. A frontend may later display abbreviations, resolved to full IDs by the
client before a request is sent.


## D20. Services are described by a neutral schema

**Accepted** (direction). A service is described in the common part
of the Project definition by typed fields with the names Compose uses where the
meaning matches (ports, environment, health check, read-only root, added
capabilities, limits); the backend generates its native files completely. Raw
native templates with placeholders are not accepted.
Why: accepting an open native format and refusing its unsafe parts is an
allowlist of keys and values, that is a schema anyway, written in a foreign
syntax and checked after the fact, against D3. A typed schema is safe by
construction (isolation by default, relaxations explicit), reports errors at
`vsd project check`, lets vsd analyse a definition (image `VOLUME` paths covered
by resources, published ports, health checks), and serves a second backend
unchanged.

Rules: a field enters the schema only for a concrete need ("what breaks without
it"); a backend's own section holds an allowlist of extra
native keys per service, each value literal (D50), as the way out for rare
options; the generated native files stay readable, so a Plan can be shown and
used without vsd. Cost: a schema users learn instead of a standard, and every
field implemented by every backend or refused
([backend port rules](server.md#backend-port)). The fields are in
[project](contracts/project.md#manifest-schema-4).

## D21. Live logs and operation progress by polling with a cursor

**Accepted**. `logs --follow`, watching an operation (`vsd operation log --follow`) and the
progress a waiting command prints are polled: the client repeats a query, about
once a second, that returns what came after a cursor. For application logs the
cursor is an opaque token the backend issues with each answer: the client and
the core only carry it back, the backend alone gives it meaning and validates it
when it returns (D3), refusing one it cannot use, so the client starts again
from the tail. When the entry a cursor names is gone (journal rotation), the
backend answers from the oldest entry it has and marks the gap. For an operation
the cursor is a byte offset of its operation log, which the core owns, answered
together with the operation's state. The server session stays synchronous: no
push streams, no async runtime on the server, no stream control in the protocol.
The operation log is a private read, because build output can print anything.

Why: the protocol already observes progress by polling (`Status`, `Changes`);
one mechanism serves follow, watch, waiting commands and the TUI; a cursor
survives a dropped SSH connection without losing or repeating lines; vsd has no
resident daemon, and a poll is one short native log read or file read. An opaque
token keeps the protocol free of any backend's log model and still continues
exactly; a neutral time cursor would repeat or lose entries that share a
timestamp. Cost: about a second of latency and one native log read per poll and
viewer. Considered: the whole session on tokio and a synchronous session with one thread per stream; both
need a shared writer, stream closing and back-pressure for slow clients.

## D22. Artifacts are content-addressed objects of the Store

**Accepted**. An image is identified by its
content (layers and configuration without vsd's labels, as D15 already
compares it). The Store keeps one native image per content and records which
Releases reference it; Releases reference images, they do not own them.

- A publish that builds an image whose content the Store already has records
  the existing image and discards the new one. A registry image
  (`image = "REF@sha256:…"` in the manifest) is pulled and recorded without a
  build.
- Every native image the Store records has a name, `localhost/vsdeploy/STORE_ID:IMAGE_ID`, so that
  `podman image prune` does not take the image of an earlier or stopped Release for an unused
  one. The name follows from the ID, so an image never gets a second one. It is only a
  protection: vsd finds its images by label and ID. A publish names the images it builds, and the collection
  names those of older versions.
- Native images carry the Store's label and the building operation's, no
  Release label. An image goes when no Release references it any more: the
  transaction that deletes a Release decides that from the records, and the
  native removal after it is computed from what remains (as for Revision
  configuration files, invariant 7). Images no record names and no unfinished
  operation built (a failed or interrupted publish, the copy a deduplicated
  publish built) go at the collection that starts every publish and follows
  every Release removal.
- An unchanged service therefore renders a byte-identical unit in every
  Release. `start` never replaces `Image=` in a running unit.

Why: a dependency service outlives Releases, but its image was owned by one.
The core compared images by content (D15) while units ran images by
Release-owned ID, so records and the host disagreed: an unchanged dependency
made Promote fail, then, once allowed, kept running on an old Release's image
while its unit named the new one, and removing that old Release failed with
the image in use. Every comparable system keeps artifacts by content or digest
and collects them by reachability (Docker and Compose image IDs and `prune`,
Kubernetes image garbage collection, the Nix store); none ties an image's life
to a release. Considered: reusing the active Plan's image ID for an unchanged
dependency (the Plan would point at another Release's image, so that Release
would need an invisible use record), and keeping that exception with a guard
against removing an image in use (records and host keep disagreeing, and the
"same definition" rule lives in two places).

## D23. What a deploy does to each service

**Accepted**. Replaces `role = "dependency"` and
`--restart-dependencies`.

1. **A deploy replaces exactly the services whose definition digest changed
   (D15), those that are new or dropped, and every service that `depends_on`
   one of them**, as Compose does. With D22 an unchanged digest means the same
   image, configuration and unit, so nothing else would run differently. The
   rule is `Plan::replaced`; Promote stops those services of the running Plan
   and starts every service of the new one (the unchanged ones keep running).
2. **Each service has an update policy for a changed definition**,
   `on_change = "restart" | "confirm"` (default `restart`). With `confirm`,
   Prepare refuses a Plan that would replace the service (changed, dropped,
   or a service it depends on changed) until it is named with
   `--restart SERVICE` (repeatable, on `prepare`, `promote` and `deploy`). The
   names are part of the Plan's strategy, and Promote repeats them; a Promote
   that names any is destructive. A name that is no service of the
   Installation is refused. A later `defer` (install the new definition, keep
   the old process until an explicit restart, as Kubernetes `OnDelete` or
   NixOS `restartIfChanged = false`) fits the same field.

How a changed service is replaced (stop first, later start first or another
instance) stays the
strategy's, and whether a service may run twice at once (needed by blue/green)
is a separate property for later. Names considered for part 2: `update =
"restart" | "manual"`, `restart = "on-change" | "confirm"`; `pin` collides with
`pull = "pinned"`. `on_change` was chosen because it says when the policy
applies and leaves room for `defer`.

## D24. A build whose inputs did not change is not run again

**Accepted**. The
manifest does not change.

Buildah's layer cache alone makes an unchanged build fast and, when every layer
is reused, D22 then records the existing image; but the build still runs, the
cache is not a record (removing an image removes its cached parents), and it
gives no way to force a fresh build when a `RUN` step should fetch something new.
So the Store records what each build read:

- **Build key.** Before building, the backend computes a digest of what a
  build reads: a recipe version constant, the artifact's `file` and
  `context`, the Containerfile text with every base image resolved to its ID
  (with `pull = "pinned"` without network; with `refresh` the pull that
  resolves the tag, as today), and the path, mode and digest of every
  snapshot file under the context, taken from the source inventory. Build
  limits (`memory`, `cpus`, `timeout`) do not change the result and are not
  in it. For `image = "REF@sha256:…"` the key is the reference. A
  Containerfile with `ADD` of a URL reads something no key covers, so its
  artifact has no key and is always built.
- **Store.** `builds (key TEXT PRIMARY KEY, content TEXT NOT NULL REFERENCES
  images(content) ON DELETE CASCADE)`. Several keys may name one content.
  Rows go with their image at the collection of D22.
- **Port.** No new method: `BuildRequest` gains `reuse`, the recorded keys
  whose image the host has (read by the core from the table and
  `Artifacts::list`), and `build` answers the key with the identity and
  whether it reused one. On a hit it runs no build and no pull of a
  registry image. The core records the key with the Release.
- **CLI.** `vsd release publish --no-cache` ignores recorded keys and passes
  `--no-cache` to the build, for a `RUN` whose result should change although
  its text did not (`apt-get upgrade`, an unpinned `pip install`), as
  `docker build --no-cache` does.
- The publish log names each artifact as built or reused, with the operation
  that built the reused image.

The same scheme is what Nix (input-addressed store paths), Bazel (action
cache) and BuildKit (cache keys from instructions and file checksums) do. It
also prepares builds outside the server (extensions, "Other backends and
artifact sources"): a client can compute the key and upload only images the
server does not have.

Considered: buildah's layer cache alone (no change); a key computed by the
core from the manifest and inventory without resolving base images (no port
change, but only `pull = "pinned"` artifacts could be reused, and the
examples' application images use `refresh`); keying by the whole source
archive (any change to any file rebuilds every artifact).

## D25. A finished operation answers with what it did

**Accepted**.

The client polls `Status` in the session that submitted the operation; the
last answer is the result. Results held IDs only, and some of what a person
needs was not stored at all: the output of a failing check, which services a
Plan replaces, which volumes a Prepare created, what a removal removed, which
publish made an image, when a Release last ran.

- **Store what only the operation knows**, in the record it belongs to: each
  check run with its newest output (the backend keeps the newest lines a
  command logged, `NativeCommand::keep_log_tail`); the Plan active at Prepare
  (`plans.prepared_against`); the operation that made an image
  (`images.created_by`); the last start of a Release (`release_starts`); and
  in the result: the volumes a Prepare created, the services a Promote
  replaced, the snapshot of what a removal removed.
- **Answer with the objects, not their IDs**: `OperationView.detail`, built
  by the server from the records when it answers `Accepted` or `Status`, with the views the
  queries of those objects use (one model per object). Lists of operations
  carry the Installation's name and no detail. A later `operation show` gives
  the same answer, since the records are immutable; an object removed since
  is `Gone`. What a Prepare and a Promote do to each service is recorded with
  the Plan and the result, not compared again when it is shown (D37).
- **Lists carry what their columns need**: `InstallationSummary` with the run
  intent, the active Release, attention and since when; `ReleaseSummary` with
  who uses it and its last start; `RevisionEntry` with its changes against its
  base, compared on the server; services with health, restarts, start time
  and ports, observed by the backend.
- Prefix resolution of IDs is D27a.

Considered: a second request for details after the result, as Docker's
`inspect` (one more round trip per command, and it cannot show what is not
stored); storing the detail in the operation (copies of objects that already
have records). Google's long-running operations and Kubernetes' create
answers both return the object, as this does.

The CLI displays each observed work phase from `Running { phase }`. Protocol
14 also guarantees a detailed terminal `Accepted` for fast operations. Finer
progress within a phase (one artifact of a publish) would be a `progress` text the worker records and
`OperationView` carries; polling stays the model, as in `gh run watch` and
`kubectl rollout status`.

## D26. What the server reports about a running service

**Accepted**. Implemented except for `vsd installation stats`, which is
[planned](../ROADMAP.md#smaller-features). The optional fields are
`ServiceFacts` in `vsdeploy-domain::status`; the Podman/Quadlet backend reads
`podman ps --all` (JSON) for the names and one `podman container inspect` of
them, and `Result`, `ExecMainStatus`, `MemoryCurrent`, `CPUUsageNSec` and
`TasksCurrent` from `systemctl show`.

The text `podman ps` prints for a person ("Up 2 minutes (healthy)") is not a
format any tool promises, so nothing is read from it.

- **Structured sources only.** The Podman/Quadlet backend reads containers with
  `podman container inspect` (JSON, one call for all containers of an
  instance): health status, failing streak and the last health checks with
  time, exit code and output; start time; out-of-memory kill and the exit code
  of the previous run; restarts counted by Podman; the image the container
  runs, compared with the Plan's. From the units, `systemctl --user show` adds
  why a unit last failed (`Result`: exit code, timeout, out-of-memory,
  signal) and what it uses now (`MemoryCurrent`, `CPUUsageNSec`,
  `TasksCurrent`), which systemd accounts anyway.
- **One observation model for every backend.** `Observed` keeps the facts any
  backend can give as required fields (state, whether the running definition
  is the Plan's) and everything else as optional fields a backend fills when it
  can: health and its last checks, restarts, start time, last exit and its
  reason, resource use. A Docker backend without systemd fills them from
  `docker inspect` and leaves the systemd ones empty; the core and the client
  show what is there and never infer a missing field.
- **Load is its own query**, `installation stats`: current CPU, memory, network
  and block I/O per service from `podman stats --no-stream`, which samples and
  takes about a second, so `installation show` does not wait for it. A
  separate query also keeps the meaning apart: show is what runs and how it
  is, stats is how much it uses.
- **History is not observation.** What happened to a service (health changes,
  deaths, out-of-memory kills, restarts) comes from `podman events` over a
  bounded window and belongs to a later `diagnose`.
  `podman healthcheck run` (a check now, which also writes the health log)
  is for an explicit request only.

## D27a. Object references: prefixes resolved in scope before submitting

**Accepted**. The client resolves
every reference a person types before it builds a request; requests, tickets
and the journal hold full IDs only.

- **Prefix.** An argument that takes an ID also takes 4 to 32 hex digits;
  dashes are ignored and case is folded. 32 digits are the exact ID; a
  shorter prefix is any start of it; where a number may stand, 1 to 7 decimal
  digits are the number (D35).
  The type is `vsdeploy_domain::IdPrefix`, parsed once at the edge (D3).
- **Scope.** Releases and operations are looked up in the selected Project,
  Installations by name or ID in the Project, Revisions and Plans in their
  Installation; an operation-history filter narrows operations to its
  Installation. A removed Installation is found by ID, never by name.
- **One `Resolve` per command.** The query takes a list of lookups; a child
  lookup names its parent selector and binds it in the same read snapshot.
  The answer lists the full IDs in order, each with its label (D35). Every
  reference of a command goes through it, a whole ID and a default (the
  newest Revision, the prepared Plan) included.
- **Ambiguity.** No match is `not_found`. Several matches are
  `ambiguous_prefix`; the error reply carries up to 10 typed candidates (full
  ID, creation time, name), so a longer prefix can be copied.
- **Names never look like IDs.** An Installation name may not consist of hex
  digits and dashes with 4 or more hex digits, so a name and a prefix cannot
  be confused (its whole grammar: D35).
- **Display.** `text` output shows an ID by its first 8 hex digits, as
  Nomad does: 32 random bits
  of a UUIDv4, so a second object with the same
  start is rare (about one in 400 000 IDs needs more), and a prefix that
  matches several is refused with the candidates, never resolved to the
  wrong one. A server query for the shortest unique prefix per ID was
  considered and rejected: it costs a request per command and a list of the
  IDs of every view, for almost always the same 8 digits.
- **Local tickets** use the same prefix rules to select a ticket for
  `operation show|cancel`, without the server.
- Prefixes are for people. Scripts use full IDs (`-o id`, `--json`): a prefix
  unique today may match more objects later.

The Store looks a prefix up as a range of its primary key: the digits padded
with `0` and with `f`, both in the lowercase hyphenated form of D19. No schema
change is needed.

Considered: resolving inside `Submit` (the client could only digest the
unresolved request, so a retry would have to be recognized by its typed text
and the binding stored); validating full IDs in a mandatory round trip (one
more request for scripts, and the Store can change before submission anyway).

## D27b. Admission: every reference checked, refusal certified by types

**Accepted**.

- **Declared references.** Each command declares the objects it refers to
  next to its subject (`Command::references`): the Revision of a Prepare, the
  Plan of a Check or Promote, the Release of a configuration push, the
  Revision of a removal. The base of a push is a number it is guarded by, not
  a reference (D29). A test encodes one sample of every command
  and fails if it holds an ID that is neither its subject nor declared.
- **Checked at acceptance.** The pipeline loads the subject and every
  reference in the transaction that inserts the operation, after it has
  handled an existing operation ID. One module of scoped loaders
  (`store::scoped`) serves acceptance, queries and workers, so the rule of
  what belongs to what exists once. Workers still check live state
  (prepared Plan, passed Check) when they act; those failures stay in history.
- **`NotAccepted` means nothing was recorded.** The server answers
  `NotAccepted(ErrorReply)` only for a refusal decided before the commit:
  invalid request, missing or out-of-scope reference, Project mismatch, busy
  Installation, operation ID used with another request, Cancel of a finished
  operation, session policy, or content that is not in the Store. Such a
  submission leaves no operation, change entry, worker
  or log. The pipeline returns these as a `Refusal`, which code after the
  commit cannot construct. Any other failure, including one after the
  commit, stays `Error` and means the outcome is unknown.
- Content a command consumes is uploaded before it (D28); a submission
  whose content is not in the Store is refused `NotFound`.

Considered: keeping one `Error` reply (the client cannot tell a refusal from
a lost commit, so refused tickets pile up); checking references only in the
worker (a typo becomes a failed operation in history and the same rule is
written twice).

## D27c. Tickets record their attempts and are marked, not deleted

**Accepted**. A ticket (D7) is written ahead of every send, by
`workspace::operations` (D33):

- `attempts` counts the sends of the submission and is saved before each one;
  `state` is `pending`, `accepted` or `refused` (with the code, the message
  and the time). A second attempt is another call with the same submission
  by a front end that still holds it; the CLI makes one attempt.
- `NotAccepted` on the sole attempt marks the ticket `refused`; on a later
  attempt it stays `pending`, because an earlier attempt may still commit.
  `Accepted` marks it `accepted`. A lost reply leaves it `pending`.
- A pending ticket the server does not know an hour after it was last sent never
  arrived. It is marked `absent`: `operation list` still shows it and does not ask
  the server about it at every call.
- Tickets are never deleted automatically: a wrong mark can be corrected, a
  deleted recovery handle cannot. `operation list --local` hides refused
  tickets unless `--all`; removing old tickets is part of batch cleanup
  ([extensions](extensions.md#batch-cleanup-and-configdraft-gc)).
- Cancel is submitted through the same path as every other command.

## D28. Content before intent

**Accepted**. Bytes a command consumes (a source archive, a
configuration set) are uploaded and stored by their digest before the command
is submitted; the command refers to them. Three primitives, each with its own
key and its own owner:

| Primitive | Key | Owner | Removed |
| --- | --- | --- | --- |
| content | SHA-256 | the Store | when nothing refers to it, after a grace period |
| intent (`Submit`) | operation ID | the journal | never: it is history |
| execution | operation ID | the one live holder of the operation's lock | by recovery when no holder is left |

- **`Put` before `Submit`.** The client sends `Put` with the content's size and
  digest, then its chunks. The session writes them to a file of its own
  request (`tmp/incoming/`), checks size and digest, and renames it to its
  content address: `payloads/sources/SHA256` for an archive (read-only),
  `payloads/sets/INSTALLATION_ID/SHA256` for a configuration set (private, per
  Installation). A `Put` is not an operation: it has no ticket and no journal
  entry, and repeating it is harmless. `Submit` carries no bytes; acceptance
  refuses a command whose content is not stored (D27b).
- **One owner per file.** A request owns its incoming file and removes it on
  failure; the Store owns content; an operation owns `tmp/OPERATION_ID` from
  acceptance to its end. Nothing is keyed by an operation ID before the
  operation exists.
- **Cleanup.** Each session, after recovery, removes incoming files older than
  a day, sources no Release and no unfinished publish refers to, and
  configuration sets no push took (D44), both when older than a day; a failed cleanup leaves files for the next session and blocks
  nothing. It deletes content
  while holding the Store's write lock, and a `Put` of content that is
  already stored renews its age under the same lock, so content is never
  removed between a `Put` and the `Submit` that follows it within the day.
- **Secrets.** The server never tells whether it already has some content:
  every `Put` receives and checks all its bytes and answers the same, and a
  `Submit` may refer only to content put in the same session (unless its
  operation is already stored), so acceptance cannot be asked about content
  either. A configuration set is stored per Installation and never shared.
- An accepted operation still needs nothing from the session (D5).

Considered: locking the operation ID from the start of an upload (Stripe
answers a concurrent request with the same idempotency key with 409): it
guards the shared workspace instead of removing it. Accepting before the
upload and receiving the bytes as the operation's first phase: the session
would execute part of an operation and the operation would depend on the
connection, against D5. An upload resource with its own ID and states (Cloud
Foundry packages, S3 multipart, tus): resumable, but more objects and states
than archives of at most 128 MiB need. The chosen form is the one of the
Docker registry (blobs, then a manifest), Heroku (sources, then builds) and
git push (objects in a quarantine, then the ref update).

Limits: an upload is wasted when the following `Submit` is refused (a later
`Put` of the same archive stores nothing new); an upload cannot be cancelled
as an operation, only abandoned with its connection.

## D29. A push is guarded by the Installation's Revision number

**Accepted**. Every Revision gets a number within its
Installation (1, 2, 3, …), assigned when it is created and never reused; the
Installation keeps the newest number given, and removing Revisions never
lowers it. A copy records the number it is based on: the newest number when
it was pulled or last pushed (none for a new copy). A push names that number
and is refused unless it is still the newest number given or the person
pushing chooses `--allow-stale` (D34).

Changed by [D67](#d67-an-edited-config-file-goes-with-the-next-change): there is no
`config push` any more, the client compares file by file, and this guard covers only what happens
between that comparison and the request. `--allow-stale` is gone.

Changed by [D66](#d66-a-new-version-is-made-over-the-installed-one): the push is
compared with the Revision it is made over, the installed one, and not with the
newest number given. A push that nobody deployed makes no copy stale.
A pull takes the installed Revision, and its number is the base.
A push may also go on from one that waits, when that one was made over the installed files. A
Revision with a newer number that was made beside the installed one lacks what that one brought, so its push is
refused.

- The guard asks what it means to ask: did anybody push since this copy was
  taken? Removing Revisions (`revision rm`, `revision prune`, a rollback and a
  prune) no longer makes a copy stale, and a push after another push still is
  refused. This is Kubernetes' `resourceVersion` for one Installation's
  configuration, and the client's compare-and-set token, not a reference: a
  stale copy fails the push with the rule's message naming both numbers, and
  the operation stays in history as before (a live-state check, D27b).
- A copy of an earlier Revision that this machine made (a rollback, D36) is
  not somebody's push: the client looks at the Revisions since the copy's
  base, and when all of them are copies whose tickets it holds, it names the
  newest one and says so. The server's guard is the same. A Revision made
  elsewhere, or one removed since, still refuses the push.
- The push after an edit (`config edit --push`) is also refused when a pull
  or another choice of a person changed the copy while the editor was open:
  the base would then be the pulled one and the saved text the older one.
- The command carries the number instead of a Revision ID. The Revision's
  provenance (`derived_from`, against which `revision list` shows changes) is
  the Revision that was newest when it was pushed, recorded by the server.
- Numbers are also shown with Revisions (`RevisionSummary.number`), as Release
  sequence numbers are; IDs stay the references. `text` names a Revision by
  its number ("Revision #3"), `wide` adds its ID. A number is
  also an argument (D35).

Considered: requiring a pull after any removal of the copy's base (the guard
compared Revision IDs, so a documented rollback-and-prune made the next push
fail); comparing creation times (two pushes can share a millisecond).


## D30. The client keeps as little state as it can

Changed by [D67](#d67-an-edited-config-file-goes-with-the-next-change): the local config files have no
base Revision, only the digest of the installed file each was last compared with.

**Accepted**. What a command shows
about objects of the server, the server answers: their state, history and
what runs. The client keeps only what is its own or short-lived:

- tickets of operations it sent (D7, D27c): kept (D27c), and once the
  server confirms one, its state says so and it is not asked about again;
- the choices a person made: Remote profiles, the default Target, the
  Project directory;
- the local configuration copy and its base (D29), which a person edits;
- objects that live for one command (bundles, uploads).

Consequences now: `installation ls` and `show` report what runs as the
backend observes it, not the last requested intent; `operation show` and
`cancel` find any operation of the Project on the server, a ticket of that
Project and Store only when the server has no record (outside a Project,
any ticket of the machine); a whole ID without `-t` is first looked up
  among the tickets, which say where it was sent; a ticket the server confirms is marked so; `operation ls` lists the server's
operations and marks which this machine sent, with the tickets the server
has not confirmed apart. A command that would act on stale local state
says so before it acts (a deploy with unpushed local changes). Code is
different: an edited directory is the normal state of work, and a deploy takes it
([D68](#d68-deploy-takes-the-code-in-the-directory)).

## D31. The local context of a working copy

**Accepted**. When a command asks also about what it does not name:
[D68](#d68-deploy-takes-the-code-in-the-directory). D30 holds: the context keeps choices, never the
state of a server object. Outside a Project: [D61](#d61-one-address-for-an-installation-in-any-directory).

**What it is.** A journal of the contexts commands of one working copy ran
with: a convenience, so a chain of commands needs no IDs. Every command works
without it when its parameters are given. The journal, its file and what an
operation's outcome does to it live in the shared local library (D33,
`vsdeploy-workspace::context`), so the CLI and a later TUI keep one journal;
the CLI alone owns its syntax (`@` forms, `VSD_*`), the kinds of its
parameters (D34), its confirmation policy and the `context` commands.

**Entries.** An entry is a path: the Target (`REMOTE/STORE` and the Store's
ID), and under it optionally an Installation, a Release, a Revision of that
Installation, and the last operation sent with it. Installation and Release
belong to the entry's Store, the Revision to its Installation. The Project is
fixed for the file when it is created and is not part of an entry. An entry
keeps full IDs and, for display, the name or number each had when it was
written (objects are not renamed, so labels do not go stale). An entry has a
serial number, given once and never again.

**The journal.** Newest first; the top is the current context. Every change
puts a new top and the old one moves down, so going back is taking an older
entry; nothing is edited in place except an entry's last operation and that a
removed object's ID is cleared from every entry (UUIDs are global, D19), with
its Revision when an Installation goes, and entries that become equal merge
into the newest, which takes an operation still to be learned from one it
absorbs when its own has none.
Two entries are equal when they name the same Store, Installation, Release
and Revision. Equal entries never appear twice: a new entry equal to an older
one raises it, with its serial. The journal holds at most 32 entries;
eviction never drops the newest entry of a Target, so a week on one Target
does not forget another. Switching to a Target takes the descendants of the
newest entry with that Target.

**Which value a command uses**, highest first: the value written in the
command; an `@` form written in the command; an environment variable
(`VSD_TARGET`, `VSD_INSTALLATION`), a weaker written value; the top of the
journal. A written or environment ancestor that differs from the top stops
the top for its descendants. Only the scope has variables; an object (a
Release, a Revision, an operation) is written, an `@` form or the top's.

- `@` is smart: the newest entry whose ancestors match those the command
  names (written or from the environment), skipping entries without the
  field; none found is an error listing the nearest entries.
- `@0` is the top; `@N` is the entry with serial N, not the entry at position
  N: positions shift with every command of any terminal, a serial names one
  entry for good (as `!57` in a shell's history). A value taken from an entry
  brings its ancestors from the same entry, and an ancestor written in the
  command that does not match is an error; an environment variable, weaker
  than the `@` form, fills only what the entry leaves open. A Release belongs to the Target, so its `@` does
  not look at the Installation. It brings nothing that lies under it: `-t
  @N` is that entry's Target and no more. `vsd context use -` returns to the
  entry below the top.
- What the journal gives is sent as a whole ID, never as the name it had. An
  entry recorded for another Store than its Target's Remote profile names now
  says nothing about that Store: a value taken from it is an error, and what
  it only implied is dropped. A journal that cannot be read is not used, and
  the command says so.

**Kinds of parameters**, carried by the type of each CLI argument and shown
in help: required (written or `@`); required unless in the context; optional
with a default from the context; optional and never from the context
(`deploy --revision`, default the newest). Which argument is which: D34.

**What moves the journal.** A read never does: looking at production must not
make it current. `vsd context use` does; so does `config
pull`, which chooses what the local files hold; and so does every accepted
mutation: its context becomes the top, also when its values were written or
came from the environment (the journal records where the person worked
last). The context of a command is where it acts and, under that, what the
journal last held there: the entry the command took its values from, else
the newest entry of that Store and Installation. A removal never makes its
object current; it clears its ID. A cancel is not recorded: the context's
last operation stays the one it stops. One exhaustive `match` on the
operation's typed outcome decides the rest, in two steps: when the operation
is accepted (its ID is known, D7) and when it finishes (a publish's Release,
a created Installation, a pushed or copied Revision). The finish is recorded
in the entry the operation was sent with, the one whose last operation it
is, by whichever command learns the outcome (D33): the command that waited,
or after `--no-wait` or Ctrl-C a later `vsd operation show` (whose default
is that operation), `vsd operation log` or `vsd operation list`. A further operation of the same command (a chain, a
prune) stays with its entry and does not raise it again. A finish whose
entry is no longer the top, because another terminal chose meanwhile, is
recorded below the top and does not take that choice back. An operation that
was not accepted writes nothing. One that failed after acceptance records
the operation. A command that ends without a change, because its first
operation was refused or its chain took back the Revision it had made (D58),
puts the entry that was the top before it back on top, unless another
terminal chose meanwhile: a command that did nothing must not send the next
one to another Installation. An entry keeps one operation, the last
sent with it: the outcome of an earlier one that nobody waited for is not
recorded once another operation was sent with the same entry. Failing to write the
journal never fails the command; it warns. Only creating a Project and `vsd
context use` create the journal's file: a working copy without it (a CI
checkout) stays without it, and its commands name their scope or take it
from the environment.

**The copy owns the Release of a push** (until 0.9.0; since
[D67](#d67-an-edited-config-file-goes-with-the-next-change) the files have no Release, and a publish
moves nothing). The local copy of an Installation
records the Release its files are for, next to its base (D29), and `config
push` sends that Release unless one is written; the journal is never read
for it. A value that decides what a push sends cannot live where a failed
write only warns, and the copy stands in for the server Draft, which carries
its Release ([domain](domain.md#draft-aggregate-next-stage)). A copy's
Release is moved by `config init --release`, by `config pull` (to the pulled
Revision's), by `config push --release`, and by a `release publish`, which
moves the copy of the context's Installation on that Target to the new
Release once its outcome is known (an effect recorded in its ticket, D33)
and says so then; no other copy is touched. A publish moves a copy forward
only, and never one a person put on another Release since the publish was
sent (D33); a push learned late does not change the Release chosen since
either. A copy whose Release differs
from the Revision it is based on has an unpushed change, so a deploy refuses
until it is pushed (D30). This is the update path: publish, push, deploy.

**What a mutating command shows and asks.** Before it changes anything, one
line on standard error of what it acts on and where each value came from
that was not written (`deploy of prod/main/app/web (context)`).
A command that changes what runs (`deploy`, `promote`, `rollback`, `start`,
`stop`, `restart`) or removes something asks first, according to the user's
setting `confirm = "context_used" | "all" | "never"` (default
`context_used`: when a value came from the journal or the environment); a
removal whose scope came from the journal or the environment asks whatever
the setting. `deploy` and `rollback` ask between Check and Promote, when the
plan is known and nothing runs differently yet. On a protected Target
(`protected = true` in the Store's entry of the Remote profile) every
mutation asks, whatever the setting, and a command of one Installation asks
for its whole address (until 0.9 for its name, which is often the same on staging and
in production). This guards a person against their own mistake; it authorizes
nothing (D13). Without a terminal a command never asks: where it would, it
needs `--yes`. `--yes` answers in advance; a removing command with `--yes`
takes nothing from the journal, not even an `@` form, so an unattended
removal never depends on local state. The questions that were there before
stay: `installation remove` asks for the name when volumes go with it, and a
prune shows what it removes and keeps. A chain that would ask and has no
terminal fails before its first step, because its question comes after
Prepare and Check (and a rollback's copy). A Promote that is declined
leaves those steps done, and the message says so: nothing runs differently,
the Plan stays prepared and checked, and after a rollback the copy is the
newest Revision, which a plain `deploy` would take. A stale value fails with the server's error and the CLI adds
which values came from where.

**Storage.** `.vsd/context.toml`, schema 1, mode 0600 in a 0700 directory,
refused if another user owns it or others can write it; it replaces
`.vsd/local.toml` with no reader of the old file (D1). Found in the current
directory or the nearest parent, or under the global `-C DIR`, which works
as `git -C` (a change of directory, also for relative paths of arguments)
and replaces the commands' `--project`. Writers lock a separate
`.vsd/context.lock`, read the file again and apply their changes as absolute
transitions (an entry with full IDs, a removal of one ID), then replace it
atomically, so two terminals lose nothing. The person's own settings
(`confirm`) are in `$XDG_CONFIG_HOME/vsdeploy/config.toml`.

**Inspection** of what was done in a context comes from the tickets filtered
by its Project, Store and Installation (they already record each sent
operation, D27c), not from a second list in the journal.

**Output is not context**: formats and other preferences are the person's.

Considered: a tree remembering the selected child of each node (the
journal remembers the same through its entries and adds going back); a flat
set of IDs (switching the Target would leave another Store's Installation);
one current context per user, as kubectl's (one terminal's switch changes
every other's); keeping the operations of each entry in the journal (a
second record of what tickets hold); a second journal per front end (a
removal in one would leave dead IDs in the other). In settling the open
points: the journal as the source of a push's Release, with `config pull`
and `config init` moving it (see above); positions for `@N`; one journal per
environment with one marked protected (a current-journal pointer has the
fault of one current context per user, one level up; entries already keep
Targets apart, and separate working copies separate environments
completely); reads moving the journal; variables for objects
(`VSD_REVISION` beside a Git `--revision`, now `--git-ref`, D34); a removal
whose scope must be written or `@` (the first form of this decision: the
question that names the scope does the same with less to type); pinning an
entry to a terminal with `VSD_CONTEXT=@N` (no need seen).

## D32. A log read selects in the backend

**Accepted**. `vsd logs` sends a
`LogFilter` (domain `logs`): which sources (`Application` by default,
`Failures`, `Events`, `Raw`: `--failures`, `-v`, `-vv`), optionally one
output stream, `since` and `until` as a
duration before the server's now or a UTC time, and a pattern. The core
passes it through unchanged; the backend turns it into its native log query,
so the log store selects and counts: `--lines 50` answers the 50 newest
lines that match, and the 1 MiB bound holds lines the person asked for.

- **Sources.** `Application` is the application's output and the
  backend's reports that something went wrong with a service (a failed
  exit, a kill, an out-of-memory kill, a timeout, an unhealthy health
  check, the message of a container that could not start), so the reason of a
  crash is never filtered out; `Failures` is
  those reports alone. `Events` adds
  every start, stop, restart and health change; `Raw` is every line the
  backend has for the services, as it has it.
- **A stream is not a severity.** Only the application's stdout or stderr
  can be chosen; vsd does not infer a level from the text (D26), because
  many programs log everything to stderr.
- **The answer stays the `TIME SERVICE MESSAGE` text** of `LogsDownload`. A
  line that is not the application's output starts its message with its
  source (`systemd: `, `podman: `), and the backend shortens the service
  manager's lifecycle lines to a word (`systemd: stopped`) unless `Raw`. A
  typed entry per line is not needed for this or for `--follow` (D21: the
  cursor belongs to the answer); `-o json` keeps the text.
- **The contract between core and backend** is the `Logs` port of
  [server](server.md#backend-port): what a request means for every
  backend, the text it answers, what it refuses. How a backend collects and
  selects its logs is its own; the Podman/Quadlet realization is described
  there too.

Considered: filtering text in the client (the line bound and the size bound
would count lines nobody asked for, and every backend's text would need a
parser in the client); typed entries in the protocol now (more surface, no
use yet). Cost: what each source means is a backend's knowledge, and a
backend that cannot tell its sources apart refuses a selection it cannot
honour rather than answer more than was asked.

## D33. The client talks to the server; local state is its own libraries

**Accepted**. `vsdeploy-client` also found and read local state: the
Project directory and its source capture, `.vsd/local.toml` (the default
Target), the configuration copies under `.vsd/config/`, Remote profiles under
`XDG_CONFIG_HOME`, tickets under `XDG_STATE_HOME`, and it started `$EDITOR`.
It becomes the library of the session with a server, and the rule is that it
looks nothing up: no environment, no current directory, no XDG; paths,
profiles and stores are given to it.

| Crate | Owns | Depends on |
| --- | --- | --- |
| `vsdeploy-client` | transports (D38), the session object, the protocol's commands and queries with full typed IDs, one batch `resolve` of a command's references (D27a, D35); it sends the submission it is given, once per call, and answers what the server said | protocol, domain |
| `vsdeploy-project` | finding a Project's root and identity, the manifest check, the settings files of its Installations, source capture and bundles, the order of its commits, templates | domain, backend (the `Definitions` trait; `vsd` passes the implementation, D41) |
| `vsdeploy-workspace` | all local state: `.vsd/` (configuration copies with their base, D29; the context journal, D31), tickets (D7, D27c), Remote profiles and Targets, the user's configuration; `operations`, the module that runs every mutation through the client and keeps that state in step with the answers; and the chains of operations (D11) | client, protocol, domain |
| `vsdeploy-setup` | a server before any session: the upload of `vsd-server`, the administrator's commands, creating and showing a Store, the report of `doctor` | workspace (Remote profiles, Targets), client, protocol, domain |
| `vsdeploy-cli` (and a later TUI) | arguments, the context's syntax and policies, rendering, the editor | all of the above |

- The session object is opened once per command and carries resolve and
  the operations, so resolving before an operation costs no second SSH
  connection; it pings every 10 s while open.
- Operations take full IDs; defaults (the newest Revision, the prepared
  Plan, the newest Release) are resolved with the references, so what a
  person confirms is what runs.
- Each crate has its own error type, and each kind of local state its own
  (`HomeError`, `RemoteError`, `CopyError`, `ContextError`, …), gathered by
  `WorkspaceError`. `workspace::home` is the one reader of the XDG
  variables; everything else is given a `Home`.
- A command opens one `Link` to its Target and works through it: the batch
  `resolve`, its queries and its mutations.
- **`workspace::operations`** is the one path of a mutation, for the CLI
  and a later TUI: it chooses the operation ID and writes the ticket (D7)
  and saves each attempt before it hands the submission to the client
  (D27c), so "recorded before sent" is its guarantee; it marks the ticket
  from the answer (`accepted`; `refused` with the code, the message and
  the time; `pending` when the reply was lost), never deleting it (D27c).
  Where D7 and D27c say "the client", this module is meant. The client never
  retries on its own: another attempt is another call from `operations`,
  with the same ID. Front ends do not submit through the client directly.
- **Local effects of an outcome are of two kinds.** (Of a copy's files and its
  Release only until 0.9.0: [D67](#d67-an-edited-config-file-goes-with-the-next-change)
  leaves them to the next comparison. The journal follows these rules still.)
  What an operation
  changes in the state of this machine (the base of a copy after a push,
  D29) is recorded in its ticket when it is sent and applied when its
  outcome becomes known, whichever command learns it (the waiting push, a
  later `operation show`, `operation log` or `operation list`), and only while the copy still
  stands on the base the push named; so a push that was accepted but not
  waited for does not leave a copy that refuses its own next push. The copy's
  Release after a publish (D31) is such an effect too. What an outcome does
  to a person's choices in the journal (D31) follows the same rule by its
  own record: the journal entry keeps the last operation sent with it, and
  the command that learns that operation's outcome advances the entry.
- **An outcome learned late never undoes a later choice.** An effect is applied to local state
  as it is when the outcome is learned, under that state's lock, and only
  while it still follows from what the operation was sent from: a push
  moves the copy's base only from the base it named, and changes the copy's
  Release only if it was sent for another one and the copy is still where
  it was; a publish moves a copy forward only (a copy a publish put on a
  Release moves to a later publish, never to an earlier one) and never a
  copy a person put elsewhere since it was sent. Choosing a Release since,
  even the one the operation was sent from, is such a choice (the copy
  counts choices, the ticket records the count). Applying an effect again
  changes nothing. The journal finds the entry of an operation and advances
  it under one lock.
- **The server's answer stands whatever this machine could record.** An
  effect that could not be applied stays in its ticket for the next command
  that learns the outcome, and the person is told (`LocalNote`, through the
  observer), as they are when a copy was moved or left alone and when a
  ticket could not be updated. A session that does not end cleanly after
  the command's answer was received is reported next to the answer, never
  instead of it.
- **A submission is bound to the link it was prepared through**: `attempt`
  refuses one whose ticket names another Target, Store or Project. The
  session checks what it is answered: the handshake's protocol and Store
  also when the server did not refuse, and that `Accepted` names the
  operation, kind and Project that were submitted.
- **The `Link` keeps the journal and hears the interrupt.** It is given the
  working copy's journal and the context the command acts with, and records
  what D31 says at the same places it writes tickets; a front end only
  chooses the context. An interrupt is a signal it is given once: every
  wait of the command (an upload, a submission, a poll, a question) ends on
  it with an error that says how far the command got, so no front end keeps
  a second account of what was sent.
- **Chains** (`deploy`, `rollback`, the prunes; D11) live in the workspace
  and take one confirmation callback, so the CLI's question and a TUI's
  dialog are the same step. A chain that stops carries the steps that ran.
- **Errors name facts, not commands.** The workspace says which copy, on
  which Target, which operation; the front end turns that into what to run
  or press. The editor of `config edit` and the search for
  `vsd-server` next to the client are the front end's.

Considered: two crates, with source capture in the workspace (the workspace
would depend on the backend and Git capture); a separate context crate with
the rest left in the client (the client keeps finding files, and `.vsd/`
gets a second owner).

## D34. The CLI's argument model

**Accepted**. The Installation as an argument of five commands: [D61](#d61-one-address-for-an-installation-in-any-directory).

- **Scope is named, the object is positional.** An argument is positional
  only when it is the object the command or its group is named after
  (`release show RELEASE`, `revision remove REVISION`, `operation log
  OPERATION`, `installation show INSTALLATION`, `config edit CONFIG`,
  `rollback REVISION`); a command has at most one. What says where a command
  acts is an option, the same on every command: `-t, --target REMOTE/STORE`
  and `-i, --installation INSTALLATION`, declared once
  (`crates/vsdeploy-cli/src/options.rs`). `-C DIR` is the one global option
  (D31).
- **Why.** The scope is what the context supplies (D31), so it is what a
  person leaves out. As the first positional it made the meaning of the
  first word depend on how many followed, and `config edit INSTALLATION
  [CONFIG]` could not make the Installation optional at all. The command
  line now mirrors an entry's path, so "a written ancestor stops the top for
  its descendants" reads off it. Heroku (`-a`), Fly and Compose (`-p`) name
  the ambient scope the same way.
- **Kinds of parameters** (D31), in the type of each argument and in its
  help: *required* (written or `@`): the object of a removal or a cancel, a
  new name; *from the context* (required unless the context has it): the
  scope, the object of a `show`; *default from the context*: the Release of a
  new copy; *never from the context*: `--revision` of `prepare` and `deploy`
  and `--plan` (the server's newest and prepared), `--release` of `config
  push` (the copy's, D31), the Installation filter of `operation list`. The
  table per command is the [CLI arguments
  contract](contracts/cli-arguments.md).
- **An override names its guard.** There is no `--force`: `config pull --discard-local`, `deploy` and `promote
  --allow-downgrade` (D36), `prepare` and `deploy --allow-unpushed` (D30).
  One word had three meanings, and the next guard on a command would have
  given it a fourth.
- **Lists continue with `--after ROW`**, the value of the first column of
  the last row shown, on all four lists.
- **`--git-ref`** names the Git commit, tag or branch of `project` and
  `release publish`; `--revision` always means a Revision.
- **Groups.** `vsd --help` lists its commands in sections in the order a
  new user needs them (Set up, Ship, Run, History, Deploy step by step,
  Diagnose). `vsd context` replaces `project target`;
  `vsd server install|upgrade` replaces `remote install|upgrade`, which
  leaves `remote` for profile commands; `vsd version` prints the
  client's version and the Target's server's and replaces `tool version`;
  only `vsd help` lists `help`. The texts of help are the doc comments of the
  command tree, so a command's arguments and their help are one declaration.
- **`-y, --yes`** is on every command that changes something on a server
  (D31), also where only a protected Target makes it ask.

Considered: the Installation kept as an optional first positional (clap
allows it with `allow_missing_positional`, which the first note on this
question denied without trying it; but one word then names a Revision or an
Installation depending on the next); named parameters only (`operation show
--operation ID`); the Installation positional on the eight top-level verbs
and an option elsewhere (two spellings of one parameter).

## D35. What a person types for an object: an ID, a prefix or a number

**Accepted**. Amends D27a.

- **Three forms that cannot be confused.** A whole ID; a prefix of 4 to 31
  hex digits; a number: a Release's number in its Project, a Revision's in
  its Installation. Where a number may stand, 1 to 7 decimal digits are the
  number and anything longer is a prefix; operations and Plans have no
  numbers, so there every hex text is a prefix. `text` shows an ID by its
  first 8 digits, so what is shown is always typed back as a prefix. A
  number is typed bare (`--revision 6`): `#6` starts a comment in a shell.
  A prefix is not required to contain a letter: such a rule makes the
  display grow until one appears and refuses eight digits copied from
  elsewhere. Release and Revision numbers above 9 999 999 are typed by ID.
- **Names.** An Installation name follows the grammar of the other typed
  names, `[a-z][a-z0-9-]{0,47}`, and still never looks like a prefix; it
  needs no quoting and cannot collide with an `@` form, an option or a
  number.
- **Release numbers belong to the Project** and are never given again: the
  Project keeps the newest number given, as an Installation does for its
  Revisions (D29). They were counted over the Store and given again after
  the newest Release was removed, so "Release 6" could name two Releases in
  one history.
- **Resolved on the server, once per command.** `Resolve` takes every
  reference a command names: IDs, prefixes, numbers and the defaults (the
  newest Revision, the prepared Plan, the newest Release, the Revision that
  ran before the active one), from one read snapshot (D27a, D33). Each
  answer carries the full ID and a label (name, number, Release and version)
  for the line a person confirms and for the journal (D31). A whole ID is
  resolved too, so a command that names a missing object ends before any
  ticket is written, as with a prefix.
- A Revision number means something only with its Installation: the reason
  a removal names or confirms its scope (D31).

Considered: `#6` or another sign such as `r6` (a sign to learn, or one a
shell takes); trying a number and a prefix both (a typed `1234` could then
name Revision #1234 or an ID: the wrong object D27a rules out); a letter in
every prefix (above).

## D36. A rollback is a copy of an earlier Revision

**Accepted**. Amends
D9. The local copy after a rollback: [D60](#d60-the-local-copy-goes-back-with-a-rollback).

- **`RevisionCopy { installation, from, newest }`** creates a new Revision
  with the Release, configuration, settings and bindings of an earlier one,
  through the one rule that creates Revisions. Configuration is addressed by
  digest within the Installation, so no bytes move and no private read is
  needed. `newest` is the newest Revision number the client saw (D29): a
  Revision created in between refuses the copy, so a copy never hides a
  Revision its author did not see. The new Revision records `copied_from`,
  the source's ID and its number, which still names the source after it is
  removed.
- **`vsd rollback [REVISION]`** is the chain copy, Prepare, Check, Promote
  (D11), by default to the Revision that ran before the active one.
  Revisions only grow and the newest is what runs. `vsd prepare --revision N` is the
  first two steps alone (D69).
- **The downgrade guard follows a deliberate downgrade.** A Promote refuses
  a Release older than the Installation's baseline unless it says so
  (`--allow-downgrade`; `rollback` says so by its name and asks as D31
  sets out). A Promote that allows a downgrade sets the baseline to its
  Release once that is ready; any other raises it when it becomes active. Otherwise every deploy after a rollback would need
  the flag until a newer Release ran, and a flag passed every time guards
  nothing.
- **`deploy --revision` stays** as the exact form. It copies an earlier Revision too
  ([D68](#d68-deploy-takes-the-code-in-the-directory)), refuses a downgrade and names `vsd rollback`.

A rollback that is declined removes its copy again (D58); one that is refused after its Prepare
waits (D69). A downgrade sets the
baseline only once it is ready. One whose readiness fails leaves the
baseline where it was, so a Release between them still needs the flag; a
second try of the same downgrade needs it again (`vsd rollback` says so by
its name).

Considered: the chain in the client alone, pulling the old files and pushing
them (secrets travel to the client and back, and a rollback needs a private
read); `deploy --revision OLD --force` as before (the newest Revision is
then not what runs, and two more commands repair the copy).

## D37. A deploy records what it does to each service

**Accepted**. Refines D23 and
D25.

- **Difference and effect are two things.** How a service of a Plan differs
  from the Plan it is prepared against (new, dropped, changed in which
  parts, unchanged: D15) is the same for every strategy. What a deploy does
  about it (start, stop, replace, restart, keep) and why (the difference, a
  service it depends on changing, the command asking) is the strategy's:
  `Strategy::effects` is the one place of the rule of D23. One enum had
  carried both, and the words "replaces" and "keeps" were chosen in the CLI.
- **An action says what happens to the service.** A changed service is
  replaced: it stops and starts in its new form. An unchanged one that waits
  for it restarts: it stops and starts as it was, which the answer now says
  ("replaces api, restarts worker, keeps db") instead of counting it as
  replaced. `restart` asks the same of every service.
- **Recorded, not recomputed.** A Plan is made against the Plan that is
  active and stores its effects; the `confirm` rule is part of making it, so
  a Plan without the consent its effects need does not exist. Promote stops
  what they say and records them in its result. A Plan was compared again
  whenever it was shown, against a Plan that goes with its Revision, so
  after a prune an old Prepare said "starts api, db" where it had said
  "replaces api, keeps db".
- A later strategy adds its own actions; the CLI has the words of every
  action in one exhaustive match and no strategy logic. Steps and instances
  are not modelled until a strategy has them ([extensions](extensions.md)).

## D38. A transport carries a session; a launch starts the server

**Accepted**.

- **`Transport`** is one trait of the client: start `vsd-server` with these
  arguments as the runtime account and give its standard input and output.
  The session, the protocol and everything above know no SSH. OpenSSH is one
  implementation, in its own module; a transport becomes a crate when it
  brings dependencies.
- **Launch** is a value of its own: the words that start the server binary
  as the runtime account (`direct`, or `sudo -n -u RUNTIME --`, D18). The SSH
  transport quotes them into its remote command; a transport on the same
  machine would execute them. Where the bytes go and as whom the server runs
  therefore combine freely, as `[connection]` and `[access]` already do in
  the profile. Another user or a container is a launch; a VM is another
  host.
- Uploading the server binary is not part of the trait: it is a file copy as
  the login user, which only the SSH transport needs.
- A transport on the same machine is not built: it needs its own form of the
  profile, and the server takes its Stores from the account database (D18),
  so by itself it gives the offline tests nothing.

## D39. What the first release ships and promises

**Accepted**.

- **One archive** of the release: `vsd` and `vsd-server` of one version,
  both statically linked for Linux (musl), so the server binary runs on any
  server's system libraries, with `install.sh`, which installs `vsd` into
  `PREFIX/bin` and the server, out of `PATH` and with its SHA-256, into
  `PREFIX/libexec/vsdeploy`, where `vsd server install` finds and checks it
  (it was one `bin` directory for both up to 0.8.0). Client
  and server versions stay equal (D17): a team upgrades together, in
  [this order](guide/install.md#upgrading-vsd-later). Building
  from source (`make build`, `./install.sh` in a checkout) stays.
- **One trust domain per runtime account.** Anyone who reaches the runtime
  account, by SSH or by the sudo rule, may do everything with its Stores;
  access classes are recorded but not enforced. Separate trust domains need
  separate runtime accounts. Session policies (D13) are designed after the
  first release.

## D40. A check is named, recorded as it ends, and shown when it fails

**Accepted**. Refines D25 and D37 for the Check.

A deploy that stopped at its Check said "2 checks ran · the check of api
exited with 1" and sent the reader to the operation log for the reason. A
person needs three things at that moment: which check, how it ended, and
what it printed.

- **A check has a name.** `[[checks]]` takes an optional `name` (1–32
  lowercase letters, digits and `-`, starting with a letter or a digit);
  without one a check is named after its service and its place among that
  service's checks, `app`, `app-2`, and so on, so a Release of 0.8.0 and a
  manifest that never names a check read the same. A default skips a name
  that is given or taken by an earlier check (unnamed checks of `app`,
  `app` and `app-2` are `app`, `app-2` and `app-2-2`), so every manifest
  0.8.0 accepted still parses, and a Release it published still loads.
  Only two given names that are the same are refused, with the field of
  the second. A default is not held to the 32 characters of a given name. The name is the
  check's identity on screen, in JSON and in the Store; the service stays,
  because it says where the check runs. The field is additive, so the
  manifest stays schema 4: an older vsd refuses an unknown field, and that
  refusal is the upgrade message.
- **Each run is recorded when it ends.** The backend reports the start and
  the end of each check to the Check operation, which enters
  `RunningCheck { index, total, name }` before a check and writes its
  `CheckRun` in its own transaction after it (`check_runs`), as a progress
  step that ignores a cancel request. The final `CheckResult` still holds
  every run and the declared names, and decides the verdict as before: the
  verdict, exit 3 and Promote's rule do not change. So a Check that is
  running, interrupted or failed shows the checks that ended, and the
  client draws every form of the Check, live or after the fact, from the
  same records. A Store of 0.8.0 gets the table by a forward migration
  (D1); its Checks keep their results.
- **What a failed check printed is shown once.** The failed run's newest 20
  lines follow the error, with how to read the rest; a timed-out check keeps
  what it printed until the limit; a passed check's output is shown only on
  request (`--verbose`). Checks after the failed one are listed as not run,
  because a Check stops there. A Release without checks passes with zero
  runs and says so.
- **Output is cleaned before it is stored.** A check prints whatever the
  application prints, and the text reaches a terminal. Control sequences
  and control characters other than newline and tab are dropped and invalid
  UTF-8 replaced, once, in the domain, so the Store, the protocol, JSON and
  the terminal carry the same text. A run of 0.8.0, stored before
  cleaning, is cleaned when it is read. The record keeps the newest 4 KiB;
  the operation log keeps the lines as it keeps any command's output, up
  to its own limit of 16 MiB, so a check that prints more than both keep
  loses lines in between.

Not part of this decision: a check with network and a check that sees the
data before the switch are designs of their own
([extensions](extensions.md#a-check-that-needs-the-network)).

## D41. Only the registry names a concrete backend

**Accepted**. Refines D4 and D33.

The first backend had leaked into the core: the client library depended on the
Podman crate for its checks, the domain listed Podman's host facts, and the
client knew how to enable linger. Each further backend would have changed all
of them.

- **One registry.** `vsdeploy-backends` is the only crate that depends on a
  concrete backend. It holds the default kind and one exhaustive `match` per
  capability, no other logic. `vsd-server` asks it for the backend its Store
  records.
- **The front end passes the checks.** `vsdeploy-project` takes the port's
  `Definitions` as a parameter and `vsd` gives it the registry's, so the
  client runs the check the server runs at publish and the library knows no
  backend. A manifest without a `[deployments.*]` section gets the checks of
  the default backend.
- **The backend owns what it needs of a host.** The port's `Host` answers the
  findings of `vsd doctor`, whether operations can run now, and what an
  administrator sets up once. A fact is one of the core's or a name the
  backend declares, so a client shows facts it has never heard of. `vsd server
  install` asks the uploaded binary (`vsd-server prepare`) and prints its
  commands as they are.
- **`BackendKind` stays a closed list** in the domain: it is a name that the
  manifest, the Store and the protocol share, and a new one must fail to
  compile until the registry has its branch.

A new backend is a crate, a `BackendKind` and a branch in the registry. The
test `boundary` of `vsdeploy-backends` keeps it so: it refuses a dependency on
a concrete backend elsewhere, and any word of a backend's mechanisms in the
source and tests of the other crates.

## D42. Looking at a Store changes nothing

**Accepted**. Refines D1.

A Store was migrated whenever it was opened, so any contact with a newer
server did it: `store show`, `doctor`, and a session refused because the client
was older. The server that wrote the Store could then no longer open it, and
nobody had decided to upgrade.

- **Finding and migrating are two steps.** `store show`, `doctor` and `store
  backup` work on the Store as it is and report the schema it has.
- **Work migrates.** The server compares the protocol and the Store ID first;
  only a session it accepts, or a worker, migrates.
- **A process of the earlier server may still run.** From 0.9.0 on every write
  transaction checks the schema again under the lock, so that process fails
  instead of writing into tables it does not know. One of 0.8.0 does not check;
  the step from its schema only adds a table. An operation another version of the
  server accepted ends as refused, with nothing run: its worker cannot know
  what that version meant.

There is no migration back. The way back is the backup made before.

## D43. The older side is the one to upgrade

**Accepted**. Refines D17.

Every mismatch used to advise `vsd server upgrade`. With an older client that
puts its older server over the newer one, which cannot open the Stores the
newer one migrated.

- **The protocol number gives the direction.** The side with the lower number
  is the older one, and every message (`version_mismatch`, `vsd version`, `vsd
  doctor`) names it. Builds of one protocol are in no order; then the server
  takes the client's build, as before.
- **Going back is an override.** `vsd server install` and `vsd server upgrade`
  refuse to replace a server of a newer protocol unless `--allow-downgrade` is
  given, named after the guard it lifts like the others.
- **A client of 0.8.0 does not know this.** It prints `vsd server upgrade` under
  any refusal, so the server's refusal itself tells it not to.

## D44. A configuration set goes with its push

**Accepted**. Refines D28.

A configuration set is plain text with secrets, and a push stores its files
again, one by one, under `payloads/configs`. The set stayed in
`payloads/sets` for a day after the push, and for good when no session came
to collect it, even after its Installation was removed.

- **Acceptance gives the set to the operation.** The transaction that accepts a
  push renames the set into `tmp/OPERATION_ID`. The workspace goes at every
  outcome, also by recovery, so no outcome needs a rule of its own; one kept
  because something of its operation still runs (D47) goes with the recovery
  that ends it. A source
  archive stays where it is: a Release will refer to it.
- **A set in `payloads/sets` belongs to no push.** Its session ended, or its
  push was refused. A session collects it after a day (D28), and
  `installation remove` deletes it at once.
- **A removal cannot be overtaken.** A set is stored under the Store's write
  lock, and only for an active Installation. `Deleting` is committed before the
  removal deletes files, so no set appears after it.

Cost: when two sessions put the same set for one Installation, the first push
takes it. The second is refused before it is accepted, with nothing recorded,
and can be repeated.

## D46. What can be known before the stop is checked before it

**Accepted**. Refines D22 and D36.

A Promote and a restart stop the application before they start it, so whatever
refuses them after the stop is downtime. Some refusals were found only then: a
configuration file that could not be read, a port another program held. And
what a stopped Promote left behind was told by a separate write that a cancel or
a dead worker skipped.

- **Read first, then stop.** Promote, start and restart load the volumes'
  state and every configuration file before anything stops. A Promote also
  tries the host ports that are new with it: one held by another program is
  refused while the old version still runs. The port can be taken a moment
  later; then the start fails as before.
- **A port has one owner in a Store.** Two published ports conflict when their
  port is the same and their addresses are, or one of them is every address
  (`0.0.0.0` for IPv4, `[::]` for both families). The rule is one function of
  the domain, for the settings of one Installation and between Installations,
  and Prepare applies it again in the transaction that records the Plan. An
  Installation that is being removed holds its ports until it is gone.
- **An outcome is written with what it means.** The state of an operation that
  did not succeed and the Installation's `attention` (the phase it ended in,
  the reason, who cancelled it) are one transaction, whoever writes it: the
  worker or the recovery.
- **Stopped is stopped.** A stop succeeds when nothing it names runs, also
  when the service manager does not know one of them.
- **Nothing is started by itself.** A Promote that ends before the switch
  leaves the earlier version active and stopped; the error names `vsd start`.
  Starting it again automatically belongs with automatic rollback
  ([roadmap](../ROADMAP.md#011)), which needs one rule for both.

## D47. An operation ends with its native work

**Accepted**. Refines D5 and D6.

Podman starts containers outside its own process group and outside the worker's
unit. So neither the signal that stops a cancelled command nor the end of the
unit reached the steps of a build or the command of a check: an operation was
reported ended while its work went on, for as long as that work liked, and the
next operation ran beside it (invariant 10).

- **The backend ends what an operation left.** `Quiescence::settle(operation)`
  finds it by a mark put on it when it starts, never by its age or its parent.
  The Podman/Quadlet backend labels the container of a check with the operation
  and runs the steps of a build in a slice named after it; the build's working
  containers name that slice in their own record. Only the slice and these
  containers are killed, never those of another operation, of a service or of
  other programs.
- **First the end, then the outcome.** A worker settles after every failure and
  cancel, a recovery before it interrupts an operation. The commands of the
  cleanup are not stopped by the cancel request that caused it, only by their
  own time limit.
- **What cannot be ended stays known.** A worker stores the outcome even if the
  cleanup fails, and leaves its workspace: every later recovery tries again. An
  abandoned operation stays unfinished until it is settled, so its Installation
  stays busy, and the refusal says why. Every operation is recovered by itself:
  one that cannot be read or ended holds up no other.
- **A waiting client is a reason to look.** Asking for the state of an unfinished
  operation runs the recovery too, at most every 10 seconds. Before, a client
  waited without end for a worker that had died until another session started.

## D50. A value of the manifest is literal

**Accepted**. Refines D20.

A generated unit is read three times: Quadlet copies most values into a
command line, systemd expands `%` and `${NAME}` in it, and Podman splits some of
them again. Values were escaped where somebody had thought of it, so a command
with `$HOME` got the variable of the user manager, a path with `${NAME}` mounted
another directory than the manifest names, and a line break in an argument
added lines to the unit.

- **One place writes values.** A unit takes only `UnitValue`, whose
  constructors escape for all three readers. A value that would still end or
  join its line fails the render.
- **Nothing is expanded**, in the extra keys of a backend's section neither. A
  value that differs between Installations belongs in a config.
- **What can only be a mistake is refused early.** `$` in a mount path, a
  health check that starts with Compose's `CMD`, `CMD-SHELL` or `NONE`, or that
  is one word with spaces, is refused by `vsd project check` and at publish,
  with the text to write instead. A health check of one word is a program.
- **A published Release stays usable.** These refusals are in the backend's
  intake (`Definitions`), not in the parser or the renderer, so an older Release
  can still be prepared and rolled back to.

Considered: expanding variables of the manifest (the same Release would mean
different things on different hosts); accepting `CMD-SHELL` as
Compose does (two ways to write one thing, and the exec form says it already).
Cost: a unit with `$` in a value, or with a health check of one word, changes
once, so its service restarts at the first deploy after the upgrade.

## D51. An answer that failed is not an empty answer

**Accepted**. Refines D25 and D26.

A command that fails, is cut short or runs out of time says nothing about what
it was asked. Reading it as "there is none" made vsd tell people to publish a
Release again while Podman's storage was locked, and it hid the reason from the
error.

- **Absence is confirmed by a list that succeeded**; every other end of a
  command is a failure.
- **An incomplete output is a failure** (`OutputIncomplete`), whatever the exit
  code.
- **The failure carries its reason.** A failed command ends its error with the
  last line it printed. The port no longer points to the operation log, for a
  read has none; the pipeline adds that for an operation.
- **A failed deploy says why.** The error of a start or of readiness ends with
  what the application, Podman and the health check said since the service was
  last stopped. The service manager's own lines, which only say that it failed,
  come when there is nothing else.

Observation stays the exception: a fact Podman does not give in time is
unknown, and the state, which comes from the service manager, is shown (D26).
Cost: the reason of an unknown fact is not shown yet; that needs a field in the
protocol.

## D52. Rules of a publish are apart from the reader of manifests

**Accepted**. Refines D20.

The Store keeps the manifest of every Release and reads it again with the
parser that `vsd project check` uses. A rule added to that parser would make
Releases published before it unreadable, so useful refusals (a build context
with no files, a memory limit below 6 MiB) had no place.

- **The parser says what a manifest means.** It accepts whatever an earlier
  vsd of the same schema published.
- **`refusals` says what may be published.** `ProjectManifest::refusals` in the
  domain answers every rule a manifest breaks. `vsd project check`, a bundle
  and the server's intake call it; reading a stored Release does not.
- **Both answer all problems at once**, each with its line, column and field,
  so a person corrects a manifest in one pass.
- **What an archive may hold has one place, too**: `source.rs` of the domain,
  with its limits, the reserved paths and the rule that no path is a file and a
  directory at once.

The checks a backend adds stay behind the port's `Definitions` (D41).

## D54. A network of the Store connects Installations

**Accepted**. Refines D11 and D14; how an Installation joins is refined by D58.

One Installation runs a tunnel or a proxy and reaches services of others, also
of other Projects. Until now they could only meet at a port published on the
host.

- **The Store owns the network.** It is a named object with its own commands
  (`vsd network`), so replacing the Installation with the tunnel does not
  disturb the others, a mistyped name is a refusal instead of a second network,
  and no Installation's removal takes it away. Its name does not change:
  settings name it. An operation on it belongs to no Project.
- **The attachment is a setting of the Installation**, next to its published
  ports: a network and the names the service has there. One Release runs as staging and production, which cannot both be `shop` on
  one network. The attachment is part of the Revision, so a Revision still
  says everything that runs; a rollback takes an attachment back, and the Plan
  and the question before a Promote show it.
- **The manifest names what it needs**, not which network of the Store that is
  (D58).
- **Every name an attached service sees means exactly one service.** It sees
  the services of its own Installation and the names on all its networks. A
  check of one network alone is not enough: a name `db` on the network would
  take the requests a member sends to its own `db`, and two networks with a
  common member could both have a `shop`. Prepare refuses what would break the
  rule, against the active and prepared Plans of the Store, and once more in the
  transaction that records the Plan. One name on two networks without a common
  member is allowed.
- **Active and prepared Plans use a network**, also of a stopped Installation.
  The Store refuses a removal then; the backend's own "in use" knows only
  running containers.
- **The shared network carries only traffic between members.** It is internal
  and isolated; a member stays in its Installation's network, which keeps its
  way out to the internet and its private names. A service without attachments
  renders byte for byte as before.

Rejected: a network owned by an Installation (replacing it would first detach
everybody); attachments as objects of their own, which join without a deploy
but leave the Revision incomplete; attachments in `project.toml`; names of the
form `shop.edge`, which go to the outside DNS while the application is stopped.
Cost: joining restarts the service once, members reach every port of each
other, and a new Release can be refused for a service name another member took.

## D55. An Installation's network keeps the others out

**Accepted**. Refines D14.

Installations do not find each other by name, but Podman forwards packets
between its networks: every container of the account could reach every other one
by address, while the guide told people to run Redis without a password because
only its own Installation reaches it.

- **Every network of an Installation has `isolate=strict`.** Podman then drops
  what comes from any other of its networks, also from one without the option,
  so closing one Installation does not wait for the others.
- **An existing network is replaced when nothing runs in it.** Podman cannot
  change the option, and replacing the network stops its containers. A deploy
  that keeps services running leaves it and says so in its log; `vsd restart`
  stops them all and closes it. `vsd doctor` and `installation show` name what is
  still open.
- **The network is not part of a Plan.** An older Plan keeps its text and its
  services their unit files; how a network is made is this server's.

Cost: a published port of one Installation is no longer reachable from another
one by the host's own address, only by `host.containers.internal`.

## D56. A lost connection ends the command

**Accepted**. Refines D5, D7 and D33.

A connection can end at any moment: the network drops, a laptop sleeps, the
server restarts. For vsd these are one case. It would be possible to connect
again and go on with the remaining steps of a deploy, but then something changes
on the server at a moment nobody chose, perhaps hours later, and against a state
nobody looked at.

- **vsd never connects again by itself** and never submits the next step of a
  chain after a lost connection. `deploy`, `rollback` and the prunes stop where
  they are, as they do after Ctrl-C.
- **Ctrl-C is not a lost connection.** `ssh` does not end at it, so vsd still
  learns how far the operation came. At a question it means no: the Revision the
  command made is removed.
- **The operation that was accepted goes on.** It belongs to the server (D5), and
  its outcome is recorded.
- **The error says what the person needs:** that the connection was lost and, if
  known, why; which operation was running or whether its outcome is unknown; and
  the command that finds out. Going on is a command the person runs.

- **A connection that ends without a word is noticed within about a minute**, by
  the keepalive of `ssh` on one side and the pings of the session on the other
  ([transport](contracts/transport.md#how-a-lost-connection-is-noticed)).

Considered: connecting again within a short time and only waiting for the running
operation (two behaviors for one event, and a person cannot tell which one
applies).

## D57. A service can be kept from the internet

**Accepted**. Refines D54 and D55.

Nobody reaches a database from outside, but it could itself open connections
anywhere, and so could whoever broke into it.

- **It is a field of the service in the manifest**, `internet = false`, default
  `true`. What a service needs is a property of the application, the same in
  staging and production, so it is no setting of an Installation. The core
  states the wish; a backend that cannot fulfil it must refuse the Plan.
- **The wish covers everything outside**, also the local network and the host
  itself, not only public addresses. What stays are the services of its
  Installation and the members of the networks of the Store it joins, which are
  closed too (D54).
- **The others keep their way out.** With Podman the services then meet on a
  second, internal network of the Installation; those with internet are also on
  the first. A name exists only on the second, so it has one address.
- **Published ports stay.** The question is who the service may call, not who may
  call it, and a rootless Podman forwards a host port into an internal network
  too.
- **Without the field nothing changes:** the units are byte for byte the ones of
  0.8.0, and no service restarts at an upgrade.

Rejected: an internal network instead of the Installation's own, which takes the
internet from every service; Compose's networks in the manifest, a second thing
to name and connect for one yes or no; a firewall rule per container, which a
rootless account cannot keep across restarts. Cost: the first use restarts every
service of the Installation once.

## D58. The server keeps the installation config

**Accepted**. Refines D29, D36 and D54.

Until 0.8.0 the published ports were a file beside the local copy of the
config files, and every push sent it. Two people could undo each other's port, a
clone without the file had no way to change one, and the file said nothing about
which ports and networks there are to set.

- **The Installation owns its ports and networks; the Release only declares
  them.** `project.toml` says `ports = { http = 8080 }` and `networks = { edge =
  ["shop"] }`: names of the Project. The Installation says which port of the
  server and which network of the Store each one is. The values are in every
  Revision, so the server has them and a Revision still says everything that
  runs.
- **A change is a new Revision**, made on the server from the installed one
  ([D66](#d66-a-new-version-is-made-over-the-installed-one)): the
  same Release, the same config files, other values. `installation edit`, `set`
  and `deploy --port` say what changes and nothing else, so nobody sends a
  value they did not touch. `edit` also sends the values it showed, and the
  server refuses one that somebody else changed meanwhile. A Revision with files takes the
  installed values along, and a change of a value does not make another person's
  files stale.
- **Nothing is guessed.** A network the Release declares needs an answer, also
  "none"; without it no Revision is made. A port without an answer is closed.
  A value that is missing in a text or a command stays as it is; closing takes
  `false`.
- **A change starts no other code.** A newer Release that waits for its first
  deploy stays where it is: the change is made over what is installed.
- **A change that does not happen leaves nothing.** The Revision that
  `rollback`, `deploy --release`, `installation set` or `edit` made for itself is
  removed again when a person says no, or when the server refuses to make or prepare
  it, also one with edited config files (D67). One that was prepared and then refused waits
  ([D69](#d69-what-was-refused-waits-as-the-prepared-version)), and so does one the server may still be
  working on; the error says how to go on and how to drop it. A Check asks the host for the ports and
  networks before the question, so nobody agrees to what cannot happen.
- **A rollback is whole.** It repeats one earlier Revision: Release, config
  files, ports and networks. The table before the question says what goes back.
  Nothing is merged, so what runs is always one Revision somebody can name.
  When the copy has the code that runs already, the table names the Revision
  that ran last with other code; the target stays what was asked for.
- **Code that was left does not return by accident.** When older code
  replaces newer code, by a rollback or by `--allow-downgrade`, the Installation
  remembers the packages of all later Releases that ran. A push or a deploy of
  one is refused without `--allow-rolled-back`.
- **An older commit in a new Release is said, not refused.** A job run again
  publishes old code under a new number. The table says so when the commit came
  before the one that runs, as far as the local repository knows, or when the
  version is lower.
- **A file in Git is optional and never the truth.** `installation create` reads
  `deploy/installations/NAME.toml` for the first values; later a file counts only
  when a command names it. The server remembers what the file said last and who
  changed a value since. So a file that says nothing new changes nothing, and
  one that would undo somebody's change is refused without `--overwrite`. A name
  the Release does not declare is an error before anything changes. The
  directory is never part of a Release: a port of one server is not a version
  of the application.

Rejected: the values in `project.toml`, where a port of one server needs a new
Release and is public with the code; a file in Git as the truth, which follows the
branch while the Installation follows its Release; default values in the
manifest, which give one value two homes; a rollback that keeps later changes,
which runs a combination nobody tested.

## D59. The core names a way on, the front end its command

**Accepted**. Refines D3 and D41.

A refusal of a rule is of use only with a way on, and for a while the rules
wrote it as commands and options of `vsd`. So the domain knew the CLI, and
another front end would have shown its users commands they do not have.

- **A rule says what is wrong and names the way on as a `Remedy`**, a typed value
  of the domain: `AllowDowngrade`, `CreateNetwork(edge)`. It travels in the
  state of a failed operation and in an `ErrorReply`, and is in the JSON of both.
- **The front end says how.** The CLI turns a remedy into its `try` and `or`
  lines in one place, with the Target and the Installation of the error.
- **The test `boundary` of `vsdeploy-backends` keeps it so**: it refuses a command
  or an option of `vsd` in the sources of every crate but the CLI and the
  workspace, which is the client's own library.

Rejected: a typed value for every refusal, a second list of all rules that only
the remedy would use; advice the CLI finds by reading the text.

## D60. The local copy goes back with a rollback

**Accepted**. Amends D36. Its rule for a copy with changes is replaced by
[D67](#d67-an-edited-config-file-goes-with-the-next-change): after a rollback each file without an edit
follows, and each edited one stays.

The local copy of an Installation holds files and the Release they are for (D31).
D36 left both as they were, so after a rollback the copy stood on the code that had
just been left, and the server refuses that code (D58). A person who then changed
the title of a site got a refusal about code, and the advice to allow the bad code
again.

- **A copy without unpushed changes takes the files and the Release of the Revision
  that runs now**, the one the rollback made. Nothing is lost: what it held is in a
  Revision on the server. Its next push starts from that Revision, so one that
  somebody pushed during the rollback is still named as unseen.
- **A copy with changes that were never pushed is kept whole**, since nobody else has
  them. The refusal of its push offers the Release that runs, before
  `--allow-rolled-back`.
- **The rollback has succeeded whatever happens to the copy.** One that cannot be
  read or written is a message, not an error.

Rejected: only better advice, which leaves every rollback with a trap behind it;
moving the Release alone, which would send the files of the abandoned Revision with
the earlier code.

## D61. One address for an Installation, in any directory

**Accepted**. Amends D31 and D34.

A person with several applications on several servers could not ask `vsd` what runs
without going into the directory of each. The context (D31) is of one directory, so
it cannot help there, and a second context for the whole machine would have made two
places that say where a command acts.

- **One address, `REMOTE/STORE/PROJECT/INSTALLATION`**, which may be written from its end:
  `web`, `app/web` or all four parts. Three parts could mean two things and are refused.
  In a Project directory one word is an Installation, elsewhere a Project with only
  one. `-i` and `VSD_INSTALLATION` take the same address, and `context use` a whole one
  in place of a Target.
- **What is not written** comes from the variables, then from the context, as before.
  Outside a Project nothing is remembered: a missing part is filled only when there is a
  single thing it can be.
- **A change never chooses a Store.** With several configured it ends and prints the
  whole commands, even if one Store has the Project now: the answer would depend on which
  servers replied. A read looks everywhere and goes on when one Installation fits.
- **A Project is named by the beginning of the address**, with `-p`: `app` or
  `REMOTE/STORE/app`. Only commands of a whole Project take it (its Releases, Installations and
  operations); `-i` already says the Project of an Installation. The three parts
  that `-i` refuses mean one thing here.
- **Everything the server holds is managed from any directory.** What needs the files of the
  Project stays in its directory: publishing, the configuration copy, the context, and a new
  Installation, whose values may come from the Project's file. A deploy without the
  directory cannot see changes that were not pushed, so it says that.
- **A removal needs the name of the Installation.** "The only one there is" may be
  another one than yesterday.
- **Another Project's address neither reads nor moves the context** of the directory
  the command runs in.
- **`status`, `logs`, `start`, `stop` and `restart` take it as their argument.** They have
  no other object, so the first word keeps one meaning, which is what D34 protects.
- **`vsd status` without a name is the tree of everything** outside a Project, and with
  `--all` in one. A bounded number of servers is asked at a time, with a bounded wait; one
  that does not answer keeps its line.
- **Each part of the address has its own line** in the tree, so a server and a Store have room for
  their own facts. `--depth` says where the tree ends, `-o wide` how much a line says.
  The last level sums up what is hidden, so a short tree never looks healthier than a
  long one. A level goes by its name, or by its number for a person who types.
- **TAB completes from names this machine has seen**, never from a server: a key press that
  waits for SSH, or asks for a passphrase, is worse than a missing name. Commands that
  learn names keep them in one file of the state directory. Only completion
  reads it, so an old name in it can mislead nobody but the person who sees it on the line.
  Numbers of Releases and Revisions come from the journal, operations from the tickets,
  services and configs from the Project directory.
  The scripts ask a hidden `vsd __complete` first and complete commands, options and files
  themselves.
- **`install.sh` installs the scripts, as a package would**, and there is no command for it. A command
  that prints thousands of lines is of no use to a person, and a script put in place by hand is old
  after the next upgrade. All three shells get theirs, so nobody chooses one. A line in the
  person's own configuration is added only after a yes.

Rejected: a Project chosen for the machine (`vsd use`), a hidden state that makes the
same line act in two places on two days; a register of Installations kept on the machine that
commands resolve names with, which is wrong as soon as somebody else deploys; the
dynamic engine of `clap_complete`, still unstable; two parts read as `STORE/PROJECT` when no
Project fits; `--verbose`, which would mix more objects with more facts; a server and its only Store on one
line, a shape that changes with the second Store.

## D62. A failure is told by what is so now, with its evidence

**Accepted**. Refines D51 and D59.

The error of a failed deploy named a command, a phase and an operation, and held the
service's last words in one line of text with `|` between them. What a person needs
first, whether the application runs and why it does not, had to be put together from it.

- **The first line says how the Installation is**: `production is not ready: api of Release 4
  (1.3.0) did not start`, or `production runs as before: …`. The command and its
  phase are in the steps above it.
- **The evidence is data.** The server records a `Symptom` per service or artifact: what went
  wrong, the last failed health check, the last lines it printed. The operation has it and so has the
  Installation's attention, so `vsd status` shows the reason a day later. The program's lines
  come before Podman's and the service manager's, which mostly say that it exited.
- **Advice is a command to paste**, with the whole address. What a refusal can allow is the
  command that was typed with one more option, because a hint such as `--restart db` leaves
  the rest to be remembered. An option that says yes to a loss is never added by itself.
- **`vsd status` leaves out what is well.** A row is there when it says something to
  know or to do; `-o json` always has everything.

Rejected: the CLI cutting the text of an error into lines, which breaks with every wording; the
whole log in the error, which hides its end; going back by itself after a failure (D36).

## D63. A command inside a service is a session of its own

**Accepted**.

A person wants a shell in the running application, a `psql`, a dump into a file. Other tools hand
this to the engine's own command over `ssh -t`, and each pays for it: the words of the command land
in the sudo log, a lost connection leaves the program running and holding its locks, a cut
output ends with exit 0, a key sequence of the engine is swallowed.

- **`vsd exec` is a request of the ordinary session** and takes the whole session. So it has the same login, the
  same sudo rule, the same check of the version, and needs no second way into the server.
- **It is no operation.** It would block deploys while somebody reads a table, and there is nothing to
  resume or to wait for.
- **The command never outlives its client.** Podman does not end a command when its own client goes
  (checked with 5.4). So vsd marks what it starts with an environment variable and ends by this
  mark, at every way out, also after a server process was killed.
- **The exit code comes after the last byte, and its absence is an error.** A dump that ended with 0 is whole.
- **Input is sent on credit,** so a command that reads nothing cannot hold up the pings of its session.
- **The record says who, where and when, never what.** An administrator can see that somebody was in
  production. The words may hold a password, so they are in no record and no log.
- **No `-i` and no `-t`.** They name the Installation and the Target everywhere else. What they ask for in
  Docker is found out: input always passes, a terminal is given when there is one.
- **vsd's own failure is 125,** as Docker and Podman have it, since 1 belongs to the commands.

Rejected: `ssh -t … podman exec`, for the reasons above; a record of the command with its secrets masked,
because no rule finds every secret; ending the command only when its input ends, which `sleep` never notices.

## D64. A development version is another command

**Accepted.** A person who works on vsd also deploys with a released one. Both on one machine must not
get in each other's way: they speak different protocols, and each may write files the other cannot read.

- **`install.sh` installs a `-dev` version as `vsd-dev`** and a release as `vsd`. The version decides, so
  there is no option to forget, and an archive and a checkout behave the same.
- **The name of the program file decides what it is** (`Edition` in `vsdeploy-workspace`), not its version. A build that runs
  from its build tree is `vsd`, so tests and VM suites need no other name, and a release
  commit changes only the version.
- **Nothing on the machine is shared but the Project's files:** `vsdeploy-dev` stands in for `vsdeploy` under
  the XDG directories and `PREFIX/libexec`. Its files in a working copy are in `.vsd/dev/`, inside the directory that
  released versions already keep out of Git and out of a Release.
- **Its Remotes are its own.** A development client with the profiles of the released one is one command away from
  replacing the server that one needs, and a Store that a newer server opened does not go back. The
  profile it prints to start from names another account and another path of `vsd-server`.
- **A text gets the command's name where it is printed.** Every message, also one from a server, says `vsd`; the
  CLI writes `vsd-dev` for it when that is its name. Hints are made to be copied, so a wrong name would run
  the other version. Output of applications is not touched.

Rejected: shared profiles with a field for the version, which a released vsd refuses as unknown; an option of
`install.sh`; the version instead of the file name, which changes every text the tests compare with each release;
the name as a parameter of every message in every crate, and of the server, which does not know it.

## D65. A one-off command is an operation in a container of its own

**Accepted**.

A migration or an import must not depend on a laptop that stays awake, and must be able to run while the application is
stopped. `exec` can do neither.

- **`vsd run` is an ordinary operation** of the Installation. It gets the journal, the log, the cancel and
  the lock for nothing: no deploy replaces the image under a migration.
- **The container is the one a check gets, with the volumes and networks of the service.** No published
  port and no name on a network, so it takes nothing from the service that may run beside it. The entry point
  of the image is not used, as for a check: one rule for every command a person writes.
- **It takes the active version,** which is what runs or ran last, and names it: who published a migration may
  take it for the one that runs. The request carries the Revision the person was shown, and is refused when
  another became active since. A task of the version that is about to be deployed is a
  step of the deploy, which is planned separately.
- **The operation succeeds when the command ran,** as a Check does (D11). The exit code is its result, and the
  exit code of vsd.
- **Its lines are marked in the log** with their stream, so a client that polls the log prints both as they were
  and tells them from the lines of vsd.
- **It has a time limit,** an hour by default: an Installation must not stay busy for ever because of a command
  that hangs.
- **No input.** Whoever answers its questions has to stay, and then `exec` is the command.

The command is in the journal, unlike that of `exec`: an operation holds what it was asked to do. The help
says that it is no place for a password.

Rejected: `exec` for both with an option to detach, two lifetimes behind one word; a log of raw bytes, which no
other reader of an operation log could print.

## D66. A new version is made over the installed one

**Accepted**. Changes D29 and D58.

Until 0.9.0 a new Revision was made over the newest one. A `config push` that somebody had not deployed was
then part of the next change of anybody: a colleague's change of a port, or the `vsd deploy --release N` of a
CI job, put those files into production without naming them. When the newest Revision had a Release that never
ran, a change of a port was refused, and the person had to settle something they had not begun.

- **A new Revision is made over the Revision that is installed,** also while the application is stopped. While
  nothing is installed yet, it is made over the newest one. The same holds for the settings a person is shown
  before a change: they are the installed ones.
- **What waits does not count** until it is switched to: not as the source of files, ports or a Release, not as a
  reason to call a copy stale, and not in what a settings file delivered.
- **One prepared version waits for each Installation.** The next Prepare takes its place. The server removes the
  one that waited together with its Revision and the files only that one had, and the result names it: nobody ever
  switched to it, so it is no part of the history of what ran. A Revision that was switched to stays, also
  when it did not become ready, and a Prepare that fails leaves the one before.
- **Two changes that wait do not add up.** Of two `installation set --no-deploy`, both are made over the installed
  version, so the second does not have the value of the first.

Rejected: a draft on the server that several people add to, which needs an author for every value or takes along
what somebody else left; a deadline for what waits, which removes the work of a person who only went to ask.

## D67. An edited config file goes with the next change

**Accepted**. Changes D29, D30, D31, D33, D58 and D60.

Until 0.9.0 an edit went through `config push`, which made a Revision that ran nowhere, and then through
`vsd deploy`. The number of that Revision was the base of the local copy, and the copy also had a Release, which
a publish moved. So one directory had three things that could be behind (the files, the base, the
Release), a colleague's push made all files stale, and what a push had left waiting went along with somebody
else's deploy.

- **An edit is a file here that is not the installed one.** Nothing else decides it: not who wrote the
  file, not which Revision it came from. Every command that uses the files asks the server for the installed ones
  first. The client keeps one digest per file, of the installed file it was last compared with; it tells an
  edit from a file that is only behind.
- **A file that is only behind is brought up to date, and named.** Nobody has work in it. An edited file
  is never replaced without a question, and its text is then kept in `NAME.before/`.
- **Files are compared one by one.** A colleague's change of another file is no conflict: the new version has
  both. The same file changed at both ends is refused (`changed_on_server`), and a person chooses.
- **`deploy` takes the edits along,** with the Release, ports and networks the command names, in
  one Revision. It names the files, and it asks, also when the whole address was written. `config apply` is the
  same with the files alone. `prepare` takes what `deploy` takes.
- **Where nobody is asked, a script says it.** With `--yes`, `confirm = "never"` or no terminal an edited
  file stops the command unless it has `--with-edits` or `--allow-unpushed`. A forgotten edit in a working copy
  must not reach production from a script, and must not be left out in silence. `--revision N` takes no files
  from here, so it stops for none.
- **What does not happen leaves the edits here.** After a "no" or a failed check the
  files here are still edits, because only what is installed counts.
- **An outcome changes no local file.** Tickets have no effects on the files; the next command compares again.
  So a wait that was cut off, a rollback from another machine and a restored Store need no repair here.
- **`config push` and `config init` are refused with the new command.** They are not aliases: a `config push`
  that switched at once, or an `init` that did nothing, would surprise the script that has them.
- **A stopped application is not started by a change** unless a person says yes to that. Without
  a question `config apply` and `installation set` are refused with the two commands: prepare only,
  or `vsd deploy`.

Rejected: sending every file of the directory, which undoes a colleague's change of a file one never
opened; a merge inside a file, which vsd cannot check for an unknown format; drafts on the server, which need
an author for every value; edits that go along without a word when nobody is asked.

## D68. Deploy takes the code in the directory

**Accepted**. Changes D30, D31, D36 and D58.

A plain `vsd deploy` used to deploy the installed Release again, whatever had changed in the directory, and
warned about it. Whoever edited the code, ran `vsd deploy` and saw it succeed had deployed the old code. After a
`release publish` the same command had one of three outcomes, by what the local copy remembered.

- **What a person has in the directory is what `deploy` and `prepare` take:** the code and the edited config files
  (D67), over the installed Revision (D66). The Release stays an object of its own. The command names it, publishes
  it as the first operation of its chain when it is new, and `release publish` does the same step alone.
- **The same code gets no second Release.** The directory is packed as a publish packs it and compared by digest
  with the Releases of the Project, the installed one first. A Release of a commit has the commit in its manifest
  and so another digest; the directory is packed with that commit too and compared again. So code that CI
  published is recognised, and so is code a rollback left. With a `[prepare]` step the bytes can differ
  each time: no such comparison is certain, and after a rollback the command says so.
- **It says which code:** the branch, the commit and how many files of the package are not in it. This is for the
  person and is not recorded: a Release of a directory still has the source `Directory`.
- **It always asks,** also when the whole address was written, because the address does not say which code. The
  answer covers what the table warns about: an older Release, and code a rollback left. Where nobody is asked, for
  whatever reason, the command names the code with `--release N` or `--publish`, or it is refused
  (`code_not_named`), and the two warnings need their options.
- **`promote` follows the same rule:** without `--plan` it asks, and where nobody is asked it needs the Plan
  (`plan_not_named`). The prepared version may be another one than the script checked.
- **`deploy --revision N` is a rollback without the choice of words:** it copies the Revision, so what runs is the
  newest one (D36). Only the installed and the prepared Revision are taken as they are. The guards for older code
  and for code a rollback left stay on, which `rollback` lifts by its name.
- **The mark of a rollback lasts until the code runs again.** Allowing it for one command no longer removes it, so
  after a "no" the next deploy warns again.
- **Outside the directory there is no code.** `deploy` and `prepare` are refused without `--release N` or
  `--revision N` and name `vsd start` for whoever wanted what is installed to run.

A Release that was published for a deploy which then was declined or failed stays. It is what `release publish` would
have made, the next deploy of the same code finds it, and `release prune` removes it with the others.

Rejected: a warning only, as before; a refusal that asks for `--publish` in a terminal too, since the question already
shows the code; a new command `ship` beside `deploy`; matching code by commit alone, which misses uncommitted files.

## D69. What was refused waits as the prepared version

**Accepted**. Changes D36, D58 and D66.

A version that did not pass its Check used to be removed with its Revision. The person who had a reason outside of it
(a port another program held, a registry that was away) built and uploaded the same thing again, and could not say
that it was the same. And a version that waited was hard to see: `status` spoke of the newest Revision, which was not
always the prepared one, and the command that took its place said so only afterwards.

- **A refusal after the Prepare leaves the version prepared,** with the reason: a failed Check, a Promote refused
  before anything stopped, a step the server did not accept. `vsd check --plan ID`, then `vsd promote --plan ID` go on
  with the very same bytes, files and settings. This holds for `deploy`, `rollback`, `config apply` and
  `installation set`. A Plan whose newest Check failed still cannot be promoted.
- **A person who says no leaves nothing,** and so does Ctrl-C at the question or a Prepare that failed: nobody wants
  to go on with that.
- **It is still one version, in one place** (D66), so there is no deadline: `status` says since when it waits and
  what its Check found, `revision list` has it as `prepared`. It goes when it is switched to, when another one is
  prepared, or with `vsd prepare --drop`, which removes its Revision too. The number is not given again.
- **Whoever takes its place is told first.** A command that will prepare another version names the one that waits, its
  age and its Check, before it makes anything.
- **A port it keeps is refused by name.** The refusal of another Installation says that the version does
  not run, and how to drop it.
- **`prepare --revision N` copies as `deploy --revision N` does** (D68), so what is promoted later is the newest
  Revision. `revision copy`, which made a Revision that waited nowhere, is gone and names it.
- **History begins when a switch begins.** A Revision whose Promote stopped the old version reads `did not start` when
  it did not come up, also after an interruption; only what nobody switched to reads `never ran`.

After a switch that failed the advice has a third line, `vsd start`: when a database was away, the version is good,
and neither a rollback nor another deploy is needed.

Rejected: a deadline, since no process of vsd runs that could keep it and a Revision holds passwords anyway; several
versions that wait, which asks again which one a command means.

## D70. The first deploy makes what it needs

**Accepted**. Extends D67 and D68.

A first deploy took five commands in an order nobody could guess: `installation create` was refused before the first
Release, `deploy` before the Installation, and the config files came last. And the word an example puts in the
place of a password was only spoken of, so a database started with it.

- **`deploy` and `prepare` make the first Installation of a Project on a Store.** They run the steps `release
  publish` and `installation create`, start the required config files from their examples, and go on. Each step is
  shown and is a command of its own; nothing new exists at the server.
- **Only a person makes one, and types its name.** The question names the server: with the wrong one in the
  context every Project looks as if it had no Installation. Where nobody is asked, nothing is made.
- **Only the first.** Beside others an unknown name is a mistyped one: the error lists them and does not say how to
  create it.
- **The name is asked before the build,** so that a wrong server gets nothing. The ports are asked after it, because
  the server knows them from the Release.
- **What was agreed to stays** when the deploy stops later: the Release, the Installation and the files here. The
  error names the steps.
- **The values are those of the newest Release,** as for every `installation create`, also with `--release` of an
  older one. Where the two declare other ports or networks, create the Installation first and give them to `deploy`.
- **A required file nobody has starts from the example of the code that goes,** also later, when new code needs a new
  file. The table says `from the example, not edited`. A job in CI has no such file and is refused; its error says
  how to send it once.
- **`CHANGEME` in a new or edited file is an error** (`example_value`), found before the build once there is an
  Installation; `--allow-changeme` takes it. In an installed file it is only named: the application runs with it, and a
  deploy that worked must not stop.

Rejected: an answer ready for the name, which is agreed to without reading; making an Installation by `-i NAME` beside
others; a check for other example values, since vsd does not know the format of a file.
