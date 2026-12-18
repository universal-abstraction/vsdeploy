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
groups of applications and to environment facilities around them.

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
  diagnostics, `doctor` that checks the Store ID it was given.
- **Honest availability.** Say in the Plan preview when a deploy interrupts a
  service, show a failed readiness as such, and study a blue/green switch for
  stateless services.
- **Backend-neutral client.** Project validation through the backend port, so
  the client names no concrete backend: the first step towards other
  backends.

## Later

Recorded ideas, roughly in the order they build on each other:

- **More backends and places:** Docker (rootless and rootful), hosts without
  systemd, a local transport without SSH, builds outside the server (on the
  client or in CI).
- **Activation strategies:** blue/green, then rolling and canary, for services
  that can run twice.
- **Managed state:** application state drivers for backups, migrations and
  checkpoints around a deploy.
- **Installation capabilities:** logging, ingress, metrics, attached to an
  Installation with their own lifecycle.
- **Store-wide features:** facilities for every Installation of a Store, such
  as a metrics stack (for example Grafana) that picks up new Installations, or
  a status web panel.
- **Deployment groups:** several Installations, also of different Projects,
  updated in a declared order with one result.
- **Frontends:** a terminal UI, a web UI or HTTP API over the same client
  library.
- **Several machines:** one view over several servers, moving Releases
  between Stores, and later a Store whose backend places Installations on
  more than one host.

Deferred capabilities and the hooks kept for them are in
[docs/extensions.md](docs/extensions.md). Ideas and bugs are tracked as
GitHub issues.
