# vsdeploy

[![Check](https://github.com/universal-abstraction/vsdeploy/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/universal-abstraction/vsdeploy/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Deploys you can see, check and undo.**

**v**ery **s**imple. **v**ery **s**afe. **v**ery **s**ure.

`vsd` deploys trusted containerized applications to your own server.
Releases and configurations are immutable. Every change is a recorded
operation with an ID you can inspect later. Going back to an earlier version
is one command.

The first backend runs rootless Podman containers under systemd (Quadlet) on a
Linux server reached over SSH. Other runtimes and places are planned
([roadmap](ROADMAP.md)).

```text
$ vsd release publish
Release 1 (1.0.0) published on box/main · 9f3e1a2b · built app
$ vsd deploy
deploy of box/main/my-app/web (context)
Takes the code here: Release 1 (1.0.0), main 3f2a1bc4
Takes the files edited here: settings.json
  ✓ config apply  Revision #1                 0.2s
  ✓ prepare       starts app                  1.4s
  ✓ check         1 check passed              0.9s
                  └ ✓ app                     0.9s

Deploy of box/main/my-app/web: first start, Revision #1
  STARTS WITH
  Release        1 (1.0.0)
  Code           main 3f2a1bc4
  Port app.http  127.0.0.1:8080
  Files          settings.json

  SERVICE        ACTION  WHY
  app            starts  first start

Continue? [y/N] y
  ✓ promote       started app                 2.3s

web runs Revision #1 · Release 1 (1.0.0)
```

## Why vsd

- **You see what runs and what will change.** Before a deploy stops
  anything, vsd checks the new version and shows what happens to each
  service. It asks before it changes what runs when it takes the code in
  your directory, when you did not name the Target and Installation yourself,
  and always on a protected Target.
- **Every step is explicit.** Publish, prepare, check and promote are
  separate operations with a recorded outcome. An interrupted operation is
  reported as interrupted, never as done.
- **There is a way back.** A rollback deploys an earlier Revision: exactly
  the earlier code and configuration. Data in volumes stays as it is.

### Compared to

| | vsd | Compose over SSH | Kamal | Dokku, Coolify | Ansible |
| --- | --- | --- | --- | --- | --- |
| Record of every deploy | yes | no | audit log | deploy log | run output |
| Rollback | code and config | by hand | earlier image | earlier image | you write it |
| Plan shown before the switch | yes | no | no | no | check mode |
| Zero-downtime switch | planned | no | yes | yes | you write it |
| TLS and domains | planned | by hand | yes | yes | you write it |
| Several servers | one status; scheduling planned | by hand | yes | Coolify | yes |
| Where images are built | on the server; elsewhere planned | anywhere | locally, in CI or on a build host | on the server | anywhere |
| Web UI | planned | no | no | Coolify | no |

## Concepts

- **Project**: your application, a directory with `deploy/project.toml`.
- **Release**: an immutable published version of a Project: its sources and
  the images built from them.
- **Installation**: one running copy of a Project on a server, with its own
  configuration, ports and volumes. Staging and production are two
  Installations.
- **Revision**: an immutable Release plus the configuration, ports and
  networks of one Installation.
- **Operation**: one recorded change, with an ID and a final outcome.
- **Remote**: a local profile that says how to reach one server account.
- **Store**: the directory on the server where vsd keeps everything it owns.
- **Target**: one Store on one Remote, written `REMOTE/STORE`.

[Concepts](docs/guide/concepts.md) explains them in full.

## Quick start

This page and the [guide](docs/guide/) describe the `main` branch. For the released 0.9.0, whose commands differ,
read [its own pages](https://github.com/universal-abstraction/vsdeploy/tree/v0.9.0#quick-start).

First install vsd, then create the runtime account on the server and the
`box` Remote profile on your machine ([install](docs/guide/install.md),
sections 1 to 3). When
`server install` prints administrator commands, run them on the server. When
`store init` prints a `[stores.main]` entry, add it to the profile.

```sh
vsd project scaffold ./hello --template single --backend podman-quadlet
cd hello
vsd project check                # local validation, no SSH
vsd server install box           # once per server: prints the administrator's commands
vsd store init box/main          # once: prints the [stores.main] entry for the profile
vsd context use box/main         # where this working copy's commands act
vsd release publish              # sources up, images built on the server
vsd installation create web      # asks for the port; the context now has the Installation
vsd config edit                  # the config file, from its example
vsd deploy                       # makes Revision #1, then prepare, check, promote
```

[First deploy](docs/guide/first-deploy.md) explains each step and its
output. Templates (`vsd help project scaffold`): `single`, `web-sqlite`,
`web-postgres`, `worker-queue`, `static-site`. Every command has detailed
help (`vsd help COMMAND`), and `--json` gives versioned machine-readable
output.

## Status

The latest release is [0.9.0](docs/releases/0.9.0.md). Install it from the
[release archive](docs/guide/install.md#1-the-client) or
[build it from source](#building-from-source).

vsd covers the lifecycle of an application on one server: publish, configure,
deploy, update, roll back, logs, start, stop and removal, and networks between
applications. A deploy can interrupt the services it replaces; zero-downtime
strategies are planned. For a service that starts and stops quickly this is about a
second. What is missing and what is known to be wrong is in the
[limitations](docs/guide/limitations.md), what comes next in the
[roadmap](ROADMAP.md#010).

## Documentation

| Document | Content |
| --- | --- |
| [User guide](docs/guide/README.md) | install, deploy, update, roll back, operate, troubleshoot |
| [Roadmap](ROADMAP.md) | vision, principles, what is done, what comes next, known debts |
| Release notes | [0.9.0](docs/releases/0.9.0.md), [0.8.0](docs/releases/0.8.0.md) |
| [Architecture](docs/architecture.md) | components, operations, safety invariants |
| [Domain](docs/domain.md) | the models and their operations |
| [Server code](docs/server.md) | crates, layout, backend port, rules |
| [Decisions](docs/decisions.md) | design decisions and why they were taken |
| [Extensions](docs/extensions.md) | how planned capabilities fit the code |
| [Contracts](docs/contracts/) | manifest, Remote profile, protocol, CLI, Store, state driver |
| [Development](docs/development.md) | build, tests, VM suites |
| [Contributing](CONTRIBUTING.md) | how to propose a change |

## Building from source

Install the Rust toolchain pinned in `rust-toolchain.toml`. Changing vsd takes a
little more ([prerequisites](docs/development.md#prerequisites)).

```sh
git clone --branch v0.9.0 https://github.com/universal-abstraction/vsdeploy && cd vsdeploy
./install.sh      # builds, then vsd into ~/.local/bin, vsd-server into ~/.local/libexec/vsdeploy
```

The `main` branch is a development version: there `./install.sh` installs `vsd-dev`, which
[stands beside](docs/guide/install.md#a-development-version-beside-it) the released `vsd`.

The `make` targets work offline: `CARGO_HOME="$PWD/.cargo-home" cargo fetch --locked`
once before the first
([development](docs/development.md)).

`make archive` builds the release archive, with both binaries linked
statically.

## License

[MIT](LICENSE)
