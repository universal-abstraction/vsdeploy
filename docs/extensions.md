# Deferred capabilities and extension points

What vsd deliberately leaves out so far, and how each item is meant to come
back without reshaping the code. For every item: the **hook** that exists from the
first release, the **plan** for integrating it, and **where to start**.

## Kinds of hooks

| Kind | Use when | Example |
| --- | --- | --- |
| **Refusal at the boundary** | input that can already be written today but is not supported yet | `[management]` in `project.toml` → "managed resources are not supported yet", raised once in the manifest parser |
| **Enum with one variant** | a choice point that will certainly grow | deploy strategy `Replace`, data transition `ApplicationManaged` |
| **Trait with one implementation** | a behavior that will get other implementations | the backend port (Podman/Quadlet), the client's `Transport` (OpenSSH) |
| **Generic record field** | information every future variant needs | operation phase, access class, server version |
| **Nothing** | a capability without a model yet | capabilities, deployment groups. No empty fields, interfaces or ports "for later": they turn into dead code |

Rule: a hook is accepted only if it is used by the first release itself or costs
one line. Everything else waits for its design.

## Managed state: drivers, backups, migrations, checkpoints

- **Hook.** The manifest parser refuses `[management]` and `[management.driver]`.
  Resource management is an enum with one variant, `Unmanaged`. Each Check
  records a `DataTransition` value with one variant, `ApplicationManaged`: the
  application migrates its own data, and vsd plans no transition.
  Journal steps have a kind with one value, `Repeatable`. The downgrade guard
  (the Installation's baseline, [decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)) protects data meanwhile.
- **Plan.** Add `Managed { kind, provider }` and a `DataTransition` variant for
  the application state driver ([state driver contract](contracts/state-driver.md)): Check stores
  the state plan with its check, Promote re-plans after stopping writers, backs up
  and migrates. Add the `NonRepeatable` step kind: such a step stores a marker
  before it starts, and an interruption inside it flags the Installation for
  attention instead of allowing a plain repeat. Add the Checkpoint aggregate and
  Restore (selects an existing Revision as prepared; needs a new Check).
- **Start with.** The SQLite example `examples/web-sqlite/state.py` already implements
  the contract; implement `inspect` and `plan` first (read-only), then backup and
  migrate.

### The data before the switch

A check sees no volume, so it cannot tell whether the new version can work
with the data the running version left: a migration that has not run, or
data written by a newer version after a rollback. This is a question for
managed state, and vsd will answer it there rather than with a flag that
lends a check the volumes.

- **Hook.** The Check records its `DataTransition` (above); a check never
  mounts a volume.
- **Plan.** At Check time the server runs the state driver's `inspect` and
  `plan` (read-only, [state driver contract](contracts/state-driver.md)). A `migrate` plan
  shows as a pending migration in the Check, with its reasons; an
  `unsupported` one fails the Check like a check that did not pass, and
  names the resource. Promote re-plans after stopping writers as the
  contract says, so the Check's answer is a preview, never a permit. A
  Project without a driver keeps today's behavior: the application migrates
  its own data on start.
- **Start with.** Show `inspect` and `plan` in the Check's lines, as one
  more row under the step, before backup and migrate exist.

## A check that needs the network

A check runs without network, so a Project cannot check that a token it
was given works, for example a bot that asks the Telegram API who it is
(`getMe`) before the old version stops.

- **Hook.** A check is a one-off container whose network is chosen in one
  place of the backend (none today); `CheckSpec` is a struct, so a field is
  added without changing its users.
- **Plan.** An opt-in `network = true` on one `[[checks]]` entry gives that
  check outbound network and nothing else: no other service of the
  Installation, no published port. The Plan shows it (`check token
  · with network`), so a person who confirms a deploy sees which checks
  reach outside, and `vsd project check` warns about it like other
  exposures. The rest of the checks stay offline.
- **Start with.** The manifest field, its line in the Plan, and the backend
  passing the network to that one container.

## Blue/green, rolling and canary deployment

Prepare records `Strategy::Replace` and its per-service effects in the Plan.
Replace already keeps unaffected services running and records why a dependency
change restarts a service ([decision 23](decisions.md#d23-what-a-deploy-does-to-each-service), [decision 37](decisions.md#d37-a-deploy-records-what-it-does-to-each-service)). Promote executes this sequence in the
server core. An Installation has one active and one prepared selection.
Observation reports actual service health. Native object names reserve an
instance component, currently `0` ([decision 14](decisions.md#d14-native-names-reserve-an-instance-component)).

The next step ([0.11](../ROADMAP.md#011)) compares models for running a
candidate alongside the installed version. Each model needs a traffic switch,
draining, safe use of volumes and recovery if a switch is interrupted.
Capability and group design are independent of the strategy choice.

## Installation capabilities: logging, ingress, metrics

- **Hook.** Nothing in the model. Supporting facts: operations are generic (any new
  aggregate gets the same pipeline), the backend port is a trait set, and a Check
  records the facts it approved, so new facts can be added to what a check binds.
- **Plan.** A new `Capability` aggregate owned by an Installation, with its own
  operations (attach, configure, detach) through the same pipeline and a separate
  backend trait for realizing it. A Project may declare required features; a
  missing capability is a refusal, never implicit installation. A relevant change
  invalidates checks of that Installation.
- **Start with.** Logging: `logs --follow` already defines the read side; a
  collector capability adds retention and forwarding.

## Deployment groups and interaction between Installations

- **Hook.** Client shortcuts ([decision 11](decisions.md#d11-only-the-client-chains-operations)) and tickets: a shortcut can hold several
  operation tickets and report each outcome.
- **Plan.** First a client-side group definition (a local file listing exact
  Installations and order) executed as a shortcut. A server-side Group aggregate
  only if other clients must see group runs; member operations stay ordinary
  per-Installation operations.
- **Start with.** A client shortcut over existing Prepare/Check/Promote.

## Networks between Installations

- **Built.** Networks of the Store, the networks a Release declares, and the
  installation config that says which is which ([decision 54](decisions.md#d54-a-network-of-the-store-connects-installations),
  [decision 58](decisions.md#d58-the-server-keeps-the-installation-config)).
- **Hook.** A Plan records its attachments by network ID, a network has a row of
  its own for later options, and the backend gets the networks of a service as
  a list.
- **Plan.** Opening only declared ports to the other members; renaming a
  network, which needs settings that follow the name; joining without a
  restart, as a step of Promote for a service whose only change is a network.
  A deployment group or an ingress can own the attachments of its members.
- **Start with.** Only the declared ports: the manifest names them already.

## Recovery beyond "interrupted"

- **Hook.** Operations store their phase; an interrupted operation is reported
  with its last phase; the backend answers "is this operation's native work
  quiescent" (invariant 10 in [architecture](architecture.md)); the backend may use
  systemd cgroups to contain its work ([decision 6](decisions.md#d6-the-core-does-not-depend-on-systemd)).
- **Plan.** A read-only `operation diagnose` (last phase plus backend
  observations), then strategy-specific "continue" or "abort" actions per phase.
  No automatic proof of completion.
- **Start with.** The read-only diagnosis; it needs no new state.

## Batch cleanup and Config/Draft GC

- **Hook.** References (Revision → Release, prepared/active plan → Revision) are
  rows in SQLite, registered in the same transaction that starts using them
  (invariant 8). Direct removal commands share the deletion rules (invariant 7).
- **Plan.** `cleanup preview` is a reachability query plus a fingerprint of the
  selected rows; `cleanup apply` checks the fingerprint and runs the same deletions
  in one operation. Draft generation GC is the same query over Draft payloads.
- **Built.** `revision remove` and `revision prune`, `release prune` over the
  shared retention rule ([domain](domain.md#operations-of-the-first-release)).
- **Start with.** A preview over every Installation of a Project, then Draft GC.

## Configuration editing in a server Draft

- **Hook.** A Revision is created by one domain rule from a complete set of
  configuration files (required configs present, every file declared by the
  Release, new Resources reserved, one transaction). The first release calls it
  from `config push`; `config edit` is a client command, so its user interface
  stays when the files it edits move to the server. The `Draft` model
  (`crates/vsdeploy-domain/src/draft.rs`) is kept with its tests and commits
  through that rule; its five commands are not in the protocol until this stage.
- **Plan.** The reduced server Draft: create (from a Release, optionally copying a
  Revision's configuration), put, remove, show, list, private get, commit, guarded
  by a Draft generation; commit calls the same rule. Then batch apply, comparison
  with the Release's `.example` files and with the source Revision, GC of old
  generations (see cleanup).
- **Start with.** The Draft commands and `config edit` over a Draft.

## Cold volume copy during Promote

- **Hook.** The replace strategy has an explicit step between "old stopped" and
  "new started".
- **Plan.** An optional `--snapshot-volumes`: copy each owned volume while nothing
  runs (rootless ownership preserved), record it as a snapshot of the Installation;
  a separate restore operation copies it back while stopped.
- **Start with.** Copy only; restore by documented manual steps until the
  operation exists.

## Other backends and artifact sources

- **Hook.** A backend is three additions ([decision 41](decisions.md#d41-only-the-registry-names-a-concrete-backend)):
  a `vsdeploy-backend-*` crate that implements the port's traits, a
  `BackendKind`, which names its `[deployments.<backend>]` section and is
  recorded by its Stores, and its branch in the registry,
  `vsdeploy-backends`. The first one is Podman/Quadlet. Artifacts have a source enum, `Build` (from the sources, on the
  server) and `Image` (a registry image pinned by digest, [decision 22](decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)); a Release
  references images by content, never by where they were made.
- **Plan.** Docker, Podman without Quadlet or rootful Podman implement the same
  traits with their own deployment section (`vsdeploy-backend-*` crates). Where
  an image is built is a publish option, not part of the definition. How
  others do it:
  - on the server: Dokku, CapRover, Coolify by default, and Compose when it
    talks to the server's Docker engine; vsd today;
  - on the developer's machine or a build host, then to a registry that the
    servers pull from: Kamal, every Kubernetes setup (images come from CI);
  - without a registry: `podman image scp` or `podman save` / `load` over SSH.

  Options for vsd, in order:
  1. **Local build**: the client builds and uploads an image archive with the
     publish (the same operation, another payload), verified on intake; with
     [decision 24](decisions.md#d24-a-build-whose-inputs-did-not-change-is-not-run-again) it uploads only images whose build key the server does not have.
     The client's architecture must match the server's.
  2. **Images built elsewhere** (CI): a publish option that sets an
     artifact's image by digest for this Release
     (`--image api=REF@sha256:…`), so the manifest need not change for every
     build; today an `image =` line does this but must be edited each time.
  3. **A build Remote**: another server builds, and its images move to the
     Store as in 1 (related to Release transfer between Stores).

  Observation is one model for every backend ([decision 26](decisions.md#d26-what-the-server-reports-about-a-running-service)): required fields any
  backend gives, optional fields filled when it can; a Docker backend without
  systemd leaves the systemd ones empty.

  In every case the Release stores image identities only, so Revisions stay
  immutable and nothing after publication depends on where an image was
  made. Design rule: no code outside the artifact path assumes a server-side
  build ([server](server.md)).
- **Start with.** Local build with archive upload; then the publish option for
  CI images.

## Socket protocols for backends

- **Hook.** Backends reach the host only through the core's `Work`
  ([server](server.md#backend-port)); today `Work` runs commands. Backend crates
  forbid opening sockets themselves, so a socket can only be added to `Work`.
- **Plan.** `Work::connect(target)` returns a connected stream: the core checks
  the path (inside the runtime account's directories or declared by the backend),
  bounds the connect time, logs open and close, and shuts the connection down on
  cancel or deadline; the backend speaks the protocol (HTTP for the Podman or
  Docker API, D-Bus for systemd) over it and cleans up on the daemon side after a
  cancel. Needs a client library that accepts an open stream and a decision on
  async libraries inside synchronous backend calls.
- **Start with.** D-Bus to the user manager, if a backend needs to wait for a
  job or a unit state by events instead of polling `systemctl` (the backend polls today).

## Other transports, and how a server is started

- **Hook.** The client reaches a server through the trait `Transport`
  ([transport](contracts/transport.md); [decision 38](decisions.md#d38-a-transport-carries-a-session-a-launch-starts-the-server)): start `vsd-server` with
  these arguments as the runtime account and give its standard input and
  output. OpenSSH as a child process is its one implementation; the session
  and the protocol know nothing of SSH. How `vsd-server` runs on the host
  (as the login user, or as the runtime account through a narrow sudo rule)
  is the separate value `Launch`, the profile's access mode, which any
  transport runs.
- **Plan.** A **local** transport that executes the launch on the same
  machine, without SSH; later others (a bridge over WireGuard, an RPC
  connection), each a module of the client, or a crate when it brings
  dependencies. Another user or a container is a further access mode of the
  launch, not a transport; a VM is another host.
- **Start with.** The profile's form for a transport other than SSH (a
  `kind` beside `[connection]`), and a way to test a local server that does
  not write into the developer's own Stores: the server takes them from the
  account database on purpose ([decision 18](decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)).

## Completion of object names

- **Hook.** `vsd completions` prints static scripts generated from the
  command tree ([CLI arguments](contracts/cli-arguments.md#shell-completion)).
  The tree already says which values are objects: every value that is
  neither a listed choice nor a path is marked as such in one place
  (`help::hinted`). What would name the candidates exists locally: the
  Remote profiles, the context journal ([decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) and the operation tickets.
  Nothing else is kept for this: no cache, no registry, no hidden command.
- **Plan.** Candidates are computed by `vsd` itself when TAB is pressed, in
  the CLI layer over `vsdeploy-workspace`: Targets from the Remote profiles;
  Installations, Releases, Revisions and operations from the journal and
  this machine's tickets, with the `@` forms. An optional cache of server
  objects, written by the commands that list them, may add names the
  journal has not seen; it is never authoritative (the server still
  resolves and checks every value) and TAB never opens a session. The
  static scripts stay for shells and machines without it.
- **Start with.** `-t` from the Remote profiles and `-i` from the journal.
  To decide then: `clap_complete`'s dynamic engine (unstable in 4.6) or the
  static scripts calling a hidden `vsd` command, and where the cache lives
  and when it is dropped.

## Push events and the server process model

- **Hook.** Clients poll a change sequence stored in SQLite; the session protocol
  is independent of how operations are executed.
- **Plan.** A long-lived server process can push the same change records; clients
  switch from polling to subscription without a model change.
- **Start with.** Nothing until a frontend needs lower latency than polling.

## TUI, Web UI, automation

- **Hook.** The client library exposes operations, tickets, sessions and log
  reads after a cursor ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)); the CLI is one frontend of it. Authorization is a policy over access
  classes ([decision 13](decisions.md#d13-configurable-session-authorization)).
- **Plan.** The TUI is a second frontend. A Web
  UI or HTTP API is a gateway acting as a long-lived client; it needs its own
  authentication and delegation policy before exposure. Unattended automation (CI)
  uses non-interactive sudo and a policy class for service use.
- **Start with.** The TUI's read views over polling, logs included.

## Hosts without systemd

- **Hook.** Operations are crash-only and reach the host through a `Launcher`
  port probed at start ([decision 5](decisions.md#d5-server-process-model), [architecture](architecture.md#server-process-model));
  the core does not require systemd ([decision 6](decisions.md#d6-the-core-does-not-depend-on-systemd)).
- **Plan.** A backend without systemd (for example Podman without Quadlet) with a
  launcher that outlives sessions there, both measured in the process-model experiments:
  - `detached`: `setsid` after changing into the server's directory. Valid only
    where logind does not kill the login user's session: no logind, or
    `KillUserProcesses=no`, or the login user (the administrator in sudo mode,
    the runtime account in direct mode) in `KillExcludeUsers`. The server checks
    this at start through logind before choosing it.
  - `atd`: an `at` job survives in `atd.service` even with `KillUserProcesses=yes`,
    but every job shares that cgroup, so quiescence needs process tracking; it
    needs `at` installed and allowed, which hardening guides often disable.
  - OpenRC user services (0.60+, experimental).
  Qualify it on a non-systemd base (Alpine with OpenRC) in the VM runner.
- **Start with.** The non-systemd VM base, a repeat of the process-model experiment on it, and `detached`.

## Password-prompt sudo

- **Hook.** Access modes are an enum (`sudo`, `direct`; [transport](contracts/transport.md#remote-profile)); the
  transport adapter is the only code that knows how a session is opened.
- **Plan.** Add a mode in which sudo asks for a password on a terminal, keeping
  protocol bytes off the PTY: a separate PTY channel and a broker that passes
  the session's descriptors over a Unix socket (`SCM_RIGHTS`).
- **Start with.** Only if a host cannot use keys or NOPASSWD rules.

## Project lifecycle and naming

- **Hook.** Identity (UUIDs) is separate from names everywhere; native object names
  derive from Store, Installation and Resource IDs, never from display names.
- **Plan.** Project fork (new UUID), Project rename and name synchronization,
  human aliases and a default Installation resolved in the client before dispatch;
  the server keeps accepting exact IDs only.
- **Start with.** Client-side aliases.
