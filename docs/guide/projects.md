# Writing a Project

How to describe your application in `deploy/project.toml`, task by task. The
complete list of fields, defaults and limits is the reference in
[project](../contracts/project.md); every [example](examples.md) is a
commented manifest you can copy from.

## Start

In an existing directory:

```sh
vsd project init --name shop     # writes deploy/.project-id and a minimal deploy/project.toml
```

(a directory inside another Project becomes a Project of its own),

or start from a template: `vsd project scaffold ./shop --template web-postgres
--backend podman-quadlet`. Never copy `deploy/.project-id` between different
applications: it is the Project's identity. Copying the directory (or cloning
the repository) for the same application is fine.

The manifest has these parts:

```toml
schema = 4
[project]                 # name and a display version
[artifacts.NAME]          # images to build
[configs."FILE"]          # files each Installation provides
[resources.NAME]          # volumes
[services.NAME]           # processes
[sources]                 # what is published
[prepare]                 # optional: a generation step on your machine
[[checks]]                # optional: release checks
[deployments.podman-quadlet]   # optional: extra Podman options
```

Run `vsd project check` after every change. It validates everything that can
be validated without the server: field names and values, references between
sections, cycles, overlapping paths, the Containerfile rules, the source
selection, the private-file rules and the size of the archive. Each problem
gets a line with its place and what to write; mistakes of the manifest come
first, then those of the files it selects.

## Images: artifacts and Containerfiles

```toml
[artifacts.api]
kind = "oci-image"
build = { context = ".", file = "deploy/Containerfile", pull = "refresh", memory = "1g", cpus = 2, timeout = "15m" }
```

- Images are built **on the server** at `vsd release publish`, with the
  memory and CPU limits given here; `timeout` is a duration such as `"15m"`
  (default and at most one hour). Plan the server's CPU and memory for builds.
- `context` and `file` are Project paths and independent of each other.
- Every `FROM` names a fully qualified image (`docker.io/library/python:3.13-alpine`,
  not `python:3.13-alpine`), literally: no `ARG` in `FROM`, no `--platform`.
  `COPY --from` and `RUN --mount=…,from=` name an earlier stage of the same file; for
  an image give it a stage of its own, `FROM IMAGE AS tools`. Multi-stage builds
  work ([static-site](../../examples/static-site/deploy/Containerfile)).
- `pull = "refresh"` pulls the base images again at every publish;
  `pull = "pinned"` requires every `FROM` to carry `@sha256:` and never moves.
  Either way the Release records the exact image it built, so a Release never
  changes later.
- **Unchanged artifacts are not built again.** Before a build the server
  compares what it reads (the Containerfile with its base images resolved,
  and every file under `context`) with earlier builds; if they are the same
  and that image is still on the server, the new Release uses it without a
  build (`artifact api: unchanged; …` in the publish log). Changing any file
  under `context`, or a base image that moved under `refresh`, builds again;
  `memory`, `cpus` and `timeout` do not. A `RUN` step is not repeated while
  its text and files are the same, so `apt-get upgrade` or an unpinned
  `pip install` gets nothing new: `vsd release publish --no-cache` builds
  every artifact from scratch. An `ADD` of a URL or a Git repository is
  fetched at every build, so such an artifact is always built.
