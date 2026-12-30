# Development

How to build, test and prepare native test VMs for the code currently in the tree
(the Rust client `vsd` and server `vsd-server`). Commands here are the source
of truth; [CONTRIBUTING](../CONTRIBUTING.md) says when to run them.

## Prerequisites

- Rust toolchain pinned by `rust-toolchain.toml` (1.100.1, with clippy and rustfmt).
- Python 3.11+ and uv, only for the VM runner, the attribution check and the Ruff checks of `scripts/` and
  `examples/`. uv uses the repository cache `.uv-cache` (`[tool.uv]` in the root
  `pyproject.toml`); `.venv` stays in the workspace.
- Cargo uses `CARGO_HOME=$PWD/.cargo-home` (set by the Makefile).
- For the native suites and `make archive`: the musl target and musl-gcc
  (`rustup target add x86_64-unknown-linux-musl`; Debian: `musl-tools`).
- jq, for `make vm-recovery`: the CI script of the guide uses it.
- cargo-deny, for the dependency checks of `make check` and `make
  advisories` (`deny.toml`); the Makefile finds it on `PATH` or in
  `.cargo-home/bin`.
- bash: the CLI's tests run the completion script `vsd __completions bash`
  prints (`crates/vsdeploy-cli/src/commands/completions_tests.rs`).

```sh
uv sync --locked
CARGO_HOME="$PWD/.cargo-home" cargo fetch --locked
CARGO_HOME="$PWD/.cargo-home" cargo install --locked cargo-deny
```

## Everyday commands

