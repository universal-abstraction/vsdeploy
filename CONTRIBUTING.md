# Contributing

Bug reports, questions and pull requests are welcome. For a larger change,
open an issue first so the design can be agreed before the code.

## Sources of truth

- [docs/guide/](docs/guide/README.md): the user guide, and
  [examples/](examples/): the scaffold templates. Update both in the same
  change as the behavior they show.
- [docs/architecture.md](docs/architecture.md): the design;
  [docs/domain.md](docs/domain.md) its models, [docs/server.md](docs/server.md)
  the Rust code structure.
- [docs/extensions.md](docs/extensions.md): how planned capabilities fit the
  code, and the hooks kept for them. Do not add placeholders beyond those
  listed.
- [docs/decisions.md](docs/decisions.md): why. Follow Accepted decisions;
  discuss Proposed ones in an issue before building on them. Code comments
  refer to entries by number, such as `D3`.
- [docs/contracts/](docs/contracts/): formats and interfaces that must stay
  stable.
- [docs/development.md](docs/development.md): build, test and VM commands;
  [docs/native-testing.md](docs/native-testing.md): the native test stages
  and which a change needs.
- The code itself for current behavior.

If documents and code disagree, say so in the issue or pull request.

## Workflow

- Work on a branch. Use [Conventional Commits](https://www.conventionalcommits.org/).
- Source, comments, tests and documentation are in English.
- Commits, pull requests and issues carry no AI tool attribution, such as
  co-author trailers, "Generated with" lines or session links. CI removes it
  from descriptions and comments and reports it elsewhere.
- Linux is the supported client and server platform today.
- Keep a change to its scope. Report what you find outside it as an issue
  instead of fixing it on the way.

## Code rules

- One adapter per external boundary; validate once when data enters; pass
  only typed models inside ([decision 3](docs/decisions.md#d3-one-adapter-per-boundary-validation-once-at-the-edge)).
- Keep each rule in the model or use case that owns it, not in persistence
  or transport code.
- Prefer one shared mechanism over per-operation copies; a new operation
  should be one declaration plus its handler.
- A format that crosses the client–server boundary (protocol messages,
  archive inventories, contract files) is a typed model in a shared crate,
  never an ad-hoc JSON value on one side.
- A change to the Store format migrates Stores written by earlier releases
  forward. A change to another published format bumps its schema number and
  comes with an upgrade note
  ([decision 1](docs/decisions.md#d1-compatibility-stores-migrate-forward-from-080)).
  This never relaxes correctness, authorization or crash safety.
- Between releases, `main` carries the next version with a `-dev` suffix
  (for example `0.10.0-dev`), so a build of `main` never reports a released version.
  The commit right after a release tag moves the workspace to the next minor
  version with `-dev`; the release commit drops the suffix. Change
  `version` in `Cargo.toml` and `pyproject.toml` (Python spells it
  `0.10.0.dev0`) together with `Cargo.lock` and `uv.lock`. Before you change
  the protocol, the Store schema, CLI JSON, the manifest or another
  published format, check that `main` is on a `-dev` version.
- Every Rust crate follows [docs/server.md](docs/server.md): dependency
  direction, the strict `[lints]` table and `clippy.toml`, no
  `unwrap`/`expect`/`panic` outside tests, no `serde_json::Value` in the
  core, no wildcard arms on domain enums. Every `#[allow]` carries a
  `reason`. Async code only where server.md justifies it.
- Do not copy code from elsewhere without checking its license.

## Verification

- While working: focused tests, compilation and lint for what changed.
- Before opening a pull request: `make check`.
- Native VM tests (`make vm-test`, `make verify`) for changes to the
  server's lifecycle and before a release.
- Never weaken assertions or deadlines, skip required tests or add retries
  to make something pass. Report failures and environment limits as they
  are.
- In the pull request, say which checks ran and their results.

## Documentation rules

- Documents describe the current product or the planned design. Update them
  in the same change as the code they describe. One fact in one place.
- Keep documents short and plain.

## Tooling

- Python is only tooling (the VM runner, the attribution check and Ruff), run
  with uv; its dependencies and Ruff configuration live in the root
  `pyproject.toml`.

## Safety

Native lifecycle tests run only in disposable VMs with machine-ID checks.
Never point a test at a server you care about.
