# Session protocol

The session protocol, version 42 (35 in 0.9.0) (`crates/vsdeploy-protocol`). Application
logs support polling after a backend cursor ([decision 21](../decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)). Background: [decision 7](../decisions.md#d7-operations-are-tickets) (tickets), [decision 13](../decisions.md#d13-configurable-session-authorization)
(session authorization), [decision 17](../decisions.md#d17-protocol-messages-are-rust-types-not-protobuf) (Rust types, `postcard`, equal versions), [decision 19](../decisions.md#d19-uuids-in-the-standard-hyphenated-form) (UUID
text form), the session rules in [architecture](../architecture.md#sessions).

## Layers

```text
SSH byte stream
  + frames: length + kind + body
      + message frames: one postcard-encoded message
      + chunk frames: upload or download bytes, including log pages
```

The crate is sans-I/O: `encode`/`append_chunk` append frames to a buffer and
`FrameDecoder` is fed with bytes as they arrive. Client and server bring their own
async I/O; the crate has no async code (server.md).

## Frames

| Field | Size | Rule |
| --- | --- | --- |
| length | u32 big-endian | length of kind + body; 1 … 1 MiB, checked before allocation |
| kind | u8 | 1 message, 2 chunk; anything else is a protocol error |
| body | length − 1 | message: postcard bytes without trailing data; chunk: u32 request ID + 1 … 64 KiB of data |

A malformed frame ends the session: the byte stream has lost its framing.
`describe(frame, sender)` renders any frame for debugging and logs ([decision 17](../decisions.md#d17-protocol-messages-are-rust-types-not-protobuf)); the
sender is needed because postcard is not self-describing. Chunk contents are never
rendered, only their size.

## Handshake

1. The client sends `Hello { protocol, client_version, expected_store }`.
2. The server answers `HelloReply { protocol, server_version, store, refused }`.
   The session continues only if both protocol numbers are equal and `refused` is
   empty; otherwise the server closes after the reply. Refusal reasons: another
   protocol, another Store than `expected_store`, no Store of that name, a Store
   that cannot be opened. `store` is empty in the last two cases. The refusal
   names the side to upgrade, the one with the lower protocol
   ([decision 43](../decisions.md#d43-the-older-side-is-the-one-to-upgrade)). The server migrates a Store of an older schema only once
   it has accepted the client, before the reply. The
   client does not rely on the refusal: it also ends a session whose reply
   names another protocol or another Store than it expects.

The server (`crates/vsdeploy-server-core/src/session`) answers requests in the
order they arrive and ends a session that sends nothing for 60 s (clients ping
every 10 s; both times are constants of the protocol crate). Content a command consumes is put before the command ([decision 28](../decisions.md#d28-content-before-intent)): a
refused `Put`'s chunks are read and dropped; a chunk of a request without an
open `Put` ends the session, and a `Put` still open when the session ends is
dropped with its file. On a host without linger or a running user manager
every `Put` and new submission is refused with `Refused` and the remedy; reads
and a repeated submission of an accepted operation (its stored state) still
work.

### The end of a session

A client ends a session by closing its side; the server then exits with 0. When
the server ends it, its last message is `Closing(SessionEnd)` with the reason
(`crates/vsdeploy-protocol/src/session.rs`):

| `SessionEnd` | Reason |
| --- | --- |
| `Idle` | the client sent nothing for 60 s |
| `Violation` | the client broke the protocol: a malformed frame, a chunk nobody asked for |

The process then exits with 1, as after an error of its own, whose text goes to
stderr. A client that finds the session gone when it writes first reads what the
server still sent, so the reason is not lost. Before the handshake is done there
is no `Closing`: the reason is `refused` in `HelloReply`.

`Hello` and `HelloReply` never change and contain no enum that can grow, so peers
of different versions can always read them. A test pins the layout of exactly
these two types and the values they hold (`StoreId`, `Version`).

## Equal versions

`PROTOCOL` is a number in the crate. A test computes the digest of the layout of
every message after the handshake (`serde-reflection`, a dev-dependency under
MIT/Apache-2.0) and compares it with a pinned value: changing any message fails
the test until `PROTOCOL` is raised and the digest updated. Identifiers and
validated values travel as named newtypes around their text form, so the layout
names them and the encoding stays the plain text ([decision 19](../decisions.md#d19-uuids-in-the-standard-hyphenated-form)).
The same number covers the JSON of the bootstrap commands
(`crates/vsdeploy-protocol/src/bootstrap.rs`), which a second test pins; the
client compares `vsd-server --version` before it reads any of them.

## Requests

After the handshake the client sends `ClientMessage::Request { id, body }` and
`Ping(n)`; the server sends `ServerMessage::Reply { id, body }` and `Pong(n)`. The
client chooses `RequestId` (u32), unique while the request is open; requests may
overlap.

| Client request | Reply |
| --- | --- |
| `Put { project, content }`, then its chunks | `Stored(Content)`, the same answer whether or not the Store had the content (below) |
| `Submit(Submission { operation, expected_project, request, step_of })` | `Accepted(OperationView)`; same detailed view as `Status`, including on replay with the same request digest. `NotAccepted(ErrorReply)`: refused before anything was recorded (below) |
| `Status { operation }` | `Status(OperationView)`: kind, access class, scope, the Installation's name, state with phase or result, cancel request, server version, times, and once it succeeded its `detail` (below); a Check that has not succeeded has `Checking(CheckRunsView)`: its Plan, the declared check names and the runs recorded so far. A running Check's phase is `RunningCheck { index, total, name }`, `index` counting from 1 |
| `Changes { project, since, limit }` | `Changes(ChangePage { records, next })`; `limit` is 1 … 500 |
| `Query { project, query }` | `Query(QueryResult)`: the answer type the query declares |
| `Exec { project, start }` | `ExecStarted(ExecId)`; the session is then about the command alone ([below](#exec)) |
| any | `Error(ErrorReply { code, message, candidates, remedy })` |

- `request` is the domain command itself (`OperationRequest`, one variant per
  first-release mutation, [domain](../domain.md#operation-journal-record)). A
  command holds only what the client decides, so decoding it is safe; domain
  aggregates are never decoded from the wire. The server loads the command's
  subject, refuses with `project_mismatch` before any effect if it belongs to
  another Project than `expected_project`, and derives scope and access class;
  an object of the Store (a network) belongs to no Project, so any
  `expected_project` or none fits, while an object of a Project is refused
  without one;
  a Cancel takes them from the operation it cancels. Every object the command
  declares (`Command::references`: the Revision of a Prepare, the Plan of a
  Check or Promote, the Release of a new Revision, the Revision of a removal or of a
  copy) must exist in its scope, or the submission is refused `NotFound`.
- **`NotAccepted` versus `Error` ([decision 27b](../decisions.md#d27b-admission-every-reference-checked-refusal-certified-by-types)).** `NotAccepted` answers a refusal
  decided before the commit: invalid request, missing or out-of-scope object,
  Project mismatch, busy Installation, operation ID used with another request,
  Cancel of a finished operation, session policy, content not put in this
  session. No operation, change entry, worker, log or workspace exists for
  it. `Error` after a `Submit` means the outcome
  is unknown: the client keeps its ticket and asks with `Status`.
- **What the client takes as an answer.** An `Accepted` counts only when it
  names the submitted operation and kind and the scope the server derives
  from the command's subject: the session's Store, `expected_project`, and
  the Installation of an Installation command (none for a Project or Release
  command; no Project either for a command on a network; a Cancel may name any
  Installation of that Store and Project, or the Store itself).
  A `Status` counts only for the asked operation in the session's Store.
  Anything else leaves the outcome unknown, as an `Error` does.
- The request digest is SHA-256 of the encoded expected Project and request.
  Client and server compute it the same way; the server never takes it from the
  client.
- **Content before intent ([decision 28](../decisions.md#d28-content-before-intent)).** Release publish and Revision create name their bytes in the command (`Payload { size, digest }`) and
  declare them as `Content`: `SourceArchive(payload)` or `ConfigSet {
  installation, payload }`. The client first sends `Put { project, content }`
  with the bytes as chunks on its request ID (none for empty content). The
  server writes them to a file of that request, checks size and digest, and
  stores them under their digest; it answers `Stored` the same way whether or
  not it had them, and never tells otherwise. A larger announcement than the
  kind allows (a source archive 128 MiB, a configuration set 16 MiB) is refused
  with `InvalidRequest` before any byte is read; different bytes are refused
  with `InvalidRequest` and nothing is stored; a configuration set is put only
  for an Installation of `project`, and is `Refused` once its removal began. `Submit` carries no bytes. It may refer
  only to content put in the same session, unless its operation ID is already
  stored (a repeated submission), and acceptance checks the content is stored.
  A `Put` is not an operation: no ticket, no journal entry, harmless to
  repeat.
- Progress is observed by polling `Status` and `Changes`; there is no push.
- A session that is asked for an unfinished operation looks every 10 s whether its worker is gone,
  and then records it as interrupted. When it cannot (a full disk), the answer after a second look is
  an `Error` with the reason, so that a client does not wait without end.
  An operation's log is polled after a byte offset (`OperationLog`, [decision 21](../decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor));
  `logs --follow` polls application logs after a cursor (`InstallationLogs`
  with `after`).
- A `Cancel` is answered with its finished state: the request is recorded on
  the target, which stops at its next step; a finished target is `Refused`
  ([architecture](../architecture.md#operation-model)).
- A change record names the changed object (Release, Installation,
  Revision, Plan, network or operation) and the operation that changed it; which rows a
  mutation writes is rule S4 of [store](store.md#changes).

## Queries

Reads follow the pattern of commands ([decision 8](../decisions.md#d8-one-operation-pipeline-in-the-client)): each query is one type whose fields
are its parameters; `impl Query` declares its subject and access class (`Read` or
`PrivateRead`), and `queries!` in `crates/vsdeploy-protocol/src/query.rs` is the
only list, pairing each query with its answer type. The server loads the subject,
refuses `project_mismatch` like for a command, and answers with that type only.

| Query | Subject | Class | Answer |
| --- | --- | --- | --- |
| `ReleaseList { limit, before }` | Project | R | `ReleasePage { releases, next }`, newest first; each `ReleaseSummary` has ID, sequence, version, source, creation time, package digest, creating operation, artifact names, `used_by` (Installation, name, active / prepared / Revision, and the numbers of its `revisions` of the Release; a Release with any is kept by remove and prune) and `last_started_at` (the last successful Promote, start or restart of one of its Revisions); `next` is the following page's `before` |
| `ReleaseShow { release }` | Release | R | `ReleaseDetail`: the summary, each artifact's `ArtifactView` (image ID, content digest, the registry reference it was `pulled` from, if any, and `made_by`, the publish that made the image; [decision 22](../decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store), [decision 24](../decisions.md#d24-a-build-whose-inputs-did-not-change-is-not-run-again)), declared services with their `on_change`, configs with `required`, resources with storage, and `declared` (`DeclaredSettings`: per service its ports and its networks with their names) |
| `ReleaseExamples { release }` | Release | R | download: `ExamplesDownload { release, payload }`, the example file of every declared config as a configuration set |
| `InstallationList { limit, after }` | Project | R | `InstallationPage { installations, next }` by name, without removed ones; each `InstallationEntry` has the `InstallationSummary` and the `runtime` the backend observes while the list is answered, every row of the page in one look at the backend ([decision 30](../decisions.md#d30-the-client-keeps-as-little-state-as-it-can)); the summary has ID, name, lifecycle, newest Revision, run intent, the active selection with its Revision's number and its Release's sequence and version (`ActiveView`), the prepared selection, attention, `since` (the end of its last successful Promote, start, restart or stop), `created_at` (when its creating operation finished) and `baseline` (the Release sequence a Promote is compared with, [decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) |
| `Overview { limit, after }` | Store | R | `OverviewPage { rows, next }`: every Project of the Store with its Installations that are not removed, by Project name, Project ID and Installation name. A row has the Project (`name`, `id`) and an `InstallationEntry` as in `InstallationList`, or none for a Project without Installations |
| `StoreDescribe` | Store | R | `StoreDescription { backend, backend_version, free_bytes }`: the backend of the Store, the version of the software it drives (asked for at most 2 seconds) and what the runtime account can still write there. A fact that cannot be read is absent |
| `Find { project, installation }` | Store | R | `FoundProjects`: the Projects with that name, and those whose ID starts with it, at most 20, each with its Installations, or with the one named, at most 20; `more` says that there are more such Projects. Nothing is observed |
| `InstallationShow { installation, observe }` | Installation, or Project for a name or prefix | R | `InstallationDetail`: the summary, resources with storage and state, the newest Revision (Release, config **names**, bindings, provenance), its `settings` (`SettingsView`, below), the observed runtime when `observe` (else `None`: a command that only needs the records runs nothing on the host; per service its state, whether it runs the active definition, and `ServiceFacts` ([decision 26](../decisions.md#d26-what-the-server-reports-about-a-running-service)): health, failing streak, the newest health check, restarts, start time, last exit, memory, CPU time, tasks, each optional), creating and last updating operations, `waiting` (`WaitingView`: the prepared version when it is not the installed one, with its Revision, Plan, Release, `prepared_at`, `checked`, whether its newest Check passed, `None` when none ran, and `unswitched`, whether it goes when another one is prepared), `failed_check` (the latest Check of the prepared Plan when it did not pass) and `fallback` (with attention: the number of the Revision a rollback would copy) and `went_back` (whether a rollback left code that did not run since) |
| `RevisionConfigGet { installation, revision }` | Installation | P | download: `ConfigDownload { revision, release, settings, base, payload }`, the Revision's files (default the installed one, or the newest while nothing is installed) and the number of that default one, which files compared with it name as `base` ([decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)) |
| `RevisionList { installation, limit, before }` | Installation | R | `RevisionPage { revisions, next }`, newest first by number; each `RevisionEntry` is the `RevisionSummary` (with its `number`, [decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)) with its Release's sequence and version and whether the Revision is `active`, `prepared` or `latest`, `has_run` (a Promote, start or restart of it succeeded, read from the journal), `trouble` (what kept its newest Promote from success, unless it ran since), `switched` (a Promote stopped what ran before for it, whatever came of it) and its `changes` against the Revision it was made over (configs added, changed, removed, the Release changed and which it was before (`release_before`), and `settings`: each value that differs with `before` and `after`; compared on the server, config digests never leave it); a copy's summary has `copied_from { revision, number }` ([decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)); `next`, the number of the page's last Revision, is the following page's `before`; it need not exist any more |
| `RevisionShow { installation, revision }` | Installation | R | `RevisionEntry` of one Revision of the Installation |
| `PlanShow { installation, plan }` | Installation | R | `PlanView` of the Installation's prepared Plan, as its Prepare answered (below), compared with what runs; any other Plan is refused, as a Promote of it would be |
| `OperationList { installation, limit, before, steps }` | Project, or the Installation when given | R | `OperationPage { operations, next }`: an `OperationEntry { operation, command, about }` per command of the Project (or of one Installation), newest first in the order they were accepted, whoever sent them. Operations whose `Submission` named the same command (`step_of { chain, first }`: `Deploy`, `Configure`, `Apply`, `Prepare`, `Rollback` or `Prune`, and its first operation) are one entry, in the place of the newest: `operation` is then the newest while it runs, else the newest that did not succeed or whose Check did not pass, else the newest, and `command` is `CommandView { chain, started_at, finished_at, count, steps }` with at most its 100 newest operations. `steps` gives every operation its own entry. `about` is the version it was about (`release`, `revision`, and `replaces`, the Revision a deploy was to replace), also when it was removed since. Views have no `detail` |
| `NetworkList { limit, after }` | Store | R | `NetworkPage { networks, next }` by name, without removed ones; each `NetworkSummary` has ID, name, lifecycle and `created_at` |
| `NetworkShow { name }` | Store | R | `NetworkDetail` of the network with this name that is not removed: its `summary` and `members`, one `NetworkMember { project, installation, installation_name, service, aliases, prepared }` per service that an active or prepared Plan attaches to it, running or not; `prepared` when it joins, or has these aliases, only after a Promote |
| `ExecList { installation, limit }` | Installation | P | `ExecPage { execs }`: who ran commands in its services, newest first: ID, service, `caller` (the login the server saw and the name the client gave itself), whether it had a terminal, when it started, when and how it ended. The words of a command are nowhere |
| `Resolve { lookups }` | Project | R | `Resolved { found }`: one `Found { reference, label }` per `Lookup`, in order (below) |
| `OperationLog { operation, offset }` | Operation | P | download: `OperationLogDownload { operation, offset, next, complete, payload }`, at most 1 MiB of the operation's log from `offset` (clamped to its length) with the operation's state, read before the log; `complete` when that state is final and `next` is the end of the log. The cursor is a byte offset ([decision 21](../decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)); a part may end inside a line or a UTF-8 sequence, and the next part continues it |

Installation list pages limit the full entries, including runtime, to half a
frame. If the first entry exceeds that budget, the server returns
`invalid_request`. Otherwise, `next` is the last retained name when rows remain.

The manifest text and whether images are present on the host are not part of
these answers in the first release. Read answers never carry configuration
contents or their digests (a digest of a short secret can be guessed); only
`RevisionConfigGet`, a private read, returns them. An operation log is a
private read too, because build and check output can print anything.

### Queries of the deploy family

A failed operation (`OperationState::Failed`) and the attention it leaves have
`symptoms`: per service or artifact the `subject`, the `trouble` (`DidNotStart`,
`DidNotBecomeHealthy`, `DidNotKeepRunning`, `WasNotBuilt`), the last failed health `check` and
the last lines of `output`. Records of earlier servers have none.

An `OperationView` has `notices`, what the operation came across that is no failure, whether it
succeeded or not: `Killed { service, grace_seconds }`, a service that did not end on its stop
signal and was killed after its stop grace period, and `AlreadyRan { services }`, the services a
start found running and left alone.

`InstallationShow` also
carries `runtime`: the observed state of the active Plan (each service's state,
whether its container runs the Plan's definition, health, restarts, when it
started, its published ports and the `networks` it joins, autostart, and `isolated`: whether its network
keeps other Installations out by address, `None` when the backend did not say, and `unread`: why facts are missing that the backend could not read this time), or why it is unavailable,
read through the backend when the Installation is shown.

### Operation details ([decision 25](../decisions.md#d25-a-finished-operation-answers-with-what-it-did))

A succeeded operation's `OperationView` in `Accepted` and `Status` carries `detail`, built
from the records when the server answers, with the views the queries of those
objects use:

| Result | `OperationDetail` |
| --- | --- |
| `Release` | `Published(ReleaseDetail)`; an artifact whose `made_by` is this operation was built or pulled by it |
| `Installation` | `InstallationCreated(InstallationSummary)` |
| `Network` | `NetworkCreated(NetworkSummary)` |
| `Revision` | `RevisionCreated(RevisionEntry)` with its `changes`: one with files, or a copy with `copied_from` |
| `Configured { revision, kept }` | `RevisionCreated(RevisionEntry)` when a Revision was made, else `Settled(SettingsView)` |
| `Prepared { plan, created, displaced }` | `Prepared(PlanView)`: the Plan with its Revision's ID and number and its Release, its recorded `effects` ([decision 37](../decisions.md#d37-a-deploy-records-what-it-does-to-each-service): per service a `ServiceEffect { action, cause }`, action `Start`, `Stop`, `Replace`, `Restart` or `Keep`, cause `Difference(New | Dropped | Changed { image, configuration, definition } | Unchanged)`, `Dependency` or `Requested`) against the Plan active when it was prepared, published ports, the declared ports it publishes nowhere by service (`closed`), `--restart` names, volumes created; `displaced`, the version that waited and was removed for it ([decision 66](../decisions.md#d66-a-new-version-is-made-over-the-installed-one)); its `networks` (`Attachment { service, network, name, aliases }`), `network_changes` against that Plan (per service and network `Joins { aliases }`, `Leaves { aliases }` or `Renamed { from, to }`), `neighbours` (the members of other Installations on each of its networks, when the server answers); `replaces`, the version it was prepared against (its Revision's number, Release, `run_intent` now, `came_up`, which is `false` when it is installed and did not become ready, published ports, networks, the names of its `configs` and of the `changed_configs`), and for each service `reasons` (`configs` it reads that differ, `manifest` when what the manifest says about it differs, `waits_for`, the services whose change restarts it), and `manifest_changes`: `ManifestChange { service, field, before, after }` for the `command` of a service and its settings for the backend (`container.ShmSize`), as the manifest writes them, for the services both versions have, at most 100 of them and each value cut after 1 KiB; the `source` of both Releases; `baseline`, the Installation's when the Release is older than it; `rolled_back`, whether a rollback left this code; `other_code`, for a copy with the code that runs already, the number of the Revision that ran last with other code; names only, no digest of a file |
| `Check` | `Checked(CheckView)`: the names of every declared check (`declared`) and every check as it ran, up to the first that did not pass: name, service, command, outcome (passed, exit code, signal, timeout), duration, the newest 4 KiB of its cleaned output and whether more was cut. All runs of one view carry at most 256 KiB of output, the checks that failed first and then the newest; the operation log has the rest |
| `Promoted { selection, effects }`, `Selection` | `Started { installation, effects }`: what runs now and what happened to each service: the effects the Promote recorded in its result, which stay when its Plan is removed; for a start or restart what was asked of every service of its Plan (cause `Requested`) |
| `Ran { service, end }` of `run` | `Ran(OperationAbout)`: the Revision and Release whose container the command ran in; the result itself says how it ended, `Exited(code)` or `TimedOut` |
| `Done` of `stop` | `Stopped(InstallationSummary)` |
| `Done` of `cancel` | `Cancelled(CancelledOperation { operation, kind, state, installation_name })`: the target, in its state when the server answers |
| `ReleaseRemoved`, `RevisionRemoved`, `InstallationRemoved`, `NetworkRemoved` | none: the result itself records what went |

`Gone` says that the object the result names was removed since. Removals
record a snapshot in their result because their object is gone afterwards:
the Release's sequence, version and freed images; the Revision's Release and
removed configuration payloads; the Installation's name and its numbers of
Revisions and resources.

| Query | Subject | Class | Answer |
| --- | --- | --- | --- |
| `InstallationLogs { installation, services, lines, filter, after }` | Installation | P | download: `LogsDownload { installation, plan, truncated, cursor, lost, payload }`, the newest `lines` (1 … 10 000) log lines of the active Plan's services (or of `services`) that `filter` selects ([decision 32](../decisions.md#d32-a-log-read-selects-in-the-backend): sources, stream, `since`, `until`, pattern; the backend selects and counts), as UTF-8 text `TIME SERVICE MESSAGE` (UTC, RFC 3339), a line that is not the application's output starting its message with its source (`systemd: `, `podman: `); at most 1 MiB, keeping the newest bytes, with `truncated` set when lines were dropped. `cursor` is an opaque token (1 to 512 printable ASCII) naming where the answer ended; with `after` set to it, the next read answers every line since ([decision 21](../decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor): `since` and `lines` bound only a first read). `lost` says lines since `after` may be missing: the line it names is gone (the journal rotated) and the answer starts at the oldest line left, also when the backend cannot seek to it, or the cursor is not one of this backend's and the answer is the newest lines. Lines are oldest first in every answer, also with a pattern |

Bounded logs are refused while nothing is active, and with the remedy when the
host keeps no persistent user journal. The CLI asks for 200 lines unless told
otherwise.

`InstallationConfigure { installation, release, settings, allow_rolled_back }`
changes the installation config, the Release or both, over the installed
Revision ([decision 58](../decisions.md#d58-the-server-keeps-the-installation-config),
[decision 66](../decisions.md#d66-a-new-version-is-made-over-the-installed-one)).
`settings` is a `SettingsInput { change, file, seen }`: single values
(`Port { service, port, host }`, `Network { network, connection }`,
`Aliases { service, network, names }`), and a settings file with its values,
its commit and `overwrite`. `seen` has the values a person decided on: a value of
`change` that the server has differently by then is refused. The result names the Revision, if one was made, the
values of the file that did not replace the server's (`kept`). `InstallationCreate` has the same
`settings`, `RevisionCreate` the same as `input`. A `SettingsView` has the `values`, what
the Release of the installed Revision (or the newest one, or the Project's newest Release) has `declared`,
that `release`, the commit of the settings file `delivered` last, and the values
`waiting` for names only another Release has.

`allow_rolled_back` on `InstallationConfigure`, `RevisionCreate` and `Prepare`
admits code that a rollback left. `RevisionRemove.prepared` also removes a
prepared Revision with its Plan: `revision remove` sends it, and a chain for the
Revision it made when a person declines or the server refuses it before
anything stopped; a prune does not. `ConfigDownload` and `RevisionSummary` carry the Revision's
settings. `RevisionCreate.allow_stale` makes the Revision although a
Revision with other files or another Release was created since `base` ([decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)).

`RevisionCopy { installation, from, newest }` creates a Revision that repeats
`from` ([decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)): no content is put, `newest` is the newest Revision number the
client saw, and a Revision created since refuses the copy. `Promote` has
`allow_downgrade` (a Release older than the Installation's baseline, which
becomes the baseline once it is ready) and `restart`.

**Selectors, prefixes and numbers ([decision 27a](../decisions.md#d27a-object-references-prefixes-resolved-in-scope-before-submitting), [decision 35](../decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)).** `InstallationSelector` is an
ID, an `IdPrefix` or a name. An `IdPrefix` has 4 to 32 hex digits (dashes
ignored, case folded); a `ReleaseRef` or `RevisionRef` is a number of 1 to 7
decimal digits or else an `IdPrefix`;
an Installation name has the grammar `[a-z][a-z0-9-]{0,47}` and never looks
like a prefix. So a name, a prefix and a number cannot be confused. A name
finds only an Installation that is not removed, an ID or prefix also a removed
one. Only queries accept selectors, prefixes and numbers; commands hold IDs,
so the journal names exactly one object and a repeated submission can never
reach another Installation that took the name meanwhile.

`Resolve` takes 1 to 8 `Lookup`s and answers them from one read snapshot:

| Lookup | Scope | What it finds |
| --- | --- | --- |
| `Release(Named(ref) \| Newest)` | the Project | by ID, prefix or number; the newest Release |
| `Installation(selector)` | the Project | by ID, prefix or name |
| `Revision { installation, revision: Named(ref) \| Newest \| Previous }` | the Installation the lookup selects | by ID, prefix or number; the newest Revision not removed; the Revision that ran last before the active one and still exists ([decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) |
| `Plan { installation, plan: Named(prefix) \| Prepared }` | that Installation | by ID or prefix; the prepared Plan |
| `Operation { installation, operation }` | the Project, or one Installation | by ID or prefix |

Each answer is a `Found`: the `Reference` with the full ID (and the
Installation of a Revision or Plan) and a `Label`, what a person calls the
object: a Release's number and version; an Installation's name and its newest
Revision number (the base of a new Revision, [decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)); a Revision's number with
its Release and that Release's label; a Plan's Revision with the same. The
first lookup that matches nothing fails the query with `NotFound` (a number
that was given and whose Revision is gone says "was removed"; a default the
Installation lacks says how to get it); one that matches several with
`AmbiguousPrefix`, whose `ErrorReply.candidates` lists up to 10 matches with
their creation time and, for an Installation, its name. A whole ID is looked
up like a prefix, so a missing object is found before anything is submitted.

A list's page holds at most `limit` rows and no more than fit in half a
message frame (the first row always); `next` then names its last row, so a
client continues where the page stopped.

## Downloads

A query whose answer type declares a download (`impl Download`, required for
every answer type) announces its bytes in the answer as a `Payload`. The server
sends the chunks on the query's request ID right after the answer, before any
other reply of the session; the client checks size and SHA-256 before it uses
any byte. An empty download has no chunks. Bounded `logs` use the same mechanism.

## Configuration set

The whole configuration of one Revision, in both directions (`RevisionCreate`,
`config pull`, a Release's examples), is a `ConfigSet` of
`crates/vsdeploy-domain/src/config_set.rs`: a postcard-encoded list of
`(ConfigName, bytes)` with strictly increasing names, so one set has exactly one
encoding. There are no paths or modes: every name is a safe basename and every
file is private (0600 wherever it is written). An encoded set holds at most 256
files and 16 MiB; the size is checked before anything is decoded. Its digest is
the upload's or download's `Payload` digest; the server records the SHA-256 of
each file in the Revision.

## Exec

A command inside a running service (`vsd exec`,
[decision 63](../decisions.md#d63-a-command-inside-a-service-is-a-session-of-its-own)). It is no operation: it changes
no record of the application, and nothing of it is worth following once its person is gone.

1. The client sends `Exec { project, start }` with `ExecStart { installation, service, command, terminal,
   input, errors, client }`. The server refuses with `Error` before anything ran: a service the active
   Plan does not have, one that does not run (remedy `StartOrRunOnce`), a host that accepts no
   operations. A command has at most 1000 words of 100 KiB together.
2. The server records who runs it, then starts it, then answers `ExecStarted`.
3. Until the end the session carries only pings and these:

   | Direction | What | Meaning |
   | --- | --- | --- |
   | client | chunks on the request's ID | standard input, when `input` says that there is one |
   | client | `Exec(EndOfInput)`, `Exec(Resize(size))` | the input ends; the terminal has another size |
   | server | chunks on the request's ID | standard output; both outputs when the command has a terminal |
   | server | chunks on the ID `errors` | standard error |
   | server | `Exec(Taken(n))` | the command took `n` more bytes of input |
   | server | `Exec(Ended(how))` | the end, after the last byte of both outputs |

- **Input never stands before a ping.** At most 1 MiB (`EXEC_WINDOW`) may be sent and not yet `Taken`; a
  client that sends more breaks the protocol. So a command that reads nothing does not make the
  session look silent.
- **Output waits for its reader.** The server holds at most 512 KiB; then the command's own writes wait.
- **Output without `Ended` was cut.** The client reports an error then, whatever arrived before.
- **Answers wait only so far.** A client that sends pings or input and leaves 256 KiB of the answers to
  them unread breaks the protocol.
- `Ended` is `Exited(code)` (128 + the signal for a command a signal ended), `ServiceStopped` (the
  container went away under it) or `Failed` (among others when its output could not be read to the
  end). What the command left running in the background is ended before it is sent.
- **The command does not outlive the session.** When the client closes it, is silent for 60 s or breaks
  the protocol, the server ends the command inside the container and records `ClientGone`. When the
  session's own process dies, the next session of the Store finds the record without an end, ends the
  command and records `ServerGone`.

A command in a container of its own (`vsd run`) is the ordinary operation `Run { installation, revision,
service, command, limit }`. `revision` is the active one the client named to the person: when another is
active by then, the command does not run. It succeeds when the command ran, whatever its exit code is; `Ran` has the code. Its output is in the
operation log in lines of the command's own, marked behind the time: `1| ` standard output, `2| `
standard error, `1+ ` and `2+ ` a piece without the end of a line: the next piece of the stream goes on
with it, or it is the last thing the command printed
(`crates/vsdeploy-domain/src/once.rs`). So a client that polls the log prints both streams as they were.

## Errors

`ErrorCode`: `VersionMismatch`, `StoreMismatch`, `InvalidRequest`, `NotFound`,
`AmbiguousPrefix` (the reply's `candidates` list the matches), `ProjectMismatch`,
`Busy`, `Refused` (a domain rule; the message names it), `RequestMismatch`
(same operation ID, other request), `AccessDenied`, `Internal`.
`ErrorReply { code, message, candidates, remedy }` carries candidates only for
`AmbiguousPrefix`. `remedy` is what a person can do about it, a typed value of the
domain (`Remedy`), never a command: the front end that asked knows its own. An answer that does not fit into a frame becomes an `Internal`
error of its request; the session goes on.
The server maps its errors to these codes in one place. Session authorization
([decision 13](../decisions.md#d13-configurable-session-authorization)) is not designed yet; until then the server only answers `AccessDenied`
where a later policy refuses.
