# Roadmap

## Vision

vsd makes deploying your own applications calm: you can always see what runs
and what is about to change, every action is explicit, and its consequences
can be undone. Releases and configurations never change, a deploy is checked
before anything stops, every change is recorded with an outcome you can read
later, and going back to an earlier version is one command.

The model (Project, Release, Installation, Revision, Operation, Store) is
meant to outlive any one runtime or place. How containers run is a backend's
job: the first backend runs rootless Podman under systemd (Quadlet) on a
server reached over SSH; Docker, rootful runtimes, hosts without systemd, the
local machine without a transport, or a more unusual sandbox fit the same
model. Above one Installation, the same guarantees are meant to extend to
groups of applications and to shared services around them, such as logging,
metrics and a status page.

## Principles

These hold for every feature, now and later:

- **Nothing implicit.** vsd changes only what you asked for. A missing piece
  is a refusal that says what to do, never something installed or repeated
  behind your back.
- **Every change has an owner and a receipt.** vsd touches only objects it
  created, records each change before it happens, and reports an interrupted
  change as interrupted, never as done.
- **Trusted applications.** vsd deploys code you trust. Isolating mutually
  untrusted tenants from each other is not its job: separate trust domains
  use separate runtime accounts.

## How versions are planned

Each release below has one theme. The version numbers are a plan, not a
promise: an item may move to a neighbouring release, and the order can
change as people use vsd and report what they need. Until 1.0, a minor
release may change a published format; the
[release notes](docs/releases/) say what changed and how to upgrade.

## 0.9

**A clear picture of the state and an easier start.** Not released yet; the
[release notes](docs/releases/0.9.0.md) describe what is done.

### Done

- **Named checks with their reasons.** Each check of a Release can have a
  name; the Check step shows every check and prints the output of the one
  that failed.
- **An upgrade that sees a new server.** `vsd server upgrade` compares the
  protocol as well as the version, and install and upgrade print only the
  steps still needed.
- **Failures that say why.** A failed deploy ends with the last words of the
  application or of Podman, says what is installed now and names the next
  command.
- **More is refused before anything stops.** Promote reads the configuration
  files and tries new host ports while the earlier version still runs.
- **A check of the whole Project:** `vsd project check` lists every problem at
  once and refuses what a publish would refuse.
- **Upgrades and backups without surprises.** A Store changes its format only
  for a client the server accepts, and a backup taken during an operation can
  be restored.
- **Nothing left behind.** A cancelled or interrupted operation ends its builds
  and checks, and removed configuration is gone from the server.
- **Networks between Installations.** Services of several Installations meet
  on a network of the Store, for example behind one tunnel, and everything
  else of an Installation is closed to the others.
- **A service without internet.** `internet = false` leaves a service, such as
  a database, only the services of its Installation.
