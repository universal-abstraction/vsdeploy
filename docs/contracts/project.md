# Project directory and manifest

The manifest parser is `crates/vsdeploy-domain/src/manifest/`,
shared by client and server. The backend section is checked by the backend it
names (`crates/vsdeploy-backend-podman-quadlet`), which client and server get
from `crates/vsdeploy-backends`. `crates/vsdeploy-project` owns
discovery, initialization and source capture; the copies under `.vsd/` are
`crates/vsdeploy-workspace`'s.

## Identity

- `deploy/.project-id` is the Project identity: one UUID in the lowercase
  hyphenated form ([decision 19](../decisions.md#d19-uuids-in-the-standard-hyphenated-form)) followed by one LF. Copying or cloning the directory keeps
  the UUID. Other forms are refused.
- `deploy/project.toml` holds the name and the application definition. It must not
  contain `project.id`.
- Identity regeneration (fork) and Project rename are not implemented.

## Commands that touch the directory

| Command | Effect |
| --- | --- |
| `vsd -C DIR project init --name NAME` | Adds identity and a minimal, incomplete manifest to the current directory (or `DIR`), also inside another Project, which it names on stderr. The identity file is written first; an identity-only result can be completed later with the same UUID. Existing files are never replaced. |
| `vsd project scaffold DEST --template NAME --backend podman-quadlet` | Copies a repository example (`examples/NAME`, with its README) into an absent destination with a fresh identity. The templates and what each shows are listed by `vsd help project scaffold` and in the [guide](../guide/examples.md). |
| `vsd project check` / `project files` | Local validation and the list of selected source files. No SSH, no build, no preparation. `check` refuses what publication would refuse: it runs the server's `Definitions` check (backend section and Containerfile rules of [server](../server.md#backend-port)) and prints the manifest's warnings as `advice` with the same code; inputs a prepare step still has to generate are checked by `bundle` after that step. It lists every problem it finds in one run, up to 30, and applies the limits of the archive. |
| `vsd project bundle --file FILE` | Builds the source archive locally. |
| `vsd release publish` | Builds the source archive, uploads it and waits while the server builds the images and records the Release. |

Discovery walks upward from the working directory, independently of Git. The
nearest directory with an identity or manifest is the boundary: an invalid or
partial candidate never falls back to a parent. `vsd -C DIR` starts the
walk in `DIR`.

## Manifest (schema 4)

Parsed by `crates/vsdeploy-domain/src/manifest/` ([decision 20](../decisions.md#d20-services-are-described-by-a-neutral-schema)); there is no reader for
schema 3 ([decision 1](../decisions.md#d1-compatibility-stores-migrate-forward-from-080)). Services are typed fields; the backend generates every native
file. One file, `deploy/project.toml`, holds only what is the same
for every Installation (the ones that differ are the
[installation config](#installation-config)). `deploy/project.d/` is
reserved: a Project that has it is refused by `project check` and a publish,
from the directory and from Git. A manifest error names the file, line, column
and field, also in the backend section, and one run lists all of them. Rules
that an earlier vsd did not have are checked by `project check`, a publish and
the server's intake, never when a stored Release is read
([decision 52](../decisions.md#d52-rules-of-a-publish-are-apart-from-the-reader-of-manifests),
`crates/vsdeploy-domain/src/manifest/admission.rs`). Every duration is a
string of whole hours, minutes and seconds, largest first (`"30s"`, `"2m"`,
`"1h"`, `"1m30s"`). Its sections come in groups:

- **Application.** `[project]` (`name`, `version`); `[artifacts.NAME]`:
  `kind = "oci-image"` with exactly one of a `build` table (`context`, `file`,
  `pull`, `memory`, `cpus`, optional `timeout` up to `1h`; `context` and
  `file` are Project-relative and independent) or `image`, a registry image
  pinned by digest (`"docker.io/library/postgres:17.9-alpine@sha256:…"`: a
  registry host with a dot, a port or `localhost`, a lowercase path, an
  optional tag, `@sha256:` and 64 lowercase hex digits). Artifacts of the same
  content share one image on the server ([decision 22](../decisions.md#d22-artifacts-are-content-addressed-objects-of-the-store));
  `[configs."FILE"]`: a safe basename with a delivered `example` file,
  `required` (default true) and `secret` (a hint for people only: every config
  byte is private); `[resources.NAME]` with `storage = { type = "volume" }`;
  `[services.NAME]`.
- **Packaging.** `[sources]`: `include` / `exclude` patterns (below) and
  `allow` patterns of private names published on purpose (below); an optional
  `[prepare]` command (`command`, `outputs`, optional `timeout` up to `10m`),
  run only while bundling in an isolated workspace, whose outputs cannot
  replace selected source files.
- Managed resources are deferred ([extensions](../extensions.md)): a resource
  `management` table, `[management]`, `[management.driver]` and
  `[deployments.podman-quadlet.management]` are refused with "managed resources
  are not supported yet". The [state driver contract](state-driver.md) describes
  the later design.
- **Checks.** `[[checks]]`: `service`, `command`, `timeout` (default 30 s,
  1–300 s) and an optional `name`. Optional. A check runs as a one-off container with that service's
  user, environment and configs, without its volumes and without network (no
  other service is reachable). It is the last gate before Promote stops the
  running version, so a check per process of the Release ("import every entry
  point") catches more than one for the main service. The checks run in the
  order they are written and stop at the first that does not pass.
  A `name` is what the deploy, `vsd check` and `vsd operation show` call the
  check: 1–32 lowercase letters, digits and `-`, starting with a letter or a
  digit, and unique in the manifest. Without one, a check is named after its
  service: `app` for the first check of `app`, `app-2` for the second, and
  so on; when that name is given to another check or taken by an earlier
  one, it takes the next free number (unnamed checks of `app`, `app` and `app-2` are
  `app`, `app-2` and `app-2-2`). `project check` and a publish refuse a
  name out of this rule, or one given to two checks, with its field
  (`checks[1].name`). `name` is an
  additive field of schema 4: a manifest without it reads as before, and one
  that uses it needs vsd 0.9.0 or later ([decision 40](../decisions.md#d40-a-check-is-named-recorded-as-it-ends-and-shown-when-it-fails)).
- **Backend.** Optional, at most one. `[deployments.podman-quadlet]` (schema 2): per service an
  allowlist of extra `[Container]` keys, each value literal
  (`services.NAME.container = { ShmSize = "256m" }`): `ShmSize`, `Ulimit`,
  `RunInit`, `Entrypoint`, `WorkingDir`, `StopSignal`; one line of text each, not
  ending in a backslash.
  Keys vsd's guarantees rest on (`Image`, `Pull`, `Volume`, `Mount`, `Network`,
  `PublishPort`, `UserNS`, `Label`, `ContainerName`, `PodmanArgs`, `AddDevice`,
  `Secret`) are never on it.

An artifact is an image; a service is a process run from one, so several
services may share an artifact. Fields of a service (names follow Compose where
the meaning matches):

| Field | Value and default |
| --- | --- |
| `on_change` | `restart` (default) or `confirm`: what a deploy may do when the service's definition changes ([decision 23](../decisions.md#d23-what-a-deploy-does-to-each-service)); with `confirm`, it refuses until the service is named with `--restart SERVICE` |
| `artifact` | required |
| `command` | argument list; default the image's CMD |
| `user` | `"UID[:GID]"`, root allowed; default the image's USER |
| `environment` | table of literal values, not for secrets |
| `env_file` | list of config names; lines `KEY=VALUE`, read by Podman, which keeps quotes as part of the value, so leave values unquoted |
| `configs` | config name → absolute path, mounted read-only; a service sees only the configs it lists |
| `volumes` | resource name → absolute path |
| `tmpfs` | absolute path → size (`{ "/tmp" = "64m" }`) |
| `read_only` | default `true` |
| `cap_add` | only these capabilities may be added (`CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `KILL`, `NET_BIND_SERVICE`, `SETFCAP`, `SETGID`, `SETPCAP`, `SETUID`, `SYS_CHROOT`); default none, all others dropped |
| `ports` | name → container port, TCP; the host side is in the [installation config](#installation-config) |
| `networks` | the networks this service needs, by names of the Project: `["edge"]`, or `{ edge = ["shop"] }` with the names it has there; default none. Which network of the Store `edge` is, the [installation config](#installation-config) says ([decision 58](../decisions.md#d58-the-server-keeps-the-installation-config)). |
| `internet` | default `true`; with `false` the service opens no connection outside its Installation: not to the internet, the local network, or the host, and names outside do not resolve. It still reaches the services of its Installation and, when attached, the members of its networks, and answers on its published ports. Part of the definition: a change replaces the service ([decision 57](../decisions.md#d57-a-service-can-be-kept-from-the-internet)) |
| `depends_on` | list of services; a start waits until each is healthy, or started if it has no `healthcheck`, at every start (a reboot included) |
| `healthcheck` | `test` (exec form: the program and its arguments, without the `CMD` or `CMD-SHELL` of Compose; for a shell write `["sh", "-c", "…"]`), `interval` 10 s (1–300 s), `timeout` 5 s (1–300 s), `retries` 3 (1–10), `start_period` 0 s (0–600 s); optional |
| `stop_grace_period` | default 10 s, at most 300 s |
| `limits` | `memory` required, at least `6m`; `cpus` optional, at least 0.01; `pids` default 512 |

Nothing in a manifest is expanded: `$NAME`, `${NAME}` and `%` reach the container as written. A
`$` in a path of `volumes`, `configs` or `tmpfs` is therefore refused at the check
and at publish, as is a `test` that starts with `CMD`, `CMD-SHELL` or `NONE` or is one
word with spaces ([decision 50](../decisions.md#d50-a-value-of-the-manifest-is-literal)).

Rules: `depends_on` names declared services and has no cycles; paths are absolute and do not overlap; `env_file`
and `configs` name declared configs and `volumes` declared resources. A service
is **ready** when its health check passes, or, without one, when it has run for
10 s without a restart; Promote and start wait for readiness.
`vsd project check` warns about a service with `ports` and no `healthcheck`. Prepare refuses a service whose image declares a `VOLUME` that no
volume, config or tmpfs of the service covers: Podman would make it an anonymous
volume, removed with the container at every stop. Restart is always on failure. Generated by the backend, never
written: the Installation's network and service aliases, image and pull policy,
dropped capabilities and no new privileges, the user namespace, labels and
digests, the autostart target, the volume guard.

## Source capture

- Default capture reads the current directory, with or without Git, including
  untracked and modified files. `--git-ref REF` (project check, files, bundle)
  resolves one Git commit and reads identity, manifest and members from that tree
  only, without replacement refs (`--no-replace-objects`), so the recorded
  commit is the tree captured.
- Patterns are Project-relative: a literal selects one file; `*` and `?` match
  within one path component; a standalone `**` spans zero or more directories.
  Exclusion wins. A directory that a literal names is refused with the pattern
  to write (`web/**`). Dotfiles are ordinary members; `.gitignore` does not select
  sources. Other glob syntax is rejected.
- Capture refuses a selected symlink, special file, submodule, Git LFS pointer,
  file with more than one hard link (another path could change it) and name that
  is not UTF-8 or has a `\` or a control character. What no pattern selects is
  passed: links are never followed, and `project check` warns about a link to a
  directory in which a pattern could select files. Capture bounds the total size
  and fails (without retry) if selected files change during capture. This detects
  observed changes; it is not an atomic filesystem snapshot.
- Private files are refused, not skipped: a selected file that matches a rule
  below fails capture (`project check`, `files`, `bundle`, `release publish`)
  with its path and the rule, all of them at once; exclude it, or, for a rule
  of its name, list it in `[sources] allow`. The outputs of `[prepare]` follow
  the same rules, except that a generated database is allowed. The rules
  (`crates/vsdeploy-project/src/policy.rs`):
  - a path component `.git` or `.vsd`, never allowed;
  - a path component `.venv`, `.uv-cache`, `.cargo-home`, `target`, `.out`,
    `__pycache__`, `secrets`, `profiles` or `backups`;
  - a file named `.env…` (except `….example`), `id_rsa`, `id_ed25519`,
    `deploy.local.toml`, or ending in `.env`, `.key`, `.pem`, `.p12`, `.db`,
    `.sqlite`, `.sqlite3` (and their `-wal`, `-shm`, `-journal` files);
  - whatever `allow` says, content with a private key, a SQLite header, a Remote profile under any
    name, or a credential: `password`, `token`, `api_key`, `secret`,
    `secret_key` or `secret_access_key` (any case, also as a quoted JSON key)
    given with `=` or `:` a value of 16 or more characters without a space. A
    quoted value counts when it has a digit, or when its key is not quoted and
    its first 16 characters are letters, digits, `_`, `/` or `-`. A bare value
    is of letters, digits, `_`, `/`, `+` or `-`; one that is called or indexed
    (`token = new_token(user)`), or that has no digit and reads as an identifier
    (`token: sessionToken`, unless the key is in capitals), is code. The error
    gives the line and the key, never the value. A value passes when it starts
    with `CHANGEME` or `EXAMPLE` (upper case), for example `api_key =
    "CHANGEME_stripe_key"`, or with `$`, `{`, `<` or `%`, or when it contains
    `${`, `{{` or `://`.
- The archive carries the inventory `vsdeploy-manifest.json` (schema 3): the
  Project ID, the source (`{"kind": "directory"}` or `{"kind": "git", "revision":
  COMMIT}`), the generated paths and, per member, mode (644 or 755), size and
  SHA-256. Format and limits (128 MiB, 9999 members, 4 MiB inventory, enough for 9999
  files with paths of 250 characters; a generated file takes its path twice) are
  defined once in `crates/vsdeploy-domain/src/source.rs`; the client builds the inventory
  and the server re-validates membership, digests and limits on intake.
- Server intake (`crates/vsdeploy-server-core/src/intake`) accepts only regular
  members under canonical Project-relative paths, each once, and extracts them as
  new files into the operation's workspace with their mode. The members must be
  exactly the inventory's files with its modes, sizes and digests, and no path is
  a file and a directory at once; the identity
  file must name the inventory's Project; the manifest must be complete with its
  required inputs present; then the backend checks its section (`Definitions`).
  Any failure refuses the publish before anything is built.

## The context journal inside the project

`.vsd/context.toml` (schema 1) is the journal of where the working copy's
commands acted ([decision 31](../decisions.md#d31-the-local-context-of-a-working-copy), [CLI arguments](cli-arguments.md)): `project`, the
Project's UUID, which the file is bound to; `next_serial`; and `[[entries]]`
newest first, each with its `serial`, the `target` and its `store` ID, and
optionally `installation` (`id`, `name`), `release` (`id`, `number`,
`version`), `revision` (`id`, `number`) and `operation`, the last operation
sent with it, with `learned = true` once its outcome is recorded, so
learning it again changes nothing. It holds at most 32 entries, and eviction keeps the newest
entry of each Store. Mode 0600 in the 0700 `.vsd/`; a file another user owns
or others can write is not used. A `.vsd/` another user owns, or that the
group or others may read, write or enter, is refused for the journal and
every configuration copy (`chmod 700 .vsd`), and so is a copy whose
directories or files are not the user's or that others can write. A copy
that was ever open to others is not to be trusted by its modes alone (a
file opened for writing before stays writable to whoever holds it): pull
it again from the server with `vsd config pull --discard-local`. That pull
still reads what is there to put it back on failure, so when the copy's
state or files are refused, first move the copy aside (its directory and
its `NAME.toml` beside it), then pull. Writers hold `.vsd/context.lock`, read the
file again, apply their change and replace it atomically. Only `vsd project
init`, `vsd project scaffold` and `vsd context use` create it. It is never
part of the source identity. `.vsd/` is excluded from Git twice: vsd writes
`.vsd/.gitignore` (`*`) when it creates the directory, so a repository made
later ignores it too, and adds `.vsd/` to `.git/info/exclude` in a Git work
tree (the repository's own `.gitignore` is not changed). A working copy in
which another rule re-includes the files of `.vsd/` (`git check-ignore
--no-index .vsd/context.toml` finds them not ignored) is refused. Git
runs without the repository variables a hook or an editor may pass on
(`GIT_DIR`, `GIT_WORK_TREE`, …). The file
is `crates/vsdeploy-workspace/src/workdir/context.rs`.

## Configuration copies inside the project

`vsd config init|edit|push|pull` keep one Installation's configuration in
`.vsd/config/REMOTE/STORE/NAME/` (the Installation's name; directories 0700,
files 0600, named by their config names) and its state in `NAME.toml` next
to it (schema 6): the Installation's ID, the Release the files are for,
`followed` (that Release's number, when a publish put the copy on it),
`choices` (how often a person chose the copy's Release: `config init
--release`, a pull, a push for a named Release),
`base` and `base_release` (the number of the Revision that was installed when the copy was
pulled, or the newest while nothing was, or that the copy was pushed as, named by the next push, [decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number); and the Release of the Revision whose files were
pulled or pushed), and the SHA-256 of each of those files. A directory whose state names another Installation (the name was
used again after a removal) is refused. `.vsd/` is excluded from Git before
anything is written. `init` writes the Release's examples for missing files and
never replaces one; `edit` opens one file in `$VISUAL`, else `$EDITOR`, else `vi`
(split into words) and reports whether it differs from the last pulled or pushed
Revision, and does not start a copy from examples when the Installation has a Revision to pull; `push` sends every file of the copy for the copy's Release and
refuses anything but regular files with config names; `pull` replaces the
copy with a Revision's files and refuses while the copy has changes that
were never pushed, unless `--discard-local`; a deploy or Prepare of the
newest Revision refuses the same, unless `--allow-unpushed` ([decision 30](../decisions.md#d30-the-client-keeps-as-little-state-as-it-can)). A change
is a file or the Release: a copy whose Release is not its
base's has one until it is pushed.

The copy owns the Release of a push ([decision 31](../decisions.md#d31-the-local-context-of-a-working-copy)): a new copy is for the context's
Release, else the Project's newest; `config init --release`, `config push
--release` and `config pull` move it; and `release publish` moves the copy
of the context's Installation on that Target to the new Release. What a push
or a publish changes in the copy is recorded in the operation's ticket and
applied when its outcome is known, by the command that waited or by a later
`operation show`, `operation log` or `operation list` ([decision 33](../decisions.md#d33-the-client-talks-to-the-server-local-state-is-its-own-libraries)), to the copy as it is then: a
publish moves it forward only and never away from a Release chosen since, a
push changes its base only from the base it named and leaves a Release
chosen since. The ticket records where the copy was (its Release,
`followed` and `choices`), so a Release left and chosen again is a choice
made since. Every change of the state file is made under `NAME.lock`
after reading the file again; a pull replaces files and state
under it and looks for unpushed changes again there, and `init` and `edit`
write a missing file under it, so a file a pull wrote meanwhile is kept.

A pull replaces the copy as one step. It first writes what the copy becomes to
`NAME.pull` (mode 0600: a line of JSON with the new state and the digests of the old
files, then the new files), then replaces the files and the state, then deletes `NAME.pull`. A pull
that was killed is finished by the next command that uses the copy. A file that a
person edited in between is neither old nor new: it is kept, as a change that was not pushed.
When the pull changes that same file, the copy keeps the base it had: the edit was made on the older file, so a push
is refused as stale while the server has the newer one, and does not undo what it holds.

vsd 0.8 kept the published ports in `NAME.settings.toml` next to the state file.
A command that opens the copy removes that file when the server has its values,
and otherwise stops with the `vsd installation set` command that sends them.

## Installation config

The ports and networks of an Installation are on the server, in its Revisions
([domain](../domain.md#revision-immutable),
[decision 58](../decisions.md#d58-the-server-keeps-the-installation-config)). As
text, for `installation edit` and in files, they are TOML:

```toml
[ports.web]
http = 8080                    # 127.0.0.1:8080; "0.0.0.0:8080", "[::1]:8080" or false
[networks]
edge = "proxy"                 # the network of the Store, or false
[aliases.web]
edge = ["shop"]                # instead of the names in the manifest, or false for those
```

A value that is not there says nothing: it neither closes a port nor leaves a
network. Any other table or type is refused.

- `deploy/installations/NAME.toml` in the Project is read by `installation
  create NAME`, by any command that names it with `--settings`, and by a plain
  `deploy` to say that it differs. `installation export` writes it in place and
  keeps comments. The directory never belongs to the sources of a Release,
  whatever `[sources]` selects. `project check` refuses a file there that does
  not fit the manifest.
- `--settings FILE` in a Git work tree also sends the file's last commit. A
  file from a commit that does not follow the one delivered last is refused
  if it would change something.
- `.vsd/installations/REMOTE/STORE/NAME.toml` is written after each change made
  from this working copy and never read.