| Command | What it does |
| --- | --- |
| `make check` | full offline gate: `make lint`, `make deny` and `make test` |
| `make lint` | `cargo fmt --check`, clippy with `-D warnings`, Ruff check and format check |
| `make test` | Rust workspace tests, a debug CLI build, the tests of the scripts (`install.sh` among them) and the checksums of the fixtures |
| `make deny` | the dependencies' licenses, sources and duplicates against `deny.toml`, offline |
| `make advisories` | the dependencies against the RustSec advisories (fetches the database); before a release and when `Cargo.lock` changes |
| `make build` | the release binaries `target/release/vsd` and `vsd-server` (`scripts/build_release.sh`); `./install.sh [PREFIX]` installs `vsd` into `PREFIX/bin` and `vsd-server`, with its SHA-256, into `PREFIX/libexec/vsdeploy`; between releases it installs `vsd-dev` instead, [beside a released `vsd`](guide/install.md#a-development-version-beside-it) |
| `make archive` | the release archive of [decision 39](decisions.md#d39-what-the-first-release-ships-and-promises): `vsd` and `vsd-server` linked statically for `x86_64-unknown-linux-musl` (`VSDEPLOY_ARCHIVE_TARGET` another), `bin/vsd-server.sha256`, `install.sh`, LICENSE, README and the documents it links to, as `.out/release/vsdeploy-VERSION-x86_64-linux-musl.tar.gz` and its `.sha256`; reproducible from the commit; needs `rustup target add x86_64-unknown-linux-musl` and musl-gcc (Debian: `musl-tools`) |
| `make vm-base` | one-time preparation of the frozen QEMU base (below) |
| `make vm-test` | native check of the operation families in a new clone of the frozen base (below) |
| `make vm-examples` | every scaffold template deployed in a new clone of the frozen base, with the guide's update and rollback (below) |
| `make vm-features` | the feature checks of [native testing](native-testing.md#stage-3-feature-checks) in a new clone of the frozen base |
| `make vm-recovery` | what the guide says to do after something went wrong, in a new clone of the frozen base ([cases](native-testing.md#stage-4-after-something-went-wrong)) |
| `make vm-compatibility` | rehearse setup and restore of the [compatibility fixture](../fixtures/compatibility/) in a new clone and capture its bytes |
| `make verify` | `make check`, then `vm-test`, `vm-examples`, `vm-features` and `vm-recovery`; fails if any failed |

Unit tests live next to the code they test: a small module has an inline
`mod tests`, a larger one a sibling `NAME_tests.rs` (or `tests.rs` inside a module
directory) included with `#[path]`; shared fixtures are in the crate's
`testing.rs`. Cases shared across crates are in `fixtures/`.

Tests of the client side against a server run the server core in the test's
own process, with a backend that builds and deploys nothing and workers as
threads (`crates/vsdeploy-workspace/tests/support/`, shared by the test
crates that include it). `crates/vsdeploy-workspace/tests/mutations.rs`
drives the workspace through a socket pair. `crates/vsdeploy-cli/tests/commands.rs`
drives the `vsd` binary itself: a stand-in for `ssh` on `PATH` runs the test
binary as the server of one session, so every command of a scenario is a
real process with its own session, as in production. What needs a real
backend (Prepare, Check, Promote, start, stop, logs) is covered natively
([native testing](native-testing.md)).

During work, run focused checks for what you changed, for example:

```sh
CARGO_HOME="$PWD/.cargo-home" cargo test --locked --offline -p vsdeploy-project
```

## Repository layout

```text
crates/vsdeploy-domain/     IDs, values, manifest parser, first-release models (pure)
crates/vsdeploy-protocol/   session protocol: frames, handshake, messages, transfers
crates/vsdeploy-backend/    backend port: one trait per capability
crates/vsdeploy-backend-podman-quadlet/  Podman/Quadlet backend: section parser, port impl
crates/vsdeploy-backends/   the backends this build has and the choice between them
crates/vsdeploy-server-core/ Store, operation pipeline, use cases, workers, sessions
crates/vsdeploy-project/    a Project directory: root and identity, manifest check, source capture, templates
crates/vsdeploy-client/     the session with a server: transports (SSH) and typed requests; reads no local state
crates/vsdeploy-workspace/  local state (Remote profiles, tickets, `.vsd/`) and the commands that keep it in step with a server
crates/vsdeploy-setup/      a server before any session: installing `vsd-server`, creating a Store, `vsd doctor`
crates/vsdeploy-cli/        the `vsd` binary: the command tree, where a command acts (scope, context), confirmation, output
crates/vsdeploy-server/     the Rust server binary `vsd-server` (see server.md)
examples/                   example applications used by scaffold and tests
profiles/                   example Remote profile
scripts/                    release build, disposable-VM base preparation
fixtures/                   manifest and source-pattern cases shared by Rust tests
```

## Native tests (disposable QEMU VMs)

The native checks run on the VM base below. What to run, in which stages and for
which change is in [native testing](native-testing.md).

The host needs Linux, QEMU/qemu-img and OpenSSH. Podman, user systemd, test
accounts and sudo policy exist only inside the guest. Never point native tests at
a real server.

**KVM.** The process must be able to open `/dev/kvm`. After being added to the
`kvm` group, a running terminal or agent may still have old groups; use
`sg kvm -c 'make vm-base VSDEPLOY_VM_ACCEL=kvm …'`. `VSDEPLOY_VM_ACCEL=auto`
(default) falls back to the much slower TCG.

**One-time base.** Download `debian-13-genericcloud-amd64.qcow2` and `SHA512SUMS`
from the official Debian cloud image directory into `.out/vm-images/`, then:

```sh
make vm-base VSDEPLOY_VM_IMAGE_SHA512=EXPECTED_OFFICIAL_128_HEX_DIGEST
```

This installs Podman 5.4.x and user-systemd dependencies, resets guest identity
and freezes a read-only base under `.out/vm-bases/debian13/` (`base.json` records
checksums and versions). Rebuild into another `VSDEPLOY_VM_BASE_DIR` instead of
modifying a published base.

**Experiments.** `make vm-experiment-a1` boots a new clone of the frozen base
(new keys and machine ID, checked before anything runs), installs a probe and the
narrow sudo rule, and runs the process-model experiment of [architecture](architecture.md#server-process-model):
sudo and direct access, `KillUserProcesses` off and on, `setsid` and a transient
unit of the runtime user manager, the SSH command returning and
`loginctl terminate-session`. About 20 minutes with KVM; the report is written to
`.out/vm-runs/a1-*/a1-report.json`, outside the tree.
`make vm-experiment-a1b` runs the follow-ups (working directory under sudo, linger
off, `KillExcludeUsers`, `StopIdleSessionSec`, an `at` job, a user-manager
restart); it installs `at` in the clone and so needs network for the guest.

**Binaries of the native suites.** `make vm-test`, `vm-examples`,
`vm-features`, `vm-recovery` and `vm-compatibility` first run `make vm-binaries`: the release
`vsd` and `vsd-server` linked statically for `x86_64-unknown-linux-musl`
(`VSDEPLOY_VM_TARGET` another), built as `make archive` builds them, under
`target/x86_64-unknown-linux-musl/release/`. The suites so run the binaries a
release ships, the client on the host and the server in the guest, on any
build host.

**What the suites share.** `scripts/vm_common.py` has the client on the host, the
setup every suite begins with (Remote profiles, `vsd server install` with the printed
administrator commands, `store init`), requests in the guest, a reboot, and the
evidence collected on a failure: the tails of the operation logs, the images with
parents and labels, Podman's and buildah's containers and the vsd units. Each suite
runs on a new clone of the frozen base (new keys and machine ID, hostname checked
before anything runs); `SUITES` in `scripts/local_vm.py` says which modules
`scripts/vm_suite_*.py` it has. The report,
`.out/vm-runs/SUITE-*/SUITE-report.json`, keeps the results of the cases that ran.
A case belongs into one suite: look for an existing one before adding another.

**Native check of the operation families.** `make vm-test` runs the suite `lifecycle`,
three modules one after the other. Releases (`vm_suite_releases.py`): a second `store
init` and its answer, publish, list and show through both access modes, a
publish interrupted while it builds by a cancel, by stopping its worker unit
and by a reboot (none leaves a build container, the report records the images), prune and remove, and the refusal without
linger. Installations and configuration (`vm_suite_configuration.py`): Installation create (a taken name refused),
list and show through both access modes, `config pull --example`, `config edit --apply`
with a scripted editor, the files on the server (mode 0600, the same bytes), a
file changed at both ends refused and settled, `config pull` refusing to replace edits, a
Release in use refused and Installation removal. Deploy (`vm_suite_deploy.py`): the single example deployed with a published
port and answering on the guest, its observed runtime and `vsd logs` (the
default without Podman events, `-v` with the start, `-vv` with
systemd's lines, `--since` and `--grep` selected in the journal), a
configuration its check refuses blocking Promote while the old version keeps
running, stop and start, a reboot that brings a started Installation back and
one that keeps a stopped one down. The guest needs network to pull the examples' base images.

**Native check of the templates.** `make vm-examples` runs the suite `examples` (`scripts/vm_suite_examples.py`): it
installs the server and a Store as `vm-test` does, then scaffolds, publishes,
configures and deploys every template of `examples/`, checks each answer on
its published port, publishes the single example again and requires its image
to be reused ([decision 24](decisions.md#d24-a-build-whose-inputs-did-not-change-is-not-run-again)), walks the update with a new migration and the rollback of
[the guide](guide/update-and-rollback.md) with web-postgres (the database
keeps running and its data; the Revision found with `revision list`, a
`deploy --revision` of it refused as a downgrade, then `rollback`, which
deploys a copy of it), restarts it, prunes the other Revisions and then the
update's Release, publishes a third Release and removes the first one while
the database keeps running on the shared image ([decision 22](decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store)), reads the Project's operation history and a publish's log, processes a queued job with worker-queue, checks
the prepare step's output and a configuration refused by `nginx -t` with
static-site, refuses to start web-sqlite without a volume somebody removed by hand
(also through systemd) and does not make it again, and removes every Installation with its units,
containers, network and volumes. The guest needs network for base
images and PyPI. The report is `.out/vm-runs/examples-*/examples-report.json`.

**Feature checks.** `make vm-features` runs the suite `features`
(`scripts/vm_suite_features.py`): the checks F1–F22 of [native
testing](native-testing.md#stage-3-feature-checks) — output forms, IDs,
lists, observed state, operations and tickets, edited files, errors,
durations, prune, the CI recipe and a failing health check. The report is
`.out/vm-runs/features-*/features-report.json`.

**After something went wrong.** `make vm-recovery` runs the suite `recovery`
(`scripts/vm_suite_recovery.py`), whose [cases](native-testing.md#stage-4-after-something-went-wrong)
follow the guide, some with the very commands of its pages. The machine that runs it
needs `jq`. `make verify` runs the four suites after `make check`.

**Host profiles.** Native tests cover both
access modes of [decision 18](decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n) (direct SSH to the runtime account; administrator plus
`sudo -n` with a narrow NOPASSWD rule) and a common service-account setup: runtime
account with a `nologin` shell, locked password, a home outside `/home`, linger
enabled. The guest is prepared for the test; real servers are never used.

## Protected local files

These live under ignored directories and must not be deleted or overwritten
during cleanup. Check that no VM or process uses a file before removing anything
under `.out/`.

| Path | Why |
| --- | --- |
| `.out/vm-images/debian-13-genericcloud-amd64.qcow2` | backing image of the frozen base |
| `.out/vm-bases/debian13/` | frozen base and `base.json` |
| `.cargo-home/`, `.uv-cache/`, `.venv/` | toolchain and dependency caches |
