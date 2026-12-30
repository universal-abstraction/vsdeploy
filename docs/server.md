# Rust server: crates, layout and rules

How the Rust code is organized and which rules keep it
clean: crates, the layout of the server core, the backend port and coding rules. The system-level picture is in
[architecture](architecture.md), the models in [domain](domain.md), the formats
in [protocol](contracts/protocol.md) and [store](contracts/store.md).

## Crates and dependency direction

```text
              vsdeploy-domain              models, IDs, manifest, rules (pure)
               ^       ^       ^
               |       |       |
  vsdeploy-protocol    |    vsdeploy-backend           backend port: traits and types
      ^        ^       |       ^    ^    ^
      |        |       |       |    |    |
      |     vsdeploy-server-core    |  vsdeploy-backend-podman-quadlet   (one backend)
      |                ^            |    ^
      |                |            |  vsdeploy-backends               which backends there are
      |                |            |    ^          ^
      |                +------------|- vsdeploy-server                 binary `vsd-server`:
      |                             |               |                  wiring only
 vsdeploy-client                 vsdeploy-project   |                  a Project directory
      ^  the session with a server          ^       |
 vsdeploy-workspace                         |       |
      ^  ^  local state and the commands    |       |
      | vsdeploy-setup                      |       |                  a server before any session
      |  ^                                  |       |
 vsdeploy-cli ------------------------------+-------+                  binary `vsd`
```

