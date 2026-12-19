# vsdeploy

[![Check](https://github.com/universal-abstraction/vsdeploy/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/universal-abstraction/vsdeploy/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Deploys you can see, check and undo.**

**v**ery **s**imple. **v**ery **s**afe. **v**ery **s**ure.

`vsd` deploys your own containerized applications with a clear status,
explicit actions and changes you can undo. Today it deploys to your own Linux
server over SSH, as rootless Podman containers under systemd (Quadlet): no
daemon, no agent, no open port on the server.

```text
$ vsd release publish
Release 1 (1.0.0) published on box/main · 9f3e1a2b · built app
$ vsd config push
Revision #1 pushed to web · Release 1 (1.0.0) · settings.json
$ vsd deploy
deploy of web (context) on box/main (context) · Revision #1 · Release 1 (1.0.0)
  ✓ prepare  starts app  1.4s
  ✓ check    1 check passed  0.9s
Promote of Revision #1: starts app (new)
Continue? [y/N] y
  ✓ promote  started app  2.3s
web runs Revision #1 · Release 1 (1.0.0)
```

## Why

For one server, Kubernetes is too much and `docker compose` over SSH is too
little: nothing records what was deployed, a failed update leaves you
guessing, and a rollback means remembering what ran before. vsd sits in
between.

- **Immutable Releases and Revisions.** A Release is your sources plus the
  images built from them. A Revision is a Release plus one Installation's
  configuration. Neither ever changes, so a rollback is exact.
- **Every change is an operation.** Publish, push, deploy and remove each get
  an ID and a recorded outcome you can inspect later (`vsd operation show`).
  An interrupted operation is reported as interrupted, never half-applied.
- **Deploy in three checked steps.** Prepare renders the systemd units,
  Check runs your readiness checks against them, Promote stops the old
  version and starts the new one. A service that did not change is left alone.
- **Rootless and contained.** Services run as rootless Podman containers of
  one runtime account. vsd only touches objects it created (labelled with its
  Store and Installation IDs), and volumes are deleted only with their
  Installation.
- **Several environments, one Project.** Staging and production are two
  Installations of the same Project, each with its own configuration and
  ports, on one server or on two.

### Compared to

| | vsd | Compose over SSH | Kamal, Dokku | Kubernetes |
| --- | --- | --- | --- | --- |
| Server-side daemon | none | Docker | Docker, plus a proxy or platform | many |
| Runs as | rootless Podman under systemd | root Docker | root Docker | cluster |
| Deploy history and receipts | yes | no | partial | yes |
| Exact rollback | yes | by hand | image-based | yes |
| Zero-downtime switch | no ([limitations](docs/guide/limitations.md)) | no | yes | yes |

## Quick start

You need a Linux client and a Linux server with systemd and Podman 5, and an
SSH login to that server.

```sh
# 1. Install vsd and vsd-server into ~/.local/bin (from a release archive or a checkout)
./install.sh

# 2. Create a Project from a template and check it locally
vsd project scaffold ./hello --template single --backend podman-quadlet
cd hello && vsd project check

# 3. Prepare the server once: it prints the administrator commands to run there
vsd server install box
vsd store init box/main

# 4. Publish, configure and deploy
vsd context use box/main
vsd release publish
vsd installation create web
vsd config init && vsd config push
vsd deploy
```

The [user guide](docs/guide/README.md) walks through every step:
[install](docs/guide/install.md) sets up the Remote profile and the server's
runtime account, and [first deploy](docs/guide/first-deploy.md) explains what
each command does and prints.

Templates (`vsd help project scaffold`): `single`, `web-sqlite`,
`web-postgres`, `worker-queue`, `static-site`; see
[examples](docs/guide/examples.md). Every command has detailed help
(`vsd help COMMAND`), and `--json` gives versioned machine-readable output.

## Status

0.8.0 is the first public release. vsdeploy was developed privately before
that, first as a Python prototype (0.7) and then rewritten in Rust; this
repository starts at 0.8.0. It covers the whole lifecycle of an
application on one server: publish, configure, deploy, update, roll back,
logs, start and stop, and removal. It is tested end to end on disposable
Debian 13 VMs with Podman 5. Formats may still change before 1.0; from 0.8.0
on, a release that changes the server's Store migrates it forward.

Not there yet: zero-downtime deploys, building images outside the server,
volume backups, a view over several servers, macOS clients. See
[limitations](docs/guide/limitations.md) for the workarounds. What comes next is
in the [roadmap](ROADMAP.md).

## Documentation

- [User guide](docs/guide/README.md): install, deploy, update, roll back,
  operate, troubleshoot.
- [Architecture](docs/architecture.md) and [design decisions](docs/decisions.md).
- [Contracts](docs/contracts/): the manifest, CLI, protocol and Store formats.
- [Development](docs/development.md): build, tests, VM test suites.

## Building from source

```sh
make check    # format, lint, dependency policy, tests
make build    # target/release/vsd and target/release/vsd-server
make archive  # the statically linked release archive
```

Requires the Rust toolchain pinned in `rust-toolchain.toml`;
[development](docs/development.md#prerequisites) lists the rest.
Contributions are welcome, see [CONTRIBUTING](CONTRIBUTING.md).

## License

[MIT](LICENSE)
