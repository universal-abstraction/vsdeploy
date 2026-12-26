# Architecture

How vsd is built: components, boundaries, the failure
model and the invariants every part keeps. The reasons are in
[decisions](decisions.md), the Rust structure in [server](server.md), the models
in [domain](domain.md).

## Principles

1. One adapter per boundary; validation once at the edge; typed models inside ([decision 3](decisions.md#d3-one-adapter-per-boundary-validation-once-at-the-edge)).
2. Rules live with the model or use case that owns them, never in persistence.
3. Every operation follows one pipeline on the client and one on the server ([decision 8](decisions.md#d8-one-operation-pipeline-in-the-client)).
4. Operations are tickets: accepted now, finished later, observable meanwhile ([decision 7](decisions.md#d7-operations-are-tickets)).
5. Every mechanism names the failure it handles (see failure model); a mechanism
   that handles none is removed.
6. Prefer operations that are safe to repeat over proving what an interrupted
   operation did.
7. Shared definitions are written once, in shared crates ([decision 4](decisions.md#d4-a-rust-server-with-shared-crates)).

## Components

```text
crates/
  vsdeploy-domain                  IDs, models, project manifest, domain rules (shared)
  vsdeploy-protocol                wire messages, framing, codec (shared)
  vsdeploy-client                  the session with a server: transport, protocol commands and
                                   queries by full ID, one resolve per command
  vsdeploy-project                 a Project's root and identity, manifest check, source capture
  vsdeploy-workspace               local state: .vsd (configuration copies, context journal),
                                   tickets, Remote profiles, the user's configuration; runs each
                                   mutation through the client and keeps that state in step
  vsdeploy-setup                   a server before any session: installing vsd-server, creating a
                                   Store, the report of `vsd doctor`
  vsdeploy-cli                     `vsd` binary: arguments, context syntax, presentation, terminal
  vsdeploy-backend                 backend port: traits and types
  vsdeploy-backend-podman-quadlet  one backend: Podman/Quadlet
  vsdeploy-backends                the backends this build has; the only crate that names one
  vsdeploy-server-core             Store, operation pipeline, use cases, sessions
  vsdeploy-server                  `vsd-server` binary: wiring only
```

Dependency rules, the layout inside the server core and coding rules are in [server](server.md).

## Runtime picture

```text
 local machine                          server (runtime user)
 +--------------+                       +-----------------------------------+
 | vsd (CLI)    |-- ssh (direct/sudo) ->| vsd-server session (one per       |
 |  + client lib|                       |   connection: requests, polling)  |
 +--------------+                       | vsd-server worker (one detached   |
                                        |   process per operation)          |
                                        | Store: SQLite metadata + files    |
                                        | backend: Podman / Quadlet         |
                                        +-----------------------------------+
```

Access is SSH straight to the runtime account or SSH plus `sudo -n` ([decision 18](decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)).
Several servers are aggregated only by the client; each server has its own Store
and knows nothing about the others.

## Boundaries and adapters

Client:

| Boundary | Adapter | Gives the core |
| --- | --- | --- |
| Project directory | `vsdeploy-project` | Project identity, manifest, source snapshot; init/scaffold |
| Local vsd state | `vsdeploy-workspace` | `.vsd/` (configuration copies, context journal), tickets, Remote profiles, the user's configuration; `operations` runs every mutation and keeps them in step with the answers |
| User-supplied paths | `UserFiles` | bounded inputs (config file, archive, plan); private outputs |
| Server | `Transport` + protocol codec | typed requests, responses, downloads |
| Terminal | `TerminalBroker` | sudo prompt hand-over |

Server:

| Boundary | Adapter | Gives the core |
| --- | --- | --- |
| Client sessions | session handler + protocol codec | typed commands, outgoing results and downloads |
| Store | one repository per aggregate | Release, Installation, Revision, Operation records |
| Native runtime | backend port (`vsdeploy-backend`; first implementation Podman/Quadlet) | render, build, volumes, start/stop, status, logs (bounded, and after a cursor), quiescence of its own native work |
| Child processes | process runner | bounded execution with captured output |
| Source archives | intake | validated source snapshot |

## Model layers

| Layer | Owner | Examples | Lifetime |
| --- | --- | --- | --- |
| Client world | client writes | Project (identity + manifest), SourceSnapshot, Remote, the context journal, configuration copies, OperationTicket | persistent on the local machine |
| Server world | server writes, client reads snapshots | Release, Installation, Revision, Operation, Receipt | persistent in the Store |
| Application | use cases | operation requests, selectors, outcomes, progress, errors | one operation |
| Transient | adapters only | wire messages, frames, chunks, temp files, sessions | seconds; never enters the core |

## Failure model and safety invariants

Failures the server must handle:

| ID | Failure | Expected frequency |
| --- | --- | --- |
| F1 | client disconnects (network, laptop closed, Ctrl-C) | constant |
| F2 | a native command fails | frequent |
| F3 | two requests for the same Installation | occasional |
| F4 | the server process that executes an operation dies (bug, OOM, kill, upgrade) | rare |
| F5 | host reboot or power loss | rare |
| F6 | someone changes containers or volumes by hand | rare |

Invariants required by every process model:

1. An accepted operation is stored before "accepted" is answered; its outcome is
   stored before it is reported.
2. Operation ID plus request digest: a repeated submission with different content
   is refused.
3. At most one mutating operation per Installation; others get "busy". Control
   commands (cancel) reach the running operation.
4. Each mutation commits in one SQLite transaction; large payloads are written
   before the transaction that references them.
5. vsd touches only objects it owns (names and labels with Store and Installation IDs).
6. Intent to create a data-holding object is stored before creating it; a recorded
   object that is missing is refused, never silently recreated empty.
7. Deletion: a durable "deleting" state blocks everything else; the set to delete is
   fixed at the start from records; ownership is checked per object; "already
   absent" counts as done only while deleting. Where the records go in one
   transaction (a Revision, a Release with its unreferenced images), the
   cleanup after it is computed from what remains, so no deleting state is
   needed.
8. A Release reference is registered in the same transaction that starts using it.
9. An I/O error after a commit started means "outcome unknown", never "failed".
10. Before the next mutation after an interruption, the backend confirms that the
    interrupted operation's native work is quiescent, and ends what is not
    ([decision 47](decisions.md#d47-an-operation-ends-with-its-native-work)).
11. An operation is owned by the server, never by the client connection.

Trust assumptions: whoever has SSH access and the runtime account are
trusted. All Installations of a Store share one runtime account, so anything that
gains that account's authority (a container escape, a compromised process with
access to its home) controls every Installation and every Store of that account
([store](contracts/store.md)). Isolation between applications is limited to
rootless containers; separate trust domains need separate runtime accounts.
Whoever may publish a Project runs its code on the server: its Containerfile
builds there and its services start there, with what that account may do.

Data across updates is protected only against an accidental downgrade (the
Installation's baseline, [decision 36](decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)); more protection is planned.

## Operation model

The client resolves the Target and Project and prepares the typed request and
any payload. Reads return their view directly. For a mutation, the client
generates its operation ID, durably saves its local ticket and sends the
submission. A waiting caller observes status until it receives the outcome.

The server decodes the command and applies its access and acceptance rules.
It commits the operation to the Store before acknowledging it. The handler
records phases and the outcome. Acceptance checks every reference the command
declares and answers a refusal decided before the commit as `NotAccepted`
([decision 27b](decisions.md#d27b-admission-every-reference-checked-refusal-certified-by-types));
any other failure leaves the outcome unknown.

Operation states: accepted → running → succeeded | failed | interrupted |
unknown. An operation stores its current phase. An interrupted operation is not
resumed automatically: repeatable operations are submitted again; others report
their last phase and wait for an explicit decision.

How the server pipeline keeps these states honest
(`crates/vsdeploy-server-core/src/pipeline`):

- **Steps are transactions.** Each phase entry is one commit that reloads the
  operation; the outcome is committed together with the operation's Store
  effects, after a commit of the common `Recording` phase. A failed `COMMIT` makes
  the operation `Unknown`; an outcome already stored is never overwritten.
- **Workspace lock.** Whoever handles an operation holds an exclusive `flock` on
  its workspace `tmp/OPERATION_ID`: the session from acceptance until the
  launcher has started the worker, then the worker until the outcome. The kernel
  releases it when the holder dies. A child the holder's process is starting
  shares the lock until it execs, so recovery may skip an abandoned operation
  once; it is conservative, and the next recovery takes it.
- **Recovery.** A session that starts, or whose client asks for the state of an
  unfinished operation (at most every 10 seconds), takes every unfinished
  operation whose lock is free and whose worker the launcher no longer sees. The
  backend ends what the operation left at work (invariant 10,
  [decision 47](decisions.md#d47-an-operation-ends-with-its-native-work)), then it is
  interrupted and its workspace removed. One that cannot be ended stays
  unfinished and holds up only its own Installation. A workspace whose operation
  is finished or was never stored is cleaned up the same way. A worker runs no
  recovery, but one that finds its operation already running (its predecessor
  died) interrupts it instead of running it; one accepted by another server
  version it fails as refused, with nothing run.
- **Cancel** is an operation accepted and finished in one transaction: it
  records a cancel request (`by`, `at`) on its unfinished target and succeeds; a
  finished target is refused. The target's handler stops with `Failed` ("cancelled
  by operation …") at its next phase entry or after a native command returns
  `Cancelled`; once its native effects are done, the outcome is recorded instead.
  The outcome of an operation that failed or was cancelled follows the end of
  what it started.
- **One end.** Every outcome but success is written in one place: the state of
  the operation and, for a Promote, the phase and reason in the Installation's
  `attention`, in one transaction ([decision 46](decisions.md#d46-what-can-be-known-before-the-stop-is-checked-before-it)).

Shortcuts that chain operations (for example "publish and redeploy") live only in
the client. The server knows only individual operations.

## Sessions

- One SSH + sudo authorization opens a session that carries many requests.
- Authorization is configurable and enforced by the server: a session lifetime
  and/or a separate approval (a fresh authorized channel) for chosen operation
  classes. Every operation declares its access class (read, mutation, private
  export, risky). A session never outlives its SSH connection, and a lost one ends the command:
  the client never opens another by itself ([decision 56](decisions.md#d56-a-lost-connection-ends-the-command)). Until the policy
  ([decision 13](decisions.md#d13-configurable-session-authorization)) is designed, access classes are only computed and recorded; nothing else
  is built on them.
- Clients poll for changes; a change sequence in the Store answers "what changed
  since N" cheaply. Server push is not required.
- Live application logs (`logs --follow`) and operation progress are polled with
  a cursor, like changes ([decision 21](decisions.md#d21-live-logs-and-operation-progress-by-polling-with-a-cursor)); the backend reads logs after a cursor.

Logs can contain configuration and application data, so reading them is a
private access class. A session ends with its SSH connection; it has
heartbeats (client every 10 s), an idle deadline and frames bounded to 1 MiB,
checked before allocation ([protocol](contracts/protocol.md)).

## Server process model

A detached worker per operation ([decision 5](decisions.md#d5-server-process-model)): a session accepts and records an
operation, then starts `vsd-server worker` through the `Launcher` port; the
worker runs the pipeline and exits. The first release has one launcher, a
transient unit `vsdeploy-STORE-op-OPERATION` of the runtime account's user
manager, offered by the Podman/Quadlet backend (the Launcher of
[server](server.md#backend-port)).

Operations are crash-only: a lost process loses progress, never Store
consistency (intent before effect, `Interrupted`, the quiescence check). Survival
is borrowed from the user manager, because an unprivileged process cannot leave
its session's cgroup. Two experiments (`make vm-experiment-a1`,
`make vm-experiment-a1b`) showed why:

- a transient unit of the runtime account's user manager survived every logind
  setting tested, in both access modes, and keeps the work in one cgroup;
- `setsid` dies with the login session when logind kills user processes, and in
  sudo mode runs in the administrator's session;
- without linger the user manager stops with the last session and rootless
  Podman has no `/run/user/UID`, so linger is a host requirement;
- a restart of the user manager kills running workers, which then report
  `Interrupted`.

The server checks linger and the user bus at start and refuses mutations
without them, with the remedy (`loginctl enable-linger RUNTIME`). A worker
compares its version with the one recorded at acceptance and refuses to run
another version's operation ([decision 17](decisions.md#d17-protocol-messages-are-rust-types-not-protobuf)). Other launchers (`setsid` where nothing
kills sessions, `atd`) are in [extensions](extensions.md#hosts-without-systemd).
The core does not depend on systemd ([decision 6](decisions.md#d6-the-core-does-not-depend-on-systemd)).

## Extension points

Deferred capabilities, the hooks the first release keeps for them and where to
start are listed in [extensions](extensions.md). Every operation stores its phase,
access class and executing server version, has a cancel command and no
protocol-level duration limit (timeouts belong to individual steps).