| Crate | Owns | Must not depend on |
| --- | --- | --- |
| `vsdeploy-domain` | IDs, Project manifest parser, Release, Installation, Revision, Draft, Resource, Plan, Check, Operation kinds and their properties, domain errors and rules | anything with I/O: tokio, SQLite, processes |
| `vsdeploy-protocol` | session messages as Rust types, framing, encoding ([decision 17](decisions.md#d17-protocol-messages-are-rust-types-not-protobuf)) | server or client internals |
| `vsdeploy-backend` | the backend port: traits for artifacts (build or import), plans, start/stop, status with per-service digests, logs (bounded and after a cursor), quiescence; their input and output types | any concrete backend, the Store |
| `vsdeploy-backend-podman-quadlet` | the Podman/Quadlet backend, one implementation of `vsdeploy-backend`, and the parser of its `[deployments.podman-quadlet]` section | `vsdeploy-server-core`, the Store |
| `vsdeploy-backends` | the registry: which backends this build has, the default one, and the choice of one by its `BackendKind` | the Store, the core; holds no logic besides the choice |
| `vsdeploy-server-core` | Store (SQLite), operation pipeline, use cases, sessions, process runner | any concrete backend |
| `vsdeploy-server` | `main`: arguments, configuration, wiring of the backend the Store names | a concrete backend, domain rules, persistence, backend logic |
| `vsdeploy-project` | the Project directory, the manifest check, source capture | a concrete backend, the registry: its front end passes the checks |

The compiler enforces the arrows: use cases cannot call Podman directly because
the core does not depend on any backend crate; a backend cannot write the Store
because it does not depend on the core. A second backend (Docker, Podman without
Quadlet) is another `vsdeploy-backend-*` crate, one `BackendKind` and one
branch in each `match` of `vsdeploy-backends`, the only crate that names a
concrete backend. The test `crates/vsdeploy-backends/tests/boundary.rs` guards
this: it refuses a dependency on a concrete backend in any other crate, and a
backend's words (`podman`, `linger`, …) in their sources and tests
([decision 41](decisions.md#d41-only-the-registry-names-a-concrete-backend)). It
also refuses commands and options of `vsd` outside the CLI, the workspace and the setup
crate: a rule names a way on as a typed `Remedy`
([decision 59](decisions.md#d59-the-core-names-a-way-on-the-front-end-its-command)).
And the Store (`store/`) does not name the protocol: its records are of the
domain, and `queries/` makes the views of the wire from them. The commands of
the CLI (`commands/`) do not decide by the state of the server: what a `deploy`
starts from, and whether a change is deployed, is a rule of `deploy` and
`settings` in the workspace, for every front end.

The client side takes its ID types and manifest parser from `vsdeploy-domain`,
so no rule exists twice ([decision 4](decisions.md#d4-a-rust-server-with-shared-crates)). [decision 33](decisions.md#d33-the-client-talks-to-the-server-local-state-is-its-own-libraries) splits it:
`vsdeploy-project` holds the Project directory, the manifest check and source
capture. It knows no backend: its functions take the port's `Definitions`
checks as a parameter (`Checks`), and `vsdeploy-cli` passes those of the
registry, so the local `project check` and `project bundle` run the same
check as the server at publish. It
has its own error type (`ProjectError`), with a category for each thing a
person must fix: the manifest, a source that cannot be captured, the prepare
step, an initialization, the directory itself.

`vsdeploy-client` is the session with a server and nothing else: transports
([decision 38](decisions.md#d38-a-transport-carries-a-session-a-launch-starts-the-server)) and the protocol's requests in typed form. It reads no environment
variable, no current directory and no file of the user; what it needs is
given to it. `vsdeploy-workspace` holds all local state and the commands
that keep it in step with a server. Its modules: `home` (the user's
directories; the one reader of the XDG variables), `remote` and `target`
(profiles), `user` (the person's settings), `ticket`, `workdir` (the working
copy's `.vsd/`: `copy`, the configuration copies, and `context`, the journal
of [decision 31](decisions.md#d31-the-local-context-of-a-working-copy)), `link` (one command's connection to one Target), `fleet`
(the same question to every Store of every profile), `operations` (the
one path of every mutation, with what an outcome changes locally), and one
module per family of commands (`releases`, `installations`, `config`,
`deploy`, `history`, `pruning`, `status`). It depends on the client, the
protocol and the domain, never on `vsdeploy-project`: a front end finds the
Project and captures its sources, then hands the workspace what it found. The
settings files of a Project (`deploy/installations/`) and the order of its
commits are `vsdeploy-project`'s too; the domain parses the text of the settings
(`settings::text`), and the workspace writes it from what the server has.

`vsdeploy-setup` prepares a server before any session: it uploads `vsd-server`,
prints what an administrator runs, creates and shows Stores and makes the report
of `vsd doctor`. It takes the Remote profile from the workspace, which does not
know it.

`vsdeploy-cli` is the front end: the command tree (`cli.rs`, with the
handlers of each family in `commands/`), what an address names (`address.rs`) and how one
outside the directory's Project is found (`elsewhere.rs`), where a command acts (`scope.rs`:
written values, `@` forms, the environment, the journal), what every command
does around its own work (`run.rs`: the working copy, the one link, the line
of what it acts on, the question, the record in the journal), when it asks
(`confirm.rs`), and what it prints (`render/`). It has its own error type
over the libraries (`CliError`). A new command is one variant of the tree
with its handler.

## Layout of `vsdeploy-server-core`

```text
src/
  lib.rs              public surface: Server, its configuration, session entry point
  session/            client sessions: request dispatch, `Put` of content,
                      submissions, queries, change polling
    exec/               a command inside a service: its streams, its end, its record
  pipeline/           the one operation pipeline: accept (ID + request digest),
                      authorize, busy check, run, phases, outcome, cancel, recovery
  operations/         one handler per command; `dispatch` in mod.rs is the only map
    release.rs          publish and Release removal
    images.rs           the Store's images: reuse, adoption, collection;
                        the only place that decides which images go
    installation.rs     Installation create and remove, Revisions with files, Revision removal
    configs.rs          a Revision's configuration files with their keyed names
    deploy/             the deploy family over the backend port (B8)
      prepare.rs          Prepare and Check
      promote.rs          Promote: the replace strategy
      control.rs          start, restart, stop
      run.rs              a one-off command
  queries/            answers to queries over one read snapshot
    views.rs            one view builder per object (Release, Installation,
                        Revision, Plan, Check), used by queries and details
    detail.rs           an operation's view with what it did
    resolve.rs          selectors and ID prefixes to references
  store/              the only owner of SQLite and payload files
    schema.rs           tables, constraints, pragmas; one place
    releases.rs …       one repository per aggregate: load/save domain types only
    scoped.rs           objects loaded in the scope they belong to
    prefixes.rs         IDs by prefix as key ranges
    content.rs          content put before a command, and its collection
    changes.rs          the change sequence clients poll
    payloads.rs         sources, configuration files, workspaces
  process/            child processes: groups, limits, captured output and log tail
  intake/             validation of uploaded archives (sources; later image archives)
```

Each responsibility has exactly one module:
authorization in `session`, operation lifecycle in `pipeline`, persistence in
`store`, native effects behind `vsdeploy-backend`.

## Backend port

`Definitions`, `Artifacts`, `Launcher`, `Quiescence` and the capabilities
of B8 (plans, resources, lifecycle, observation, bounded logs) are implemented
(`crates/vsdeploy-backend`, `crates/vsdeploy-backend-podman-quadlet`), with the
core's `Work` in `vsdeploy-server-core`, including logs after a cursor
([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)) and observation from structured sources ([decision 26](decisions.md#d26-what-the-server-reports-about-a-running-service)).

**B1. Small traits per capability.** `vsdeploy-backend` defines one trait per
capability (`Definitions`, `Artifacts`, `Launcher`, `Quiescence`; for deploys `Plans`,
`Resources`, `Lifecycle`, `Observation`, `Logs`, B8). The core receives each as `&dyn Trait`, so a use case sees
only what it needs and a fake backend for tests implements only what a test uses.
A backend instance serves one Store, given when the server creates it.
Backends need not be alike: a later backend may lack a capability or an option,
and the core refuses such a request itself, from what the backend declares, before
any effect; the backend never discovers it halfway through.

The signatures and what each call has to do are in `crates/vsdeploy-backend`:
its comments are the contract, and the rules below say why it is so. `Work` is
what the core gives every long call: the only way to run a native command, and
the operation's log.

- **B2. The core runs every child process.** A backend describes a
  `NativeCommand` (program, arguments, extra environment, time limit, whether
  standard output is captured) and calls `Work::run`; it never spawns a process
  itself. The core's `process/` module runs the command in its own process group
  with a minimal environment (`HOME`, `USER`, `LOGNAME`, `PATH`, `LANG` of the
  runtime account) plus the backend's variables, writes its output to the
  operation log, stops the group when the operation is cancelled or the time
  limit passes, and bounds captured output to 1 MiB, or to the limit the command
  sets: a command fails with `OutputTooLarge` beyond it, or, when it asks to keep
  the tail or the head (bounded logs), keeps that much and reports that it dropped
  the rest. An output that could not be read to its end fails with
  `OutputIncomplete`: a part of an answer is never taken for the whole
  ([decision 51](decisions.md#d51-an-answer-that-failed-is-not-an-empty-answer)). Every command has a time
  limit: 1 minute unless the backend sets another (Podman/Quadlet: the manifest's
  build timeout, else 1 hour, for pull and build). Calls are synchronous;
  cancellation never drops work mid-step. Tests of a backend use a fake `Work`
  that records the commands and answers them, without Podman.
  Details of `crates/vsdeploy-server-core/src/process`: `PATH` is
  `/usr/local/bin:/usr/bin:/bin` and `LANG` is `C.UTF-8`; the working directory
  is one the server owns; standard input is empty. A running command looks for a
  cancel request every second. Stopping sends `SIGTERM` to the group and
  `SIGKILL` 10 s later; when the command ends, whatever is left of its group is
  killed. What a program had others start, outside its group, the backend ends
  (`Quiescence`, B7). A command of that cleanup is marked `despite_cancel`: only
  its time limit stops it. Output pipes held open by a
  process that left the group are not waited for longer than 5 s. Lines wait for
  the operation log in a bounded queue, so a command that prints faster than the
  log is written slows down instead of filling the memory, and its time limit
  and a cancel hold meanwhile.
- **B3. Images by content** ([decision 22](decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)). `Definitions` checks each Containerfile at
  publish: literal `FROM IMAGE [AS STAGE]` with a fully qualified image (no
  build arguments or platform), `COPY --from` and `RUN --mount=…,from=` naming an earlier stage, and,
  with the pull policy `pinned`, every external image by `@sha256:` digest. The
  build pulls each base image when it is missing (`pinned`) or always
  (`refresh`), rewrites the `FROM` lines to the resolved image IDs in a copy of
  the Containerfile and runs `podman build --pull=never --iidfile …`, noting
  each resolution (`base image X resolved to ID`) in the operation log. A
  registry artifact (`image = "REF@sha256:…"`) is pulled when missing and given
  the Store's labels by a build of `FROM ID` that adds nothing else, so the
  Store owns a labelled copy and never the shared pulled image. Every build
  answers an `ArtifactIdentity`: the image ID and the content digest (layers
  and configuration without `io.vsdeploy.*` labels, as [decision 15](decisions.md#d15-per-service-definition-digests) compares images).
  Images carry the labels `io.vsdeploy.store` and `io.vsdeploy.operation` (the
  publish that built it), no Release label. `Artifacts::list` answers the
  Store's labelled images with their operations; `Artifacts::remove(images)`
  removes each only after checking its Store label (invariant 5), and is
  decided by the image being gone: `podman image rm` also prunes unlabelled
  build-cache parents and fails when one is still used; an image Podman still
  needs is kept, noted and tried again at the next collection. The core keeps
  one image per content and removes what no record names (store,
  [Images](contracts/store.md#images-and-builds)). Memory and CPU
  limits and the timeout of a source build come from `BuildSpec`.
  Before a build, `Artifacts::build` computes the artifact's **build key**
  ([decision 24](decisions.md#d24-a-build-whose-inputs-did-not-change-is-not-run-again)): a digest of length-prefixed fields, the recipe version constant, the
  Containerfile's path and pinned text, the context and the path, mode and
  inventory digest of every snapshot file under it; for a registry image the
  reference. A key in `BuildRequest::reuse` (recorded keys whose image the
  host has; none with `no_cache`) answers its identity without building or
  pulling (`Built::reused`). A Containerfile that `ADD`s a URL or a Git
  repository has no key and is always built; `no_cache` also passes
  `--no-cache` to `podman build`.
- **B4.** The backend never reads the Store. The core's intake verifies the
  archive against its inventory, extracts it into a private workspace and passes
  the path; the backend reports progress only through `Work`.
- **B5.** `BackendError` separates a refusal (invalid input, nothing changed) from
  a native failure (a command failed, details in the log) and a cancellation; the
  core maps them to protocol error codes in one place.
- **B6. What a backend does itself and what through `Work`.** Anything that can
  last unboundedly or continue after the call returns (child processes, waits,
  socket connections, output streams) goes through `Work`, so the core can bound,
  cancel and log it. Instant local actions (computation, reading and writing
  files) the backend does itself, only in places it is given as values: the
  snapshot, the scratch directory, and its own native directories derived from
  the `RuntimeAccount` the core resolved ([decision 18](decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)). It never reads the process
  environment or the Store, and it notes in the operation log every persistent
  native file it creates, changes or removes. Backend crates extend the shared
  `clippy.toml` with bans on `std::process::Command`, `std::thread::sleep`,
  sockets and `std::env`. `Work::wait(duration)` is a sleep that ends early
  with `Cancelled` (B8, readiness); `Work::try_listen(address)` tells whether a
  host port is free ([decision 46](decisions.md#d46-what-can-be-known-before-the-stop-is-checked-before-it)); socket connections come only when a
  backend needs them
  ([extensions](extensions.md#socket-protocols-for-backends)).
- **B7. Launcher and quiescence.** A capability that starts a detached `vsd-server worker` for an
  accepted operation and tells whether it, or any process of it, still runs
  ([decision 5](decisions.md#d5-server-process-model); trait `Launcher` with `launch` and `running`). Cancel is cooperative, so a
  `stop` joins only when something must end a worker that no longer answers. The
  unit is `vsdeploy-STORE_ID-op-OPERATION.service`, started with `--collect`,
  `Type=exec` (a worker that cannot be executed is a failed launch), `KillMode=control-group` and `TimeoutStopSec=30s`; it counts as running unless
  its `ActiveState` is `inactive` or `failed`. The
  Podman/Quadlet backend offers `user-manager`: `systemd-run --user --unit
  vsdeploy-STORE-op-OPERATION --collect` through `Work`; stopping the unit stops
  every process of the worker ([decision 6](decisions.md#d6-the-core-does-not-depend-on-systemd)).
  Containers run outside that unit. `Quiescence::settle(operation)` ends and
  removes those an operation left
  ([decision 47](decisions.md#d47-an-operation-ends-with-its-native-work)): the
  Podman/Quadlet backend runs the steps of a build with
  `--cgroup-parent=vsdeploybuildOPERATION.slice` (the ID without dashes) and a check
  with the label `io.vsdeploy.check=OPERATION`. It kills the slice, removes the
  working containers whose `buildah.json` names it, and removes the containers with
  the label. The core calls it after a failed or cancelled operation and before it
  interrupts an abandoned one.

- **B8. Plans, resources, lifecycle, observation, logs and the host.** Seven capabilities; the replace strategy and every
  later one live in the core and use them as steps:

  | Trait | Methods | Used by |
  | --- | --- | --- |
  | `Plans` | `render` (the `BackendPlan` and the service digests of [decision 15](decisions.md#d15-per-service-definition-digests), each by part), `check` (the declared configuration checks against a Plan, for one operation; a check stopped at its time limit has ended when it returns), `run_once` (a command in a new container of a service, below) | Prepare, Check, run |
  | `Resources` | `create` (a volume, or adopting one with this Store's, Installation's and Resource's labels), `verify` (recorded volumes exist and are owned, invariant 6), `remove(installation, resources)` | Prepare; Check, Promote, start; removal |
  | `Lifecycle` | `publishable(bindings)` and `networks_usable(plan)`, `altered(plan)` (before anything stops), `start(plan)`, `stop(plan, services)`, `ready(plan)`, `autostart(installation, instance, on)`, `remove(installation)`, `remove_network(network)`, `retain_configs(installation, keyed names)` | Check, Promote, start, stop, restart, removal; Revision removal; `network remove` |
  | `Execution` | `inside(plan, service)` (the container that runs now), `still_runs`, `enter(request)` (the native command that runs a command in it), `end(exec)` (end whatever it started) | `vsd exec` |
  | `Observation` | `observe(plans)`: for many Plans in one look at the backend (a Store is one runtime account), state, running digest, health, restarts and start time per service, whether autostart is on, and whether the Installation's network keeps the others out; the Podman/Quadlet backend runs one `systemctl --user show` of all their units and targets, one `podman ps --all` of the Store's containers, one `podman network ls` and one `podman container inspect` per 100 containers of these Plans, asked only for the fields it reads, structured sources only, the facts besides the state optional ([decision 26](decisions.md#d26-what-the-server-reports-about-a-running-service)) | `installation show`, `installation ls` |
  | `Logs` | `read(plan, request)`: bounded, selected in the backend's log store (below, [decision 32](decisions.md#d32-a-log-read-selects-in-the-backend)); after an opaque cursor, answering the lines, the next cursor and whether entries were lost ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor); journald's `__CURSOR`, read with `--cursor`, the entry it names dropped) | `logs`, `logs --follow` |
  | `Host` | `findings(work)`: what `vsd doctor` reads of the host for this backend (Podman/Quadlet: linger and the user manager of the runtime account, Podman 5.2 or later, the Quadlet generator, `network-online.target`, a persistent journal, Installations whose network others still reach), each `ok` or a problem with what to do; never fails and changes nothing; `accepts_operations()`: whether the host can run operations now, asked before a session accepts one; `preparation()`: what an administrator sets up once for the runtime account (Podman/Quadlet: linger), as commands and what is in place | `vsd-server doctor`, sessions, `vsd-server prepare` |

  - The core passes a stored Plan back as its Installation, instance, services
    and `BackendPlan` bytes; the backend checks the bytes when it decodes them.
  - `start` makes the instance's installed units exactly the Plan's and starts
    every service of it; it creates the Installation's network (networks are
    not Resources, [domain](domain.md)). It never stops anything: it refuses if
    a unit it would change or remove is running. An unchanged service renders
    a byte-identical unit in every Release ([decision 22](decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)), so it is not touched and
    keeps running. Which services stop, when and in which phase is decided
    only by the strategy in the core (replace: `stop(old, stopped)` before
    `start(new)`, where `stopped` is `Plan::stopped`, the services the Plan's
    recorded effects stop, [decision 23](decisions.md#d23-what-a-deploy-does-to-each-service) and [decision 37](decisions.md#d37-a-deploy-records-what-it-does-to-each-service)); blue/green will
    start another instance ([decision 14](decisions.md#d14-native-names-reserve-an-instance-component)) without touching the running one. The refusal is also the native guard that old code
    stops before new code starts: without it, a unit file replaced under a
    running unit would make `systemctl start` a no-op and readiness pass on the
    old code.
  - Networks: one network per Installation, with no
    instance component ([decision 14](decisions.md#d14-native-names-reserve-an-instance-component)), which keeps every other network out
    (`isolate=strict`, [decision 55](decisions.md#d55-an-installations-network-keeps-the-others-out)). Its
    description is in the backend, never in the text of a Plan: from it come the
    `.network` file, by which systemd makes the network after a reboot, and the
    `podman network create` of a `start` that finds it missing; one of its name
    without vsd's labels refuses before anything stops. Every
    container joins it with its service name as alias, so services reach each
    other by name. `Lifecycle::remove` removes it with the Installation.
  - The closed network ([decision 57](decisions.md#d57-a-service-can-be-kept-from-the-internet)):
    when a service has `internet = false`, the Installation gets a second network,
    `vsdeploy-STORE-INSTALLATION-closed`, with `Internal=true` and
    `isolate=strict`. All its services are on it under their names; those with
    internet are also on the first one, without a name there. The Plan's text
    records that it is needed. `Lifecycle::remove` removes both.
  - Networks of the Store ([decision 54](decisions.md#d54-a-network-of-the-store-connects-installations)): the
    core passes the Plan's attachments (service, network, aliases). The Podman/Quadlet
    network of one is `vsdeploy-STORE-net-NETWORK`, `Internal=true` and
    `isolate=strict`, labelled with the Store and the network. Every member
    Installation has its own `.network` file for it with this common name:
    stopping one shared unit would stop the services of all members. An
    attached service has one `Network=…:alias=…` per network instead of
    `NetworkAlias=`, which would show its private name on every network. A start
    makes a missing network; `networks_usable` refuses one of the same name
    without vsd's labels before anything stops. After a detach, a start stops the
    member's network unit and then removes its file. `remove_network` checks
    the labels and removes the host's network.
  - Volumes (invariant 6): only Prepare creates a volume,
    with this Store's, Installation's and Resource's labels; a Plan installs no
    `.volume` units, containers mount the volume by name, and every service that
    mounts one gets `ExecStartPre=podman volume exists NAME`, so a missing volume
    stops a start vsd does not run (a reboot, `Restart=on-failure`) instead of
    being created empty by Quadlet or `podman run`.
  - Configuration files: each config a service lists is
    a file in the backend's native directory,
    `~/.local/share/vsdeploy/STORE_ID/INSTALLATION_ID/configs/NAME` (directories
    0700, files 0600), mounted read-only or read by `EnvironmentFile=`. `NAME` is
    a keyed digest of the content (HMAC-SHA256 with the Store's key) that the
    core computes and passes with the bytes, so an unchanged file keeps its path
    and its services their digests, while a shown Plan reveals no digest of a
    short secret. The backend writes the files in `check` and `start` (already
    present counts as done); Revision removal removes those that no remaining
    Revision uses, from the backend and the Store. Running services never mount
    a Store path. The container user is mapped to the runtime account with
    `UserNS=keep-id`: the service's `user`, else the image's numeric `USER`; a
    service that mounts configs or volumes and whose image names its `USER`
    instead of a number is refused at Prepare ("set `user`").
  - Unit values: every value of a generated unit goes through one type,
    `UnitValue` of `native.rs`, which doubles `%` and `$` and quotes words, and
    a value that would leave its line fails the render, so the container gets
    the text of the manifest ([decision 50](decisions.md#d50-a-value-of-the-manifest-is-literal)).
  - Readiness: a service's `healthcheck` becomes
    `HealthCmd=` and its timings with `Notify=healthy` (Podman 5.2 or later, the
    first whose Quadlet documents every key the units use; Prepare refuses an
    older one), so `systemctl --user start` returns once
    the service is healthy, with `TimeoutStartSec` = `start_period` + `retries`
    × (`interval` + `timeout`) + 30 s; `HealthOnFailure=kill` with
    `Restart=on-failure` and `RestartSec=5s` restarts a hung service.
    `depends_on` becomes `Requires=` and `After=` on the named service's unit,
    so systemd waits for its health (or its start, without a health check) at
    every start, a reboot included. `ready` checks the services without a health
    check: after `Work::wait` of 10 s each is still active with `NRestarts`
    unchanged. A cancel ends vsd's wait, not systemd's start job. A health check
    that keeps failing ends the start (checked with Podman 5.4.2 and systemd
    257). `systemctl start` gets the sum of the services' start limits, because
    `depends_on` starts them one after another, plus the 90 s Quadlet's units
    wait for the network and a margin of 60 s.
  - Why a start or readiness failed: the error names the services that are down, and
    each has a `Symptom`: what went wrong, the last failed health check, and up to 12 lines
    of what the application printed since it was last stopped. Podman's messages are used only when
    the application said nothing, the service manager's when nobody else did. A failed
    build has a `Symptom` too, with the end of its output ([decision 51](decisions.md#d51-an-answer-that-failed-is-not-an-empty-answer)).
  - Every call is safe to repeat.
  - Autostart after a host reboot: the user manager
    starts an instance again only if it passed readiness last and was not
    stopped since. Promote and stop turn autostart off before they stop
    anything, and a successful readiness of Promote or start turns it on; the
    core decides both, like every other step. An interruption therefore leaves
    autostart off (nothing unchecked comes back after a reboot) or on with the
    instance already running and ready. At boot nobody runs readiness; restart
    policies and health checks of the units cover that time. The Podman/Quadlet
    backend realizes autostart as one systemd target per instance,
    `vsdeploy-STORE_ID-INSTALLATION_ID-INSTANCE.target` (`WantedBy=default.target`,
    `Wants=` every service of the Plan; no service is `PartOf` it: the core
    stops services explicitly),
    enabled and disabled with `systemctl --user`, because the units Quadlet
    generates cannot be enabled themselves.
  - A Check's outcome: a non-zero exit of a check command (126 and 127
    included), exceeding its time limit or being ended by a signal is a failed
    Check, recorded with the reason; exit 125, an error of Podman itself (for
    example a missing image), fails the operation with Podman's message and
    records no Check; so does a cancel. A check gets the service's `ShmSize`,
    `Ulimit`, `RunInit` and `WorkingDir`, so it runs in the surroundings of the
    service.
  - A command inside a service ([decision 63](decisions.md#d63-a-command-inside-a-service-is-a-session-of-its-own)): `enter` describes
    `podman exec --detach-keys= --env=VSD_EXEC=ID CONTAINER …`, with `--interactive` and `--tty` as the
    request says. An empty `--detach-keys` keeps Ctrl-P Ctrl-Q for the command. The core runs it with the streams of the session or on a
    pseudo-terminal it makes (`process/interactive.rs`), never through the operation log. `podman exec` leaves its command
    running when it is killed, so `end` looks for the variable in the processes of the runtime account's
    containers, sends TERM and soon after KILL.
  - A one-off command ([decision 65](decisions.md#d65-a-one-off-command-is-an-operation-in-a-container-of-its-own)): `run_once` is the `podman run --rm` of a
    check with the volumes and networks of the service, without a port, an alias or a health check. It has the label of a check
    too, so `Quiescence::settle` ends it. `NativeCommand::mark_output` makes the core mark the lines of the command in the log
    (`domain/src/once.rs`). Exit 125 of Podman fails the operation; the other codes are the answer.
  - Observation takes each service's state from the user manager (`systemctl
    --user show`), which answers even while Podman's storage is locked by a
    build, and its running digest from the container's label with a short time
    limit; a digest Podman does not report in time is unknown.
  - An object is absent only when a list that succeeded does not have it
    (`podman image ls`, `volume ls`, `network ls`). `exists` and `inspect` fail
    alike for a missing object and for a Podman that cannot answer.
  - Observation and logs run in the session through a `Work` without an
    operation log; log bytes never enter an operation log.
  - **Logs.** How logs are collected is each backend's own; the core and
    the client see only this contract:

    | | Core → backend (`LogRequest`) | Backend → core (`LogText`, `BackendError`) |
    | --- | --- | --- |
    | what | `services` (empty: all of the Plan), `lines` 1 … 10 000, `filter` (domain `logs`: sources, stream, `since`, `until`, pattern) | the newest `lines` the filter selects, oldest first, from every instance and every container generation of the services |
    | sources | `Failures`: the backend's own reports that something went wrong with a service (a failed exit, a kill, an out-of-memory kill, a timeout, an unhealthy health check); `Application { stream }`: the program's output and the failures; `Events { stream }`: also every start, stop, restart and health change; `Raw`: every line the backend has for the services, as it has it | the same set whatever the backend: a backend that cannot tell its sources or streams apart refuses the filter rather than answer more or less |
    | bounds | `since` and `until` as seconds before the server's now or a UTC time; a pattern in the backend's pattern language | selected in the log store, so the line count and the 1 MiB bound hold only selected lines; `truncated` when bytes were dropped |
    | text | — | `TIME SERVICE MESSAGE\n` lines, UTF-8 (invalid bytes replaced), `TIME` RFC 3339 UTC with milliseconds, `SERVICE` the logical name or `-`; the application's output as written without its line end, any other line starting with its source's name and `: ` (`systemd: `, `podman: `), shortened unless `Raw` |
    | refusals | — | a service the Plan does not have, a filter it cannot honour, an invalid pattern, no readable log store (with the remedy); nothing is read or kept |

    The core checks only that the Installation has an active Plan; it never
    reads, parses or filters log lines.

    The Podman/Quadlet backend (`journal.rs`) reads the runtime account's
    user journal with `journalctl --user --output=json`, asking only for the
    fields it uses (up to 16 MiB of JSON for the 1 MiB of lines), and journalctl's own
    matches (journalctl(1): one field's values are alternatives, different
    fields all apply, `+` joins alternative groups), checked against real
    entries of Podman 5.4.2 and systemd 257 in its tests:

    | Source | Fields | `Failures` | `Application` | `Events` | `Raw` |
    | --- | --- | --- | --- | --- | --- |
    | the program's stdout and stderr, written by conmon (Podman's journald log driver, `_TRANSPORT=journal`) | `CONTAINER_NAME` (the same across re-created containers), `PRIORITY` 6 stdout, 3 stderr | | ✓ | ✓ | ✓ |
    | systemd about a unit (it writes from `init.scope`) | `USER_UNIT`, `PRIORITY`, `MESSAGE_ID` | `PRIORITY` ≤ 5 | `PRIORITY` ≤ 5 | ✓ | ✓ |
    | health checks (a transient unit per container; every health event is `PRIORITY` 5) | `PODMAN_NAME`, `PODMAN_HEALTH_STATUS` | `unhealthy` | `unhealthy` | `unhealthy`, `starting` | ✓ |
    | what Podman's commands print (a published port that is taken, a program the image does not have); the ID of a container it started or removed is left out except in `Raw` | `_SYSTEMD_USER_UNIT` with `_COMM=podman` and `_TRANSPORT=stdout` | ✓ | ✓ | ✓ | ✓ |
    | other Podman events | `PODMAN_NAME` | | | | ✓ |

    `since`, `until` and the pattern are `--since`, `--until` (`-600s`,
    `@SECONDS.MMM`) and `--grep` (PCRE2, case-insensitive unless the pattern
    has an upper case letter; `--lines` counts matches). journalctl exits 1
    both for no match and for an invalid pattern; the backend keeps its
    standard error and answers the first as an empty page, the second as a
    refusal with journalctl's message. Lifecycle lines of systemd become a word
    (`systemd: stopped`) by their `MESSAGE_ID`; other systemd lines lose the
    unit's name; a health event reads `podman: health unhealthy, failing
    streak 2`.
  - The Podman/Quadlet backend's log cursor is the journald cursor of the last
    line it answered. It uses `journalctl --cursor` to check that entry and
    skips the repeated entry on continuation. It accepts a
    returned cursor only in journald's form (bounded length and characters).
    When the entry is gone it reads from the oldest one left with `--lines=+N`,
    which journalctl has since systemd 255.
  - The Podman/Quadlet backend installs an Installation's units under
    `~/.config/containers/systemd/vsdeploy-STORE_ID/INSTALLATION_ID/`, so
    ownership shows in the path as well as in the names (Quadlet reads
    subdirectories). Check
    containers carry this Store's and Installation's labels, which is what
    removal looks for; the plan text holds their `podman run` arguments.
  - Removal (invariant 7), after `Deleting` is recorded:
    `RemovingRuntime` calls `Lifecycle::remove`, which turns autostart off, stops
    every unit of every instance, removes containers carrying this Store's and
    Installation's labels, the unit directory, the targets, the network and the
    configuration directory, and reloads the user manager; `RemovingData` calls
    `Resources::remove` for every recorded volume (`Creating` or `Created`),
    which removes it after checking its three labels and refuses one it does not
    own. Already absent counts as done, so a repeated removal finishes the work.
    The set is fixed by the records and by the places only this Installation
    owns; no Plan bytes are read. Images belong to Releases and stay.
  - Backends do not declare capabilities until a second backend exists (B1).

## Rules and the failure each prevents

| Rule | Failure it prevents |
| --- | --- |
| Data is decoded into domain types once, at the boundary (`TryFrom` in protocol and store); `serde_json::Value` is a disallowed type in server crates | untyped dictionaries validated by hand in many places |
| Domain types keep fields private and are built only through constructors that check invariants; no `Default` that invents an identity. The Store loads them through `restore(…Record)`, which checks them again | invalid or half-built records travelling through the code |
| One repository per aggregate, and only it reads and writes that table or file | several readers of one file with different rules |
| Repositories contain no decisions: they load and save; rules live in domain methods and use cases | rules hidden inside save functions |
| Writing requires a transaction value (`&mut Tx`) that only the pipeline hands out for the running operation | a permission check repeated by hand at every write |
| References are SQLite foreign keys (`ON DELETE RESTRICT`), so a used Release cannot be deleted | hand-written reference graphs and pins |
| Each operation is one command type declaring its subject, access class, phases and output, one name in `commands!`, plus one handler; the compiler lists every place to update | the same command described in five parallel lists |
| No wildcard `_` arms on domain enums (`wildcard_enum_match_arm`) | new variants silently falling into default handling |
| Protocol messages are Rust enums shared by both sides, one variant per request; no generated code and no field-by-field cross-checks | flat optional-everything Protobuf messages cross-checked on both sides |
| Operations run as tasks owned by the pipeline, never inside a connection's task | an operation cancelled by a dropped connection |
| Cancellation is cooperative (a token checked between steps), never by dropping a future mid-step | effects interrupted at arbitrary points |
| Functions stay short and take few arguments (clippy limits below); a constructor with many dependencies is split | long use cases and services with many injected dependencies |
| Nothing outside the artifact code assumes where an image was built: a Release records image identities (digests), not "built here" | build-on-server baked into publication |
| Every mechanism names its failure from the failure model ([architecture](architecture.md#failure-model-and-safety-invariants)) | defenses added "just in case" |

## Rust features to rely on

- **Newtypes and private fields** for every ID and value with rules. UUIDs use the
  standard hyphenated lowercase form everywhere ([decision 19](decisions.md#d19-uuids-in-the-standard-hyphenated-form)).
- **Exhaustive `match`** over closed enums: strategies, operation kinds, phases,
  outcomes, artifact sources. One-variant enums are the hooks in
  [extensions](extensions.md).
- **Traits for backend ports** (`vsdeploy-backend`). A fake backend drives
  use-case tests without Podman. The domain's `Strategy::Replace` supplies the
  Plan's effects ([decision 37](decisions.md#d37-a-deploy-records-what-it-does-to-each-service)) and the server core executes Promote.
- **RAII transactions**: a transaction rolls back when dropped unless committed,
  which makes "one commit point per mutation" the default.
- **`thiserror` enums per crate**, mapped to protocol error codes in one place.
- **`serde`** for protocol messages and JSON contracts, always into typed structs
  with `deny_unknown_fields`.
- **Safe process APIs first**: `std::os::unix::process::CommandExt::process_group`
  creates a process group without `unsafe`. Anything that needs `pre_exec`
  stays in `process/` with a local `#[allow(unsafe_code, reason = "…")]`.

### Asynchronous code only where it is needed

Async is a deliberate choice per component, not a default:

| Component | Model | Why |
| --- | --- | --- |
| Session I/O, heartbeats, timeouts | synchronous | the session answers short requests in order, with one reader thread for the idle deadline; `logs --follow` and operation progress are polled with a cursor ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)), so a connection carries no long-lived streams |
| Operation handlers and use cases | synchronous | a sequence of backend calls and Store writes; async would add cancellation points and `Send` bounds without benefit |
| Store (SQLite) | synchronous | `rusqlite` is synchronous; called from the process of the session or operation that needs it |
| Backend calls that run commands | synchronous | they wait for one child process; a log read after a cursor is one short call |

An operation runs in a process of its own, `vsd-server worker`, and records its
progress in the Store, where sessions read it. If an async component is added,
its reason is written in the module documentation.

## Tooling

- Lints: every crate of the workspace, client and CLI included, copies the
  `[lints]` table of `crates/vsdeploy-server/Cargo.toml` and its `clippy.toml`: pedantic clippy,
  `unwrap`/`expect`/`panic`/`todo` denied outside tests, functions at most
  60 lines and 5 arguments, `serde_json::Value` disallowed, `unsafe_code` denied.
- An `#[allow(...)]` must carry `reason = "..."` explaining why the exception is
  justified (`allow_attributes_without_reason`). If allows pile up for one lint,
  revisit the limit instead.
- `make check` covers all workspace members (fmt, clippy, tests).
- SQLite ([decision 10](decisions.md#d10-sqlite-for-store-metadata)): `rusqlite` with the bundled SQLite (statically linked). WAL mode,
  `synchronous=FULL`, `foreign_keys=ON`.
- Licenses and advisories of the dependencies are checked by cargo-deny
  (`deny.toml`): licenses, sources and duplicates in `make check`,
  advisories with `make advisories` ([development](development.md)).
- Tests: unit tests in `vsdeploy-domain`; repository tests on temporary SQLite
  files; use-case tests with the fake backend, including failure injection at
  commit points; protocol round-trip tests; native acceptance tests that drive the
  CLI in a disposable VM.
