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

## Next (0.9)

- **A clear picture of the state.** `vsd status`: what runs, what is
  prepared, what the local configuration copy is based on, side by side.
- **Easier first connection.** `vsd remote list/show/example`, better SSH
  diagnostics, `vsd doctor` reporting a wrong Store ID in the profile, and
  sudo with a password prompt.
- **Honest availability.** Say in the Plan preview when a deploy interrupts a
  service, show a failed readiness as such, and study a blue/green switch for
  stateless services.
- **Backend-neutral client.** `vsd project check` works without
  Podman-specific code in the client: the first step towards other backends.

## Later

Planned, roughly in the order they build on each other:

- **More backends and places:** Docker (rootless and rootful), rootful
  Podman, hosts without systemd, a local transport without SSH, more unusual
  sandboxes, backends that run as separate programs, and clients on macOS
  and Windows.
- **Builds and images from elsewhere:** builds on the client or in CI,
  registry images by tag with authentication (pinned at publish), and moving
  a built Release between Stores, so staging and production run the same
  image.
- **Activation strategies:** blue/green, then rolling (with replicas of a
  service) and canary, for services that can run twice. Zero-downtime
  deploys come with them.
- **Managed state:** application state drivers for backups, migrations,
  checkpoints and restore around a deploy, a cold copy of the volumes during
  Promote, a guided backup and restore of application data, and backups of
  volumes no driver manages.
- **Installation capabilities:** logging, ingress (a reverse proxy with TLS,
  domains and ports below 1024) and metrics, attached to an Installation
  with their own lifecycle.
- **Deployment groups:** several Installations, also of different Projects,
  updated in a declared order with one result, and networks between them.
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

### Smaller features

Planned, with the design still open:

- **One-off commands:** `vsd exec` with a terminal, or `vsd run` as an
  operation whose output lands in the operation log.
- **One-off tasks of a deploy,** such as a migration run once before the new
  services start.
- **Scheduled jobs** (cron-like tasks of an Installation).
- **Single-service control:** restart or stop one service of an Installation.
- **Less repetition in the manifest:** service defaults or `extends`, and a
  manifest split over several files.
- **A diff of two Revisions:** configuration, settings and Release side by
  side, with secret values hidden, and a guided merge of two people's
  configuration edits.
- **Configuration editing on the server,** in a draft that becomes a
  Revision.
- **`vsd installation stats`:** CPU, memory, network and disk use per service.
- **Automatic rollback** after a failed deploy.
- **A secret store** instead of private configuration files.
- **Test runs and production clones** of an Installation.
- **Cleanup policies:** batch cleanup, retention of old Releases and
  Revisions, and per-resource deletion.
- **Configuration checks** against a schema the Project declares.
- **A check with network:** an opt-in `network = true` for one check, such
  as one that tries a token against its API, shown in the Plan
  ([design](docs/extensions.md#a-check-that-needs-the-network)).
- **The data before the switch:** the Check asks the state driver whether
  the data needs a migration and shows it before anything stops
  ([design](docs/extensions.md#the-data-before-the-switch)).
- **Provenance:** the Git commit of a publish from a plain directory.
- **Shell completion of object names,** and installing completion scripts
  for you.
- **Lists sorted by the field you choose.**
- **A JSON format documented on its own,** so it does not follow changes in
  vsd's internal types.
- **Release archives built in CI,** with attestations a download can be
  checked against.

Deferred capabilities and the hooks kept for them are in
[docs/extensions.md](docs/extensions.md). Ideas and bugs are tracked as
GitHub issues; open one to propose or discuss an item.
