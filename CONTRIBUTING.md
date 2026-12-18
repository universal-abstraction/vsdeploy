# Contributing

Bug reports, questions and pull requests are welcome. For a larger change,
open an issue first so the design can be agreed before the code.

## Where things are

- [docs/guide/](docs/guide/README.md) and [examples/](examples/): the user
  guide and the scaffold templates. Update them in the same change as the
  behavior they show.
- [docs/architecture.md](docs/architecture.md), [docs/domain.md](docs/domain.md)
  and [docs/server.md](docs/server.md): the design, its models and the crate
  structure.
- [docs/decisions.md](docs/decisions.md): why things are the way they are.
  Comments in the code refer to its entries as `D1`, `D2`, ….
- [docs/contracts/](docs/contracts/): formats and interfaces that must stay
  stable.
- [docs/extensions.md](docs/extensions.md): deferred capabilities and the
  hooks kept for them.

If a document and the code disagree, say so in the issue or pull request.

## Workflow

- Branch from `main`, use [Conventional Commits](https://www.conventionalcommits.org/).
- Source, comments, tests and documentation are in English.
- Linux is the supported client and server platform.
- Run `make check` before opening a pull request. The native VM suites
  (`make verify`, [development](docs/development.md)) are needed for changes
  to the server's lifecycle and before a release.
- Never weaken an assertion or a deadline, skip a test or add a retry to make
  something pass.

## Code rules

- One adapter per external boundary: data is validated once when it enters,
  and only typed models are passed inside (D3).
- Each rule lives in the model or use case that owns it, not in persistence or
  transport code.
- A format that crosses the client–server boundary is a typed model in a
  shared crate, never an ad-hoc JSON value on one side.
- Every crate follows [docs/server.md](docs/server.md): dependency direction,
  the strict `[lints]` table and `clippy.toml`, no `unwrap`/`expect`/`panic`
  outside tests, no wildcard arms on domain enums. Every `#[allow]` carries a
  `reason`.
- Do not copy code from elsewhere without checking its license.

## Documentation

Documents describe the current product. Update them in the same change as the
code they describe, keep one fact in one place, and keep them short.

## Safety

Native lifecycle tests run only in disposable VMs. Never point a test at a
server you care about.