- **A core without Podman.** Only the backend and the registry of backends name
  it, which prepares [0.12](#012).

### Still open

- **A lost connection ends in a clear error.** vsd notices soon that the server
  is gone, says why the session ended, which operation was running and what to
  run next. It does not connect again or go on with a deploy by itself
  ([decision 56](docs/decisions.md#d56-a-lost-connection-ends-the-command);
  [#29](https://github.com/universal-abstraction/vsdeploy/issues/29), [#30](https://github.com/universal-abstraction/vsdeploy/issues/30), [#31](https://github.com/universal-abstraction/vsdeploy/issues/31)).
- **Diagnostics that name the cause.** `vsd doctor` fails on a wrong Store
  ID in the profile ([#10](https://github.com/universal-abstraction/vsdeploy/issues/10)), and says whether SSH refused the login, the server
  binary is missing or sudo does not work ([#11](https://github.com/universal-abstraction/vsdeploy/issues/11)). `vsd version` answers without
  the server ([#37](https://github.com/universal-abstraction/vsdeploy/issues/37)).
- **A Check with a lot of output** no longer ends the session ([#32](https://github.com/universal-abstraction/vsdeploy/issues/32)).
- **`vsd status`:** what runs, what is prepared, and what the local
  configuration copy is based on, side by side ([#12](https://github.com/universal-abstraction/vsdeploy/issues/12)).
- **`vsd remote list/show/example`:** the local profiles, shown without SSH
  ([#13](https://github.com/universal-abstraction/vsdeploy/issues/13)).
- **Honest availability.** The Plan preview says when a deploy interrupts a
  service, and `vsd installation show` shows a failed readiness as such ([#20](https://github.com/universal-abstraction/vsdeploy/issues/20)).
- **One more protocol change** before the release, with everything that needs a
  new message in it ([#33](https://github.com/universal-abstraction/vsdeploy/issues/33)).
- **The release itself:** the [release
  qualification](docs/native-testing.md#release-qualification), the tag and the
  first published archive. Until then vsd is built from source.

## 0.10

**Everyday operations.**

- **One-off commands:** `vsd exec` with a terminal, or `vsd run` as an
  operation whose output lands in the operation log.
- **Single-service control:** restart or stop one service of an
  Installation.
- **One-off tasks of a deploy,** such as a migration run once before the
  new services start.
- **A diff of two Revisions:** configuration, settings and Release side by
  side, with secret values hidden.
- **A local transport:** reach a server on the same machine without SSH. The
  setup of a server moves into a crate of its own first.
- **Sudo with a password prompt.**

## 0.11

**Deploys without downtime.**

- **Blue/green** for services that can run twice: the new version starts and
  passes its readiness before the old one stops.
- **Automatic rollback** after a failed readiness, and the earlier version
  starting again after a reboot in the middle of a Promote.
- **A check with network:** an opt-in `network = true` for one check, such
  as one that tries a token against its API, shown in the Plan
  ([design](docs/extensions.md#a-check-that-needs-the-network)).

## 0.12

**A second backend.**

- **Backend-neutral client and server:** `vsd project check` and
  `vsd-server` choose the backend by the Store's kind and name no backend
  in their own code. Their code names none since 0.9; the choice by the Store
  is still to come.
- **A complete backend contract:** what each call has to guarantee, how long a
  stored plan stays readable, which features a backend may leave out, and a
  core that checks a backend's answers against the Release.
- **A test backend** that runs no containers, so the real `vsd` and
  `vsd-server` can be tested end to end anywhere, and the backend port is
  proven by a second implementation.
- **Docker,** rootless and rootful.

## 0.13

**Images from elsewhere.**

- **Builds outside the server:** on the client or in CI.
- **Registry images by tag** with authentication, pinned at publish.
- **Every image of a build pinned,** also one named in `RUN --mount=…,from=`.
- **Moving a built Release between Stores,** so staging and production run
  the same image ([#23](https://github.com/universal-abstraction/vsdeploy/issues/23)).

## 0.14

**Application data.**

- **Backups and restore of volumes,** guided by an application state
  driver, and backups of volumes no driver manages ([#22](https://github.com/universal-abstraction/vsdeploy/issues/22)).
- **A cold copy of the volumes during Promote.**
- **Volumes on a new host:** a restored Store takes over volumes that were
  copied there by hand.
- **The data before the switch:** the Check asks the state driver whether
  the data needs a migration and shows it before anything stops
  ([design](docs/extensions.md#the-data-before-the-switch)).

## 0.15

**Traffic into an Installation.**

- **Ingress:** a reverse proxy with TLS, domains and ports below 1024,
  attached to an Installation with its own lifecycle.
- **Logging** as an Installation capability.

## 1.0

**Stable formats.**

- **A JSON format documented on its own,** so it does not follow changes in
  vsd's internal types. Before that, a test pins the JSON and the stored
  records, so that no format changes by accident.
- **Compatibility promises** for the manifest, the wire protocol and the
  Store: what a 1.x release may change, and how an upgrade carries the old
  formats forward.
- **Release archives built in CI,** with attestations a download can be
  checked against.

## After 1.0

Planned, roughly in the order they build on each other:

- **More activation strategies:** rolling (with replicas of a service) and
  canary.
- **More backends and places:** rootful Podman, hosts without systemd, more
  unusual sandboxes, backends that run as separate programs, and clients on
  macOS and Windows.
- **Managed state beyond backups:** migrations, checkpoints and restore
  around a deploy, driven by the application state driver.
- **Metrics** as an Installation capability.
- **Deployment groups:** several Installations, also of different Projects,
  updated in a declared order with one result.
- **Store-wide features:** facilities for every Installation of a Store, such
  as a metrics stack (for example Grafana) that picks up new Installations, or
  a status web panel.
- **Frontends:** a terminal UI, a web UI and an HTTP API over the same client
  library, and unattended automation.
- **Several machines:** one view over several servers, scheduling across
  them, and later a Store whose backend places Installations on more than
  one host.
- **Recovery and diagnosis:** `vsd diagnose` for a service's history and
  health, a diagnosis of a failed operation, and recovery beyond reporting
  an operation as interrupted.
- **Access control:** session policies and access classes per runtime
  account, and a record of who started each operation.
- **Live updates:** pushed events instead of polling for logs and progress.
- **Project lifecycle:** fork, rename and aliases of a Project, and renaming
  native resources while keeping their identities.

## Smaller features

Planned, not yet given a release; each can land in any minor release:

- **Scheduled jobs** (cron-like tasks of an Installation).
- **More for shared networks:** opening only chosen ports to the other
  members, renaming a network, and joining one without a restart.
- **Less repetition in the manifest:** service defaults or `extends`, and a
  manifest split over several files.
- **A guided merge** of two people's configuration edits ([#24](https://github.com/universal-abstraction/vsdeploy/issues/24)).
- **A settings example that fits the Release:** `vsd config init` lists the
  services and ports it declares ([#14](https://github.com/universal-abstraction/vsdeploy/issues/14)).
- **Configuration editing on the server,** in a draft that becomes a
  Revision.
- **`vsd installation stats`:** CPU, memory, network and disk use per service.
- **A secret store** instead of private configuration files.
- **Test runs and production clones** of an Installation.
- **Cleanup policies:** batch cleanup, retention of old Releases and
  Revisions, and per-resource deletion.
- **Configuration checks** against a schema the Project declares.
- **Proxy settings for builds,** given to vsd instead of to Podman
  ([#40](https://github.com/universal-abstraction/vsdeploy/issues/40)).
- **Provenance:** the Git commit of a publish from a plain directory.
- **Shell completion of object names,** and installing completion scripts
  for you.
- **Lists sorted by the field you choose.**

Deferred capabilities and the hooks kept for them are in
[docs/extensions.md](docs/extensions.md). Ideas and bugs are tracked as
GitHub issues; open one to propose or discuss an item.

## Known debts

What is wrong or unfinished in the code that exists, apart from the features
above. The ones a user can run into, and what to do until they are fixed, are in
[limitations](docs/guide/limitations.md#known-problems). "Any" means that no
release is chosen: the fix can land in any minor release.

| Debt | Issue | Planned |
| --- | --- | --- |
| A lost connection is noticed late or not at all | [#29](https://github.com/universal-abstraction/vsdeploy/issues/29) | [0.9](#09) |
| Different causes of a lost session end in the same words | [#30](https://github.com/universal-abstraction/vsdeploy/issues/30) | [0.9](#09) |
| An operation with an unknown outcome is not always shown as such | [#31](https://github.com/universal-abstraction/vsdeploy/issues/31) | [0.9](#09) |
| The result of a Check with a lot of output does not fit in a reply | [#32](https://github.com/universal-abstraction/vsdeploy/issues/32) | [0.9](#09) |
| `vsd doctor` accepts a wrong Store ID, and advises an install when SSH fails | [#10](https://github.com/universal-abstraction/vsdeploy/issues/10), [#11](https://github.com/universal-abstraction/vsdeploy/issues/11) | [0.9](#09) |
| Changes that need a new message wait for one protocol version | [#33](https://github.com/universal-abstraction/vsdeploy/issues/33) | [0.9](#09) |
| The setup of a server lives in the crate of the local state | [#9](https://github.com/universal-abstraction/vsdeploy/issues/9) | [0.10](#010) |
| Rules of the backend port that only the Podman backend knows | [#35](https://github.com/universal-abstraction/vsdeploy/issues/35) | [0.12](#012) |
| An image in `RUN --mount=…,from=` is not pinned | [#39](https://github.com/universal-abstraction/vsdeploy/issues/39) | [0.13](#013) |
| No test notices a changed field of CLI JSON or of a stored plan | [#34](https://github.com/universal-abstraction/vsdeploy/issues/34) | [1.0](#10) |
| The archive depends on the C compiler of the machine that builds it; gaps in `install.sh` and CI | [#43](https://github.com/universal-abstraction/vsdeploy/issues/43) | [1.0](#10), parts any |
| An interrupted `vsd config pull` can leave files of two Revisions; `copy.rs` and `scope.rs` are too large | [#41](https://github.com/universal-abstraction/vsdeploy/issues/41), [#9](https://github.com/universal-abstraction/vsdeploy/issues/9) | any |
| The advice after a declined or interrupted deploy leaves out options that `vsd promote` needs | [#46](https://github.com/universal-abstraction/vsdeploy/issues/46) | any |
| vsd panics when its output pipe is closed | [#36](https://github.com/universal-abstraction/vsdeploy/issues/36) | any |
| `vsd logs` passes control sequences to the terminal | [#38](https://github.com/universal-abstraction/vsdeploy/issues/38) | any |
| A protected Target asks only for the Installation's name | [#16](https://github.com/universal-abstraction/vsdeploy/issues/16) | any |
| A Store restored next to the original controls the same services | [#21](https://github.com/universal-abstraction/vsdeploy/issues/21) | any |
| Queries that slow down as the history grows | [#42](https://github.com/universal-abstraction/vsdeploy/issues/42) | any |
| Commands differ in details; wording | [#18](https://github.com/universal-abstraction/vsdeploy/issues/18), [#19](https://github.com/universal-abstraction/vsdeploy/issues/19), [#37](https://github.com/universal-abstraction/vsdeploy/issues/37) | any |
