# Domain model

The models of vsd (`crates/vsdeploy-domain`), shared by client and server
([server](server.md)), and the reasons behind them in decisions 9 to 14 ([decisions](decisions.md)). Field lists are
sketches: names and exact types are settled in code, the meaning is settled here.

## Principles

1. **Identity is a UUID newtype, never a name.** Names are labels. No `Default`
   that invents an identity; new IDs are created explicitly (client-generated for
   operations, server-generated for entities).
2. **Immutable snapshots, mutable aggregates.** Release, Revision, Plan and Check
   never change after creation. Installation and Draft change only through
   operations.
3. **Every change is an operation.** Aggregates record which operation created or
   last changed them.
4. **Invariants live in constructors and transition methods** of these types, not
   in the Store or the pipeline.
5. **Loading is checked too.** Each model has a plain `…Record` with public fields,
   the only form the Store reads and writes; `restore(record)` rebuilds the model
   and refuses a record that no sequence of transitions can produce, and
   `to_record()` gives it back. There is no unchecked constructor. Rules across
   models (a Revision's Release exists, one running operation per Installation)
   stay foreign keys and unique indexes in SQLite ([decision 10](decisions.md#d10-sqlite-for-store-metadata)).
6. **Closed enums** for kinds and states; one-variant enums are the extension hooks
   listed in [extensions](extensions.md).

## Map

```text
Store -+- Project (registration) -- Release* (immutable)
       |                               ^
       +- Installation -+- Resource* (permanent bindings: volumes)
                        +- Draft* -- commit --> Revision* (immutable) -- Release
                        +- Plan* (immutable, from Prepare) -- Revision
                        +- Check* (immutable, per Plan)
                        +- selection: prepared Plan, active Plan
Operation* (journal; every mutation, scoped to Store / Project / Installation)
```

## Identifiers and values

| Type | Meaning |
| --- | --- |
| `StoreId`, `ProjectId`, `ReleaseId`, `InstallationId`, `RevisionId`, `DraftId`, `ResourceId`, `PlanId`, `OperationId` | 128-bit UUID newtypes, written in the standard lowercase hyphenated form ([decision 19](decisions.md#d19-uuids-in-the-standard-hyphenated-form)) |
| `CheckId` | the `OperationId` of the Check operation that produced it |
| `DraftGeneration` | `u64`, increases by one with every Draft edit |
| `ReleaseSequence` | `u64`, a Release's number in its Project (1, 2, 3, …), given in publication order and never again; used by the downgrade guard and typed as an argument ([decision 35](decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)) |
| `InstanceIndex` | `u32`, always `0` in the first release ([decision 14](decisions.md#d14-native-names-reserve-an-instance-component)) |
| `ProjectName` | 1–80 characters, no control characters; a label only |
| `InstallationName` | `[a-z][a-z0-9-]{0,47}`, typed in commands ([decision 35](decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)); never the form of an ID prefix ([decision 27a](decisions.md#d27a-object-references-prefixes-resolved-in-scope-before-submitting)); unique among the Project's Installations that are not removed |
| `IdPrefix`, `ReleaseRef`, `RevisionRef` | what a person types for an object: 4 to 32 hex digits (or a whole ID); for a Release or a Revision also its number, 1 to 7 decimal digits, which wins over a prefix of digits only ([decision 35](decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)) |
| `LogicalName` | `[a-z][a-z0-9-]{0,47}`: services, artifacts, resources |
| `ConfigName` | a safe file basename |
| `RelativePath` | Project-relative, no `..`, no absolute paths |
| `Argv` | non-empty list of non-empty strings without NUL |
| `Digest` | SHA-256 of a payload |

## Project definition (from `project.toml`)

Parsed once, by the shared parser, into a validated `ProjectManifest`. Schema
4 ([project contract](contracts/project.md#manifest-schema-4)). A manifest may be incomplete
(for example after `project init`: no version or services) and
reports what is missing; only a complete one becomes the `ProjectDefinition` a
Release keeps.

```text
ProjectDefinition
  name: ProjectName, version: String (display only)
  sources: SourcePatterns { include, exclude }
  artifacts: Map<LogicalName, Artifact { source: ArtifactSource }>
      ArtifactSource::Build(BuildSpec { context, file, pull, memory, cpus, timeout })
      ArtifactSource::Image(ImageReference)    REGISTRY/PATH[:TAG]@sha256:DIGEST
  services: Map<LogicalName, Service { on_change, artifact, command, user, environment,
      env_file, configs, volumes, tmpfs, read_only, cap_add, ports, depends_on,
      healthcheck, stop_grace_period, limits, networks, internet }>
      OnChange::{Restart, Confirm}
  configs: Map<ConfigName, ConfigSpec { example: RelativePath, required, secret_hint }>
  resources: Map<LogicalName, ResourceSpec { storage: Storage, management: Management }>
      Storage::Volume                    Management::Unmanaged
  prepare: Option<PrepareStep { command: Argv, outputs, timeout }>
  checks: Vec<CheckSpec { name: CheckName, service, command: Argv, timeout }>
  deployment: Option<BackendDeployment> (at most one backend section, parsed by that backend)
```

- `[management]`, `[management.driver]` and resource `management` tables are
  refused: "managed resources are not supported yet".
- `OnChange` ([decision 23](decisions.md#d23-what-a-deploy-does-to-each-service); `on_change` in the manifest, default `restart`) is what a
  deploy may do to a service whose definition changed: replace it, or, with
  `Confirm` (a database), refuse until the deploy names it.
- `networks` declares names of the Project for networks of the Store, each with
  the names the service has there: `Map<LogicalName, Set<alias>>`. Which network
  that is, the settings of the Installation say
  ([decision 58](decisions.md#d58-the-server-keeps-the-installation-config)).
- `internet = false` ([decision 57](decisions.md#d57-a-service-can-be-kept-from-the-internet))
  keeps a service from opening connections outside its Installation and its
  networks of the Store. The core only states it; how is the backend's.
- The backend section (`[deployments.podman-quadlet]`) holds only an allowlist of
  extra native keys per service ([decision 20](decisions.md#d20-services-are-described-by-a-neutral-schema)) and is parsed by the backend's parser into
  its own type. The core sees it only as an opaque value (the backend kind and
  the normalized TOML text of the section) handed to the backend.

## Store-level

**Project registration**: `project_id`, `name` (the first registered name),
`registered_at`, `newest_sequence`. Created by the first successful publish. A
request whose local Project name differs is refused with both names; renaming
is a later feature. The registration numbers the Project's Releases
(`number_next`): each publish takes the next number, and removing a Release
never frees its number ([decision 35](decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)).

## Release (immutable)

```text
Release
  id, project_id, sequence: ReleaseSequence
  version: String                       display only
  source: SourceProvenance::{Directory, Git { commit }}
  package: Digest                       the uploaded source archive
  definition: ProjectDefinition
  artifacts: Map<LogicalName, ArtifactIdentity { image, content }>  
  created_at, created_by: OperationId
```

- Exists only after a complete publish: an interrupted publish leaves no Release.
- `ArtifactIdentity` is the Store's one image of a content: Releases whose
  artifacts have the same content (layers and configuration without vsd's
  labels) share it ([decision 22](decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)).
- Can be removed only when no Revision references it (foreign key) and it is not
  used by an open Draft. Removal deletes it in the transaction that checks the
  use, with the images no other Release references (invariant 7); their native
  removal follows.

## Installation (aggregate)

```text
Installation
  id, project_id, name
  lifecycle: Lifecycle::{Active, Deleting { operation }, Removed { at }}
  resources: Map<LogicalName, Resource>          permanent, see below
  prepared: Option<Selection>
  active: Option<Selection>
      Selection { revision: RevisionId, plan: PlanId }
  run_intent: RunIntent::{Started, Stopped}      last requested by an operation
  baseline: Option<ReleaseSequence>              the Release a Promote is compared with
  latest_revision: Option<RevisionId>            the newest Revision not removed (deploy's default)
  newest_number: Option<RevisionNumber>          the newest number given
  attention: Option<Attention { operation, phase, reason }>
  created_by, updated_by: OperationId
```

- Runtime status (running, failed, stopped) is **observed** from the backend,
  never stored, per service together with the definition digest the service runs
  with. A service whose digest differs from the active Plan runs an outdated
  definition. `run_intent` tells "stopped on purpose" from "crashed".
- `Deleting` blocks every operation except the removal itself (invariant 7).
- `attention` is set by Promote before it stops anything (see Check). One that
  does not succeed writes the phase it ended in and why with its outcome; a
  later successful Promote, Start, Restart or Stop clears the attention.
- "Busy" is not a field: it is a running operation of this Installation (one at a
  time, enforced by a unique index in the Store).

## Network (aggregate)

```text
Network
  id: NetworkId, name: NetworkName               unique among networks not removed; never changes
  lifecycle: Active | Deleting { operation } | Removed
```

- Owned by the Store and part of no Project
  ([decision 54](decisions.md#d54-a-network-of-the-store-connects-installations)).
  Its members are not stored with it: they are the attachments of the active
  and prepared Plans.
- **Every name an attached service sees means exactly one service.** It sees the
  services of its own Installation and the aliases on all networks it joins.
  Prepare refuses a Plan (`NameAmbiguous`) that would give a name a second
  meaning, for its own services or for another member. The Plans of one
  Installation, active and prepared, do not conflict with each other.
- `network remove` is refused while the network has a member (`NetworkInUse`,
  which lists them), running or not. `Deleting` is recorded first and refuses
  new members; a repeated removal finishes an interrupted one.
- Removing an Installation ends its memberships and leaves the network.

## Resource (permanent binding, part of Installation)

```text
Resource
  id: ResourceId, name: LogicalName
  storage: Storage::Volume { alias }
  management: Management::Unmanaged
  state: ResourceState::{Reserved, Creating { operation }, Created { native: NativeIdentity }}
```

- Reserved by Draft Commit when a Release declares a resource name the
  Installation does not have yet; an existing name is reused with the same ID.
  Changing storage type or management of an existing name is refused.
- Created by Prepare: `Creating` is stored before the backend creates the volume.
  If the volume exists with vsd's labels after an interruption, Prepare records it
  as `Created`; if a `Created` resource is missing, every operation that needs it
  refuses (invariant 6).
- Never removed except with the Installation. Bindings are a union over all
  Revisions: a Release that omits a resource leaves its data in place.
- The networks a backend makes are not Resources: they hold no data, and the
  backend recreates them when a start finds them missing.

## Draft (aggregate, next stage)

Not in the first release: configuration arrives as a whole set (`RevisionCreate`);
see [extensions](extensions.md#configuration-editing-in-a-server-draft).

```text
Draft
  id, installation_id, release_id
  generation: DraftGeneration
  derived_from: Option<RevisionId>               weak provenance
  files: Map<ConfigName, Digest>                 payloads stored separately
  state: DraftState::{Open, Committed { revision }, Discarded}
```

- Created from a Release, optionally copying the configuration of a Revision of the
  same Installation. Put and remove change one file and increase `generation`; every
  edit and Commit names the generation it expects.
- Put accepts only configs the Draft's Release declares. A copy keeps every file of
  the source Revision; files the new Release does not declare are listed as
  undeclared and must be removed before Commit, so nothing is dropped silently.
- Commit requires every required config to be present and every file to be declared
  by the Release, reserves new Resources, creates the Revision and marks the Draft
  committed, in one transaction.

## Revision (immutable)

```text
Revision
  id, installation_id, number: RevisionNumber     #1, #2, … within the Installation
  release_id
  config: Map<ConfigName, Digest>
  bindings: Map<LogicalName, ResourceId>         resources this Release uses
  settings: InstallationSettings                 { ports: Map<service, Map<port name, HostBinding>>,
                                                 connections: Map<network of the Project, NetworkName or none>,
                                                 aliases: Map<service, Map<network of the Project, Set<alias>>> }
  derived_from: Option<RevisionId>               the Revision it was made over
  copied_from: Option<CopiedFrom { revision, number }>   the Revision it repeats
  created_at, created_by: OperationId
```

A Revision means exactly "this Release with this configuration, these settings
and these resource bindings, for this Installation". It is never edited; a change
is a new Revision. A Revision that is not active may be removed, a prepared one
only by its name (`revision remove`); when it was the newest, the newest of the others takes its
place for `deploy`. Its number is never given again, and the Installation's
newest number does not go down. A removed Revision
cannot be rolled back to; operations that named it keep its ID.

A **copy** (`RevisionCopy { installation, from, newest }`, [decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) is a new
Revision with the Release, configuration and settings of an earlier one of the
same Installation, made by the same rule (`NewRevision::copy_of`):
it gets the next number and becomes the newest. Nothing is uploaded, because
configuration is addressed by digest within the Installation, and its bindings
are its source's, because an Installation keeps resources by name.
`copied_from` keeps the source's ID and number; the number still names it
after the source is removed. `newest` is the newest Revision number the client
saw: a Revision created since refuses the copy (`NewerRevision`), so a copy
never hides a Revision its author did not see. A rollback deploys a copy, so
what runs afterwards is the newest Revision.

Settings are what differs per Installation but is
not a file of the application: the host side of the ports
the Release's services declare (`HostBinding`: an IP address, default
`127.0.0.1`, and a port). They are a typed value of `RevisionCreate`, not a file
of the configuration set, are not secret, and pass through the same rule: a
port name the Release does not declare is refused; a declared port without a
binding is reachable only inside the Installation's network. Prepare refuses a
binding that the active or prepared Plan of another Installation of the Store
already uses; Promote refuses a new port that something else on the host holds,
before anything stops ([decision 46](decisions.md#d46-what-can-be-known-before-the-stop-is-checked-before-it)).
They also say which network of the Store each network of the Release is, or that
the Installation stays out of it, and other names for a service there than the
ones the manifest gives. Every declared network needs an answer; a Revision
without one is refused, and so is a network that does not exist
([Network](#network-aggregate)). Later per-Installation values (routes) join
the settings.

A change of settings (`SettingsChange`) holds single values; what it does not name
stays. `InstallationConfigure { installation, release, settings,
allow_rolled_back }` applies one to the installed Revision and makes the next
one, with the same config files and the named Release or the same one
([decision 58](decisions.md#d58-the-server-keeps-the-installation-config)).
Nothing to change makes no Revision. A change a person decided on what they
saw carries those values (`SettingsInput.seen`): one the server has differently
by then is refused, so nobody undoes a change they did not see.

**What a new Revision is made over** ([decision 66](decisions.md#d66-a-new-version-is-made-over-the-installed-one)):
the installed Revision (`active`), or the newest while nothing is installed.
For a Revision with files and a change its settings come from there, and for a change also its
files and Release, never from a Revision that waits. A copy has all of these from the
Revision it repeats, and only what it is compared with is the installed one.

The Installation keeps two things between its Revisions:

- `SettingsOrigin`: the values for its first Revision (from
  `InstallationCreate`), and the **settings file**: each value a file delivered
  last, the commit it came from, and which values somebody changed on the
  server since. A value of a file that says what it said last changes nothing.
  A new value replaces the one the file gave before. One that would replace a
  value decided on the server, or a file older than the one delivered last, is
  refused unless the command overwrites. A name the Release does not declare is
  refused; `false` for a port only the installed Revision still publishes closes it.
  A value a rollback brought back is not a change of somebody's.
  It also keeps the values for what an earlier Release had and the installed one does
  not, as after a rollback: a Release that has the port or the network again
  takes them. What a Revision brings of this belongs to that Revision alone until
  it is switched to.
- `rolled_back`: the package digests of the later Releases that ran, from the
  Promote of an older one on, whether a rollback or `--allow-downgrade` brought it.
  A Revision with one of them is refused unless the command allows it, which
  takes it off the list. A copy of a Revision is admitted by itself.

One rule creates every Revision from a complete set of configuration files, in one
transaction: every required config is present, every file is declared by the
Release, Resources for new names are reserved. In the first release the set comes
from `RevisionCreate { installation, release, configs, input, base, allow_stale,
allow_rolled_back }`, which `config apply`, `deploy` and `prepare` send when files were edited:
`base` is the number of the installed Revision the client compared the files with (none when nothing
is installed), and the request is refused if the Revision it is made over is newer and has another
Release or other files, unless `allow_stale` ([decision 29](decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number));
the new Revision gets the next number. A later server Draft commits through the
same rule. The files travel as a configuration set, a typed value in
`vsdeploy-domain` ([protocol](contracts/protocol.md#configuration-set));
`derived_from` is the Revision it was made over.

## Plan (immutable, from Prepare)

```text
Plan
  id: PlanId, installation_id, revision_id
  prepared_against: Option<PlanId>               the Plan active when it was prepared
  strategy: Strategy::Replace { restart: Set<LogicalName> }
  instance: InstanceIndex                        0
  services: Map<LogicalName, ServicePlan { on_change, depends_on, parts: DigestParts }>
  effects: Map<LogicalName, ServiceEffect { action, cause }>   what its Promote does
  networks: List<Attachment { service, network: NetworkId, name, aliases }>   from the settings
  backend: BackendPlan                           opaque to the core: rendered native files
  created_at, created_by: OperationId
```

- `ServicePlan.digest` is the **service definition digest** computed by the backend
  from everything that affects the running service: image digest, normalized unit
  definition, content of the configuration mounted into it, environment, volume
  bindings, dependencies. It never includes Plan or Revision IDs ([decision 15](decisions.md#d15-per-service-definition-digests)). Two Plans
  with the same digest for a service describe the same running service.

- `effects` say what a Promote of the Plan does to each service and why
  ([decision 37](decisions.md#d37-a-deploy-records-what-it-does-to-each-service)). They are computed once, when the Plan is made against the Plan that
  is active (`prepared_against`), and recorded with it: for every service of
  the Plan and for those only the active Plan has. Two things are kept apart:
  - how a service differs from what runs, the same for every strategy:
    `Difference::{New, Dropped, Changed { image, configuration, definition },
    Unchanged}` ([decision 15](decisions.md#d15-per-service-definition-digests));
  - what is done about it, the strategy's: `Action::{Start, Stop, Replace,
    Restart, Keep}` with its `Cause::{Difference(..), Dependency, Requested}`.
    `Strategy::effects` is the one place of the rule (settled point 1), and
    `Plan::stopped` is every service whose action stops it.
  A `start`, `restart` or `stop` does the same to every service of the active
  Plan because it was asked to (`OperationKind::requested`, cause
  `Requested`).
- A Plan is made only with the consent its effects need: one that stops a
  running service whose policy is `on_change = "confirm"` (the new Plan's,
  or the running Plan's for a service the new one drops) and which
  `strategy.restart` does not name is refused (`ConfirmationNeeded`, naming the service and its
  effect), and so is a `restart` name that is a service of neither Plan. It
  can be prepared and promoted only while the Plan it was made against is
  active.
- Every Prepare creates a new Plan and makes it `prepared`, replacing the previous
  prepared Plan. The Plan ID is the token Check and Promote refer to.
- Plans referenced by `active`, `prepared` or a Check are kept; others may be
  removed by later cleanup.

## Check (immutable)

```text
Check
  id: CheckId, installation_id, plan_id
  active_at_check: Option<Selection>             what was running when checked
  data_transition: DataTransition::ApplicationManaged
  result: CheckResult { declared: Vec<CheckName>,
                        runs: Vec<CheckRun { name, service, command, outcome, duration_ms, output, output_cut }> }
          passed when every run passed; the first run that does not pass ends the Check;
          output keeps the newest 4 KiB
  checked_at
```

- Promote names the Plan only. The Check of that Plan recorded last decides,
  whatever the host's clock said, and it must have passed: a failed re-check blocks Promote even after an earlier pass. The
  Plan must still be `prepared`, and `active` must still be `active_at_check`
  (otherwise "the running version changed since the check, check again").
- Promote records its intent before each effect (accepted 2026-11-16). The
  transaction that enters `StoppingApplication` checks every rule above and
  records attention ("promotion in progress"), before anything stops; the one
  that enters `StartingApplication` makes the prepared selection `active`
  (nothing is `prepared` until the next Prepare), raises `baseline` (below) and
  sets `run_intent = Started`, before new code starts; a successful readiness
  clears the attention and lowers `baseline` for an allowed downgrade. So a
  Promote that fails, is cancelled or is interrupted
  after the old version began to stop leaves attention set, with its phase and
  reason, and the Store names
  the version that is installed: a later `start` runs the new code, never the
  old code on data the new code may have migrated, and going back is a deploy of
  a copy of the earlier Revision (`vsd rollback`).
- `data_transition` is the hook for managed state: later it carries the state plan.

## Operation (journal record)

```text
Operation
  id: OperationId (client-generated), request_digest: Digest
  request: OperationRequest            one command, as the client submitted it
  scope: Scope::{Store, Project, Installation}   the Store itself, one Project of it,
                                       or one Installation of a Project
  access: AccessClass                  scope and access: derived at acceptance
  state: OperationState::{Accepted, Running { phase }, Succeeded { result },
                          Failed { phase?, error, remedy?, symptoms }, Interrupted { phase? },
                          Unknown { phase? }}
  cancel: Option<CancelRequest { by: OperationId, at }>   set by a Cancel while unfinished
  notices: [Notice::{Killed { service, grace_seconds }, AlreadyRan { services }}]
                                       what it came across that is no failure
  server_version, accepted_at, finished_at
  log: payload
```

- Each mutation is a command type (`operation::command`) that declares, next to
  its parameters, its subject (`Subject`: the Store, a network, Project, Release, Installation or another
  operation), the other objects it refers to (`references`, [decision 27b](decisions.md#d27b-admission-every-reference-checked-refusal-certified-by-types)), its access
  class, its phases and its output. `commands!` is the
  only list of commands; it builds `OperationKind` and the `OperationRequest`
  envelope, so a command missing from the list or from `impl Command` does not
  compile ([decision 8](decisions.md#d8-one-operation-pipeline-in-the-client)).
- A command holds only what the client decides: IDs of the objects it names and
  validated values. The server loads the subject, checks the expected Project,
  checks every declared reference in its scope (a test fails for an ID a
  command holds without declaring it) and derives scope and access class (a Cancel takes them from the operation it
  cancels); they are
  stored in the operation, never sent. IDs of new entities are chosen by the
  server.
- A handler works through `Operation::running::<C>()`, which lets it enter only
  the phases and report only the output of its command `C`.
- `release publish` carries only the archive's `Payload` (size and SHA-256); the
  Project and the source provenance come from the archive's verified inventory,
  never from a second copy in the request. The client puts the archive before
  it submits the command ([decision 28](decisions.md#d28-content-before-intent)); the worker then checks free space, extracts
  and checks the archive (`ReceivingSources`: the archive's Project must be the
  expected one and its manifest name the request's and the registered one),
  builds each artifact (`BuildingImages`, a cancel request stops before the next
  build) and records the Release with the next sequence, registering the Project
  on its first publish. A failure after a build removes the images built for the
  new Release, unless the outcome is unknown.
- Repeating a submission with the same ID and digest returns the existing record;
  the same ID with a different digest is refused.
- `phase` is typed per command (for example `PromotePhase::StoppingApplication`;
  `NoPhase` for commands without phases of their own); every command ends with
  the common `Recording` phase. A terminal state has no phase when the operation ended before
  its first one.
- `Unknown` is used when an I/O error happened after a commit started (invariant 9).

## Operations of the first release

`R` read, `P` private read, `M` mutation, `D` destructive. "Repeat" says whether
submitting the operation again after an interruption is safe.

| Operation | Class | Scope | Result | Repeat |
| --- | --- | --- | --- | --- |
| `release publish` | M | Project | ReleaseId | yes (no partial Release) |
| `release list`, `show` | R | Project | Release views | — |
| `release remove` | M | Project | — | yes |
| `installation create` | M | Project | InstallationId | yes |
| `installation list`, `show` | R | Project / Installation | views, observed status | — |
| `installation remove` | D | Installation | — | yes, while Deleting |
| `network create` | M | Store | NetworkId | refused: the name is taken |
| `network list`, `show` | R | Store | views | — |
| `network remove` | M | Store | — | yes, while Deleting |
| `RevisionCreate` (the first step of `config apply`, `deploy` and `prepare` with edited files) | M | Installation | RevisionId | yes (base number guard, [decision 29](decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)) |
| the first step of `rollback`, `deploy --revision` and `prepare --revision` (`RevisionCopy`, [decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) | M | Installation | RevisionId | a repeat makes another copy; the newest-number guard refuses one that did not see the first |
| `rollback` | client shortcut: a copy of the Revision named (default: the one that ran before the active one), then Prepare, Check and a Promote that allows the downgrade ([decision 11](decisions.md#d11-only-the-client-chains-operations), [decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) | | | |
| `revision remove` (`RevisionRemove { prepared }`; not the active one, and the prepared one only with `prepared`) | M | Installation | — | refused once it is gone; its files go with the next removal |
| `release prune`, `revision prune` | client shortcuts: the shared retention rule (`retention`), then one ordinary remove per dropped entry, oldest first, stopping at the first that fails ([decision 11](decisions.md#d11-only-the-client-chains-operations)) | | | |
| `revision list`, `show` | R | Installation | views, with the Release and whether active, prepared or newest | — |
| `revision config get` (`config pull`) | P | Installation | file bodies | — |
| `run` (`Run { service, command, limit }`, [decision 65](decisions.md#d65-a-one-off-command-is-an-operation-in-a-container-of-its-own)) | M | Installation | how the command ended | the command runs again: that is for the person to judge |
| `prepare` | M | Installation | PlanId | yes |
| `check` | M | Installation | CheckId, result | yes |
| `promote` | M (`--allow-downgrade` or `--restart SERVICE`: D) | Installation | active Selection | yes; interruption after stopping sets attention |
| `start`, `stop`, `restart` (stop then start every service of the active Plan) | M | Installation | start, restart: the active Selection | yes |
| `logs` | P | Installation | bounded log | — |
| `logs --follow` | P | Installation | log lines after a cursor, polled ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor); a query, not an operation) | — |
| `operation list` (an Installation's history), `show` | R | Project / Installation | records of every client, newest first | — |
| `operation log` | P | the operation's | its log after a byte offset ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)) | — |
| `operation cancel` | as the cancelled operation | that operation's | — | — |
| `changes since` | R | Project | change records | — |
| `doctor`, `version` | R | Store | facts | — |

Store creation and server installation are separate bootstrap commands.

## Client-side models

| Model | Content | Stored in |
| --- | --- | --- |
| `ProjectDirectory` | identity, `ProjectDefinition`, source snapshot | the project directory |
| `Remote` | connection, access mode and runtime user, server binary, listed Stores (each with its ID and whether it is `protected`, [decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) | `~/.config/vsdeploy/remotes/` |
| `UserConfig` | the person's settings: `confirm` ([decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) | `~/.config/vsdeploy/config.toml` |
| `Journal` (the context, [decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) | entries newest first: a Target with its Store ID and under it an Installation, a Release, a Revision and the last operation sent there; each with a permanent serial | `.vsd/context.toml` |
| `LocalCopy` | one Installation's config files, the Release they are for and the Revision they started from ([decision 29](decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number), [decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) | `.vsd/config/REMOTE/STORE/NAME/` and `NAME.toml` next to it; `.vsd/installations/REMOTE/STORE/NAME.toml` is a copy of the server's settings vsd only writes |
| `OperationTicket` | OperationId, Target and Store ID, kind, request digest, created_at, attempts, state (`pending`, `accepted`, `refused`; [decision 27c](decisions.md#d27c-tickets-record-their-attempts-and-are-marked-not-deleted)), and what the operation changes on this machine once it succeeds, until that is applied ([decision 33](decisions.md#d33-the-client-talks-to-the-server-local-state-is-its-own-libraries)); written before each send | `$XDG_STATE_HOME/vsdeploy/tickets/OPERATION_ID.json` (default `~/.local/state`), mode 0600 |
| `Names` | the Projects and Installations last seen in each Store (Target and Store ID), for shell completion only ([decision 61](decisions.md#d61-one-address-for-an-installation-in-any-directory)); no command resolves a name with it, and deleting it loses nothing but suggestions | `$XDG_STATE_HOME/vsdeploy/names.json`, mode 0600 |

Server-side models reach the client only as read views decoded by the protocol.

## Settled points

1. **What Promote does to each service** ([decision 23](decisions.md#d23-what-a-deploy-does-to-each-service), [decision 37](decisions.md#d37-a-deploy-records-what-it-does-to-each-service)). The replace strategy: a
   new service starts, a dropped one stops, one whose digest changed is
   replaced, and an unchanged one that `depends_on` any of them (in either
   Plan) restarts; with nothing active, every service starts. Promote stops
   the services its Plan's effects stop and starts the new Plan; the others
   keep running. A stopped service with `on_change = "confirm"` must be in
   `strategy.restart` (`--restart SERVICE`), else no Plan is made and the
   refusal names it, what would happen to it and why. The names are part of
   the Plan, so its Check covers them; Promote repeats them, and one that
   names any is destructive. The effects are recorded with the Plan and with
   the Promote's result, so what an operation says it did never changes.
2. **Downgrades** ([decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)). An Installation's `baseline` is the Release a Promote
   is compared with: a Release older than it is refused (`Downgrade`) unless
   the Promote has `allow_downgrade`. A Promote of a newer Release raises the
   baseline to it when it switches; one that allows a downgrade sets it to its Release once that is
   ready (a failed readiness leaves it), so a deliberate downgrade that runs
   is the new line and the deploys that follow it are
   compared with it. Order is publication order (`ReleaseSequence`), not the
   `version` string; a hotfix published later counts as newer.
3. **Promote with `allow_downgrade`** is a destructive-class operation, so a
   session policy can require a separate approval.
4. **Removed Installations** keep a small `Removed` record so history and
   operations stay readable; resources, selections, attention, Revisions and
   their configuration files go away, so their Releases can be removed.