- **A ready image from a registry** (Postgres, Redis, …) needs no
  Containerfile: name it by digest instead of `build`.

  ```toml
  [artifacts.postgres]
  kind = "oci-image"
  image = "docker.io/library/postgres:17.9-alpine@sha256:c7526c0f…"
  ```

  The reference is fully qualified (registry host, path, optional tag) and
  must carry `@sha256:` with the full digest, so it never moves. The server
  pulls it at publish when it does not have it yet. Equal image content is one
  image on the server: every Release that names the same digest shares it,
  and a deploy leaves its service running
  ([which services a deploy replaces](deploying.md#which-services-a-deploy-replaces)).

  An image your CI builds can be used the same way. The cost: you edit the
  `image =` line for every build. Builds outside the server are
  [planned for 0.13](../../ROADMAP.md#013).
  To add files to a registry image, build it from a Containerfile instead.
- Several services may use one artifact
  ([worker-queue](../../examples/worker-queue/deploy/project.toml)).

## Processes: services

```toml
[services.api]
artifact = "api"
command = ["python", "/app/app.py", "serve"]   # argv; default the image's CMD
user = "1000:1000"
environment = { DB_HOST = "db" }
env_file = ["app.env"]
configs = { "db-password" = "/config/db-password" }
volumes = { pgdata = "/var/lib/postgresql/data" }
ports = { http = 8080 }
depends_on = ["db"]
healthcheck = { test = ["python", "/app/app.py", "ready"], interval = "5s", start_period = "30s" }
stop_grace_period = "30s"
limits = { memory = "256m", cpus = 1, pids = 256 }
```

Field by field, with what is different from Compose:

| Field | Notes |
| --- | --- |
| `on_change` | `restart` (default) or `confirm`. A deploy replaces only services whose definition changed (and restarts those that depend on them); with `confirm` (a database, a queue) it refuses to stop this one until you name it with `--restart SERVICE`. See [deploying](deploying.md#services-that-need-confirmation). |
| `command` | an argument list, no shell. The image's `ENTRYPOINT` stays; to replace it, use the backend option `Entrypoint`. |
| `user` | `"UID:GID"` numbers. Needed when the image's `USER` is a name and the service mounts configs, env files or volumes; vsd then maps the runtime account to that UID so mounted files are readable. A volume is writable only when the image's directory at its path has that owner: [below](#volumes-and-user). |
| `environment` | literal values in the manifest, the same for every Installation. Not for secrets: they would be in the published sources. |
| `env_file` | config files read as environment, one `KEY=VALUE` per line, values unquoted. Per Installation, private. |
| `configs` | config files mounted read-only at an absolute path. A service sees only the configs it lists. |
| `volumes` | resource name → path. |
| `tmpfs` | `{ "/path" = "64m" }`: writable memory-backed directories. |
| `read_only` | default `true`: the image's file system is read-only. Podman still mounts writable tmpfs on `/run`, `/tmp`, `/var/tmp` and `/dev/shm`. A program that writes elsewhere needs a `tmpfs`, a volume or `read_only = false`. |
| `cap_add` | every capability is dropped; you may add back only those in Podman's default set (`CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `KILL`, `NET_BIND_SERVICE`, `SETFCAP`, `SETGID`, `SETPCAP`, `SETUID`, `SYS_CHROOT`). |
| `ports` | name → container port (TCP). Where each Installation publishes it on the server is in its [installation config](configuration.md#published-ports); a closed port is reachable only inside the Installation. |
| `networks` | the networks of the server this service needs, by a name of your choice: `["edge"]` to reach others there, `{ edge = ["shop"] }` to be reached as `shop`. Which network of the server `edge` is belongs to the [installation config](configuration.md#shared-networks); vsd asks for it. |
| `internet` | default `true`. `false` keeps the service from opening connections outside: see [no internet](#a-service-without-internet). |
| `depends_on` | other services of the Project. Every start, a reboot included, waits until each is healthy (or started, without a health check). A service whose dependency is replaced by a deploy restarts with it. No cycles. |
| `healthcheck` | `test`: the program and its arguments, without the `CMD` or `CMD-SHELL` Compose puts first; with a shell `["sh", "-c", "wget -q localhost:8000 \|\| exit 1"]`. The program must be in the image. Also `interval` (10s), `timeout` (5s), `retries` (3), `start_period` (0s, at most 10m). [It also kills](#a-health-check-also-kills). See readiness below. |
| `stop_grace_period` | time between SIGTERM and SIGKILL (default 10s, at most 5m). The program runs as PID 1 of its container, where SIGTERM has no default action: it must handle the signal, or every stop, and so every deploy, waits this long and kills it. Node does not handle it by itself: add a handler, or an init process with `services.NAME.container = { RunInit = "true" }` in the [backend section](#podman-options-the-backend-section). The operation log names a service that was killed. |
| `limits` | `memory` is required (`256m`, `1g`); `cpus` optional (may be fractional); `pids` default 512. |

Nothing in the manifest is expanded: `$NAME` in a `command` reaches the program
as these characters. A shell expands it from the container's environment:
`command = ["sh", "-c", "exec server --port $PORT"]`. What differs between
Installations goes into a config.

Durations are written `30s`, `2m`, `1h` or `1m30s`. There is no `restart:` field: a service
that fails (exits with an error, or its health check fails) is restarted after
5 s; one that exits cleanly stays stopped.

**Networking.** Each Installation has its own network; services reach each
other by service name (`db:5432`). Other Installations reach neither the names
nor the addresses, unless a service names a
[shared network](configuration.md#shared-networks) in `networks`.

### Volumes and `user`

A new volume takes over the files and the owner of the image's directory at its
path. When that directory belongs to root, a service with `user = "1000:1000"` gets "Permission denied"
there. Create it with the right owner in the Containerfile, before the first deploy:
`RUN mkdir -p /data && chown 1000:1000 /data`. A volume that exists already keeps its owner.

### A health check also kills

One check answers two questions: is the service ready, and is it still alive.
After `retries` failures in a row the container is killed with SIGKILL, without
`stop_grace_period`, and started again 5 s later. Failures during `start_period`
do not count, and the period ends with the first success. So:

- `start_period` must cover the slowest start there will ever be. For a database
  that is not the first one, but the recovery after a crash
  ([Postgres](recipes.md#postgres)).
- The test should fail only when a restart helps. A check that asks the database
  through the web service restarts the web service when the database is slow.
- A service that may need longer than 10 minutes, the longest `start_period`, is
  better off without a health check: then nothing kills it, and Promote and
  `depends_on` wait only until it runs.

### A service without internet

```toml
[services.db]
artifact = "postgres"
internet = false
```

A database rarely needs the internet, and a program that was broken into
should not reach it either. A service with `internet = false`:

- still reaches the other services of its Installation by name, and they reach
  it. They keep their own internet access;
- opens no connection to anything else: not the internet, not other machines of
  your network, not programs on the server itself. Names outside do not
  resolve;
- still answers on its [published ports](configuration.md#published-ports);
- may join a [shared network](configuration.md#shared-networks), and then also
  reaches the services there.

It is a barrier for this one service. Another service that has internet can
still pass data on if its program does that. Whatever the service downloads at
start (extensions, updates) must be in the image instead. Image builds and
`[prepare]` are not affected; checks never have network.

The first `internet = false` in a Project, and the removal of the last one,
restart every service of an Installation once at the next deploy: they meet on
another network. A service with `on_change = "confirm"` then needs `--restart
SERVICE`. Later changes restart only the service they are on and those that
depend on it.

**Readiness.** Promote and start wait until each service is ready: its health
check passed, or, without one, it ran 10 s without a restart. The wait for a
service with a health check lasts at most `start_period + retries ×
(interval + timeout) + 30 s`. Give every service with ports a health check;
`project check` warns when one is missing.

## Files per Installation: configs

```toml
[configs."app.env"]
example = "config/app.env.example"   # a file of the Project, published with it
# required = true                    # default
# secret = true                      # a hint for people; every config is private anyway
```

Each Installation keeps its own copy, created from the example
([configuration](configuration.md)). The name is the file name. Configs are
for what differs between Installations or must stay out of the sources:
passwords, API keys, hostnames, feature switches.

A config with `required = false` may be left out of an Installation's
configuration. A service that lists it in `env_file` or `configs` then starts
without that file: no environment file is read, and nothing is mounted at its
path. Its checks run the same way. The application must cope with the file
missing.

## Data: resources

```toml
[resources.pgdata]
storage = { type = "volume" }
```

A resource becomes one Podman volume per Installation, created by the first
Prepare that needs it and removed only with the Installation. If the image
declares `VOLUME /path`, mount a volume (or a tmpfs or a config) there:
Prepare refuses an uncovered `VOLUME`, because Podman would give it an
anonymous volume that loses its data at every stop. If a volume vsd created is
missing (removed by hand), vsd refuses to start rather than create it empty.

## Release checks

```toml
[[checks]]
name = "config"           # optional; the default is the service's name
service = "api"
command = ["python", "/app/app.py", "check"]
timeout = "30s"
```

The deploy shows each check by its name. Without a `name`, a check is called
after its service (`api`, then `api-2` for a second check of `api`). A name
you give has 1 to 32 lowercase letters, digits and `-`, starts with a
letter or a digit, and is not the name of another check. A check without a
name takes the next free number when its default is already used. Print something useful when a check fails: the deploy shows the end of
that output under the error.

A check runs as a one-off container of the named service, with its user,
environment and configs, **without volumes and without network**, against the
prepared Plan, before Promote stops anything. Use checks to validate
configuration and to prove each process can start (imports, templates, config
syntax: `nginx -t`). They cannot reach the database or other services
(a check with network and one that sees the data are
planned for [0.11](../../ROADMAP.md#011) and [0.14](../../ROADMAP.md#014)). Write
one per process: a process nobody checked can fail only after the old version
has stopped.

## What gets published: sources

```toml
[sources]
include = ["app.py", "requirements.txt", "config/*.example", "deploy/**"]
exclude = ["**/__pycache__/**"]
```

Patterns are Project-relative: `*` and `?` within one path component, `**`
for any number of directories, nothing else. Exclusion wins. `.gitignore` is
not used. `vsd project files` prints the exact list. A directory needs `/**`
(`web/**`, not `web`). `vsd project check` names a file that no pattern
selects or excludes while files like it in the same directory are published:
a new `helpers.py` next to `app.py`.

Some files are refused when selected, to keep secrets out of archives:

- paths with a component `secrets`, `profiles`, `backups`, `.git`, `.vsd`,
  `target`, `__pycache__` and a few more;
- files like `.env`, `*.pem`, `*.key`, `*.db`;
- content that looks like a private key, a SQLite file, a vsd Remote profile,
  or `password = "a-long-real-looking-value1"`, also as `"password": …` in JSON;
- symbolic links, and files that have a second hard link: put a copy there.

Example values pass when they start with `CHANGEME` or `EXAMPLE`, and so do
references such as `${DB_PASSWORD}`. The error names every such file with its
rule and, for a value, the line; the full list is in [project](../contracts/project.md#source-capture).

A file refused only by its name (a public certificate `cert.pem`, a directory
`profiles/` of your application) can be published on purpose:

```toml
[sources]
include = ["app.py", "profiles/**", "public/cert.pem", "deploy/**"]
allow = ["profiles/**", "public/cert.pem"]
```

`allow` selects nothing by itself, and its content is still checked: a
private key or a real-looking password is refused even when allowed. `.git`
and `.vsd` are never published.

With `--git-ref TAG` (publish, bundle, check, files) vsd takes the files from
that Git commit instead of the working directory. (`--revision` always names
a Revision of an Installation.)

## Generated files: prepare

```toml
[prepare]
command = ["sh", "deploy/build-site.sh"]
outputs = ["public"]
timeout = "1m"       # at most 10m
```

Runs on your machine at `vsd project bundle` and `vsd release publish`, in a
temporary copy of the selected sources, with `$VSDEPLOY_OUTPUT` pointing to an
empty directory. What it writes there under `outputs` joins the archive. It
cannot replace selected files or anything under `deploy/`, and follows the same
rules as they do. An executable stays executable. When the command fails, vsd
shows the end of what it printed. Whatever it left running in the background is
ended with it, also after Ctrl-C. Use it for a
front-end build or a site generator whose tools you have locally
([static-site](../../examples/static-site/README.md)).

## Podman options: the backend section

```toml
[deployments.podman-quadlet]
schema = 2
services.db.container = { ShmSize = "256m" }
```

A short allowlist of Quadlet `[Container]` keys per service: `ShmSize`,
`Ulimit`, `RunInit`, `Entrypoint`, `WorkingDir`, `StopSignal`, each one line
as Quadlet expects it. Everything else (networks, mounts, labels, users,
published ports) vsd generates itself.

## When each mistake shows up

| Found by | What |
| --- | --- |
| `vsd project check` (local) | manifest fields and values, references, cycles, path overlaps, Containerfile `FROM` rules, sources and private files |
| `vsd release publish` (server) | the same again, then the build: base images, `RUN` steps, `COPY` of files you did not include |
| `vsd prepare` | an image `VOLUME` not covered, an image `USER` that is a name with mounts, a host port another Installation uses, an `on_change = "confirm"` service the deploy would stop, not named with `--restart`, Podman older than 5.2 |
| `vsd check` | your `[[checks]]`: configuration and startability |
| `vsd promote` | anything at runtime: a program writing to a read-only path, a failing health check, a crash on start |

The last row is the expensive one: the old version has already stopped. Good
checks move problems up the table.
