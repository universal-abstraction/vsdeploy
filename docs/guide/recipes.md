# Recipes

Short answers to common setups. Each points to an example you can scaffold.

## Postgres

Full example: [web-postgres](../../examples/web-postgres/deploy/project.toml).

```toml
[artifacts.postgres]
kind = "oci-image"
image = "docker.io/library/postgres:17.9-alpine@sha256:c7526c0f…"   # the full digest

[resources.pgdata]
storage = { type = "volume" }

[services.db]
on_change = "confirm"                           # a deploy restarts it only with --restart db
artifact = "postgres"
user = "70:70"                                  # postgres in the alpine image (999:999 in the Debian image)
environment = { POSTGRES_USER = "app", POSTGRES_DB = "app", POSTGRES_PASSWORD_FILE = "/config/db-password" }
configs = { "db-password" = "/config/db-password" }
volumes = { pgdata = "/var/lib/postgresql/data" }   # the image's VOLUME in Postgres 17 and older
tmpfs = { "/var/run/postgresql" = "8m" }
healthcheck = { test = ["pg_isready", "-h", "127.0.0.1", "-U", "app", "-d", "app"], interval = "5s", start_period = "10m" }
stop_grace_period = "60s"
limits = { memory = "512m" }
```

- **`start_period` covers the recovery after a crash**, not the first start. A
  database that was killed, or a host that lost power, first replays its log and
  answers nothing meanwhile. Failed checks count only after this time, and then
  they get the container killed
  ([`healthcheck`](projects.md#a-health-check-also-kills)): too short a time, and the
  database starts its recovery again and again. A deploy does not wait for it: it
  goes on as soon as the check passes. Only a check that never passes takes this
  long to fail a deploy. `10m` is the longest there is.
- **Data path.** Postgres 18 images declare `VOLUME /var/lib/postgresql` and
  keep data in a version directory under it; mount the volume at
  `/var/lib/postgresql` for them. Prepare tells you when a `VOLUME` is not
  covered.
- **The password** is read from the file only when the database is created.
  To change it later: set it inside the database first (`ALTER ROLE app
  PASSWORD '…'` through [psql](operations.md#a-shell-or-a-one-off-command)),
  then put the same value into the file (`vsd config edit db-password`) and send
  it with `vsd config apply --restart db` (the database mounts the file, so it restarts, and the API
  that depends on it with it).
- **Migrations** belong to the application, at start, under a lock
  (`pg_advisory_lock`), as in the example's `app.py`. A long one can run by itself with
  [`vsd run`](operations.md#in-a-container-of-its-own-vsd-run), once the version that has it is active.
- **Backups**: `pg_dump` ([operations](operations.md#backups)).

## Redis

Full example: [worker-queue](../../examples/worker-queue/deploy/project.toml).

```toml
[artifacts.redis]
kind = "oci-image"
image = "docker.io/library/redis:7.4.5-alpine@sha256:bb186d08…"   # the full digest

[services.redis]
on_change = "confirm"
artifact = "redis"
user = "999:1000"                             # redis in the alpine image
command = ["redis-server", "--appendonly", "yes", "--protected-mode", "no"]
volumes = { queue-data = "/data" }            # the image declares VOLUME /data
healthcheck = { test = ["redis-cli", "ping"], interval = "5s", start_period = "10m" }  # reads its file first
limits = { memory = "128m" }
```

Protected mode can be off because only services of the same Installation
reach Redis; if you join Redis to a
[shared network](configuration.md#shared-networks), set a password first. Without
`appendonly` (or `save`), queued data is lost when Redis
restarts.

## WordPress with MariaDB

```toml
[artifacts.wordpress]
kind = "oci-image"
image = "docker.io/library/wordpress:6-apache@sha256:5d2c2125…"   # the full digest

[artifacts.mariadb]
kind = "oci-image"
image = "docker.io/library/mariadb:11@sha256:2b25eed0…"           # the full digest

[configs."wp.env"]
example = "config/wp.env.example"
secret = true

[configs."db.env"]
example = "config/db.env.example"
secret = true

[resources.dbdata]
storage = { type = "volume" }

[resources.html]
storage = { type = "volume" }

[services.db]
artifact = "mariadb"
on_change = "confirm"
user = "999:999"                          # mysql in the image
env_file = ["db.env"]
volumes = { dbdata = "/var/lib/mysql" }
healthcheck = { test = ["healthcheck.sh", "--connect", "--innodb_initialized"], interval = "5s", start_period = "10m" }
stop_grace_period = "60s"
limits = { memory = "512m" }

[services.wp]
artifact = "wordpress"
env_file = ["wp.env"]
cap_add = ["CHOWN", "SETUID", "SETGID", "DAC_OVERRIDE", "FOWNER", "NET_BIND_SERVICE"]
volumes = { html = "/var/www/html" }
ports = { http = 80 }
healthcheck = { test = ["curl", "-sf", "-o", "/dev/null", "http://127.0.0.1/wp-login.php"], interval = "5s", start_period = "60s" }
depends_on = ["db"]
limits = { memory = "512m" }
```

```sh
# config/db.env.example
MARIADB_DATABASE=wp
MARIADB_USER=wp
MARIADB_PASSWORD=CHANGEME
MARIADB_RANDOM_ROOT_PASSWORD=1
```

```sh
# config/wp.env.example
WORDPRESS_DB_HOST=db
WORDPRESS_DB_NAME=wp
WORDPRESS_DB_USER=wp
WORDPRESS_DB_PASSWORD=CHANGEME
```

- The image starts as root and gives the files to `www-data`, hence `cap_add` and
  no `user`.
- Themes, plugins and uploads live in the volume `html`, so a rollback does not
  bring an earlier plugin back. Save the volume and the database together.
- Files and a dump of an old site go in as
  [moving the data](compose.md#move-the-data) says.

## nginx and other images that write to their file system

The root file system is read-only. Podman gives writable tmpfs on `/run`,
`/tmp`, `/var/tmp` and `/dev/shm`; anything else needs a `tmpfs`:

```toml
tmpfs = { "/var/cache/nginx" = "16m" }
```

The official `nginx` image also starts as root and switches users, which
needs capabilities vsd drops. `nginxinc/nginx-unprivileged` runs as user 101
and writes only to `/tmp`: use it
([static-site](../../examples/static-site/deploy/project.toml)). When a
program fails at Promote with "read-only file system", add a tmpfs for the
path it names: the Promote's error shows the service's last log lines,
and `vsd logs` has the rest.

To find both before a deploy, on any machine with Podman or Docker:

```sh
podman image inspect IMAGE --format '{{.Config.Volumes}}'   # VOLUMEs Prepare will ask you to mount
podman run --rm --read-only --tmpfs /tmp IMAGE              # fails where the program writes
```

Each `VOLUME` needs a volume, a tmpfs or a config at that path; Prepare
refuses one that nothing covers, after the build.

## A domain with TLS

Ingress with TLS and domains is [planned](../../ROADMAP.md#015). Until then, publish the service on the host's loopback and put a
reverse proxy in front of it, installed and run by the administrator, for
example Caddy, which gets certificates by itself:

```sh
vsd installation set --port web.http=127.0.0.1:8081
```

```caddyfile
# /etc/caddy/Caddyfile
shop.example.org {
    reverse_proxy 127.0.0.1:8081
}
```

During a Promote the service is briefly down; the proxy answers 502 for that
time. Two Installations (staging and production) use two ports and two site
blocks.

## One tunnel for several applications

One Installation runs `cloudflared`, and it reaches the applications of other
Installations, also of other Projects, over a
[shared network](configuration.md#shared-networks). No application publishes
a port on the host.

Create the network once per Store:

```sh
vsd network create edge -t box/main
```

The tunnel is a Project of its own; `config/tunnel-token.example` holds only
`CHANGEME`:

```toml
# deploy/project.toml of the tunnel
[artifacts.cloudflared]
kind = "oci-image"
image = "docker.io/cloudflare/cloudflared:VERSION@sha256:…"   # the full digest

[configs."tunnel-token"]
example = "config/tunnel-token.example"
secret = true

[services.cloudflared]
artifact = "cloudflared"
command = ["tunnel", "run"]
user = "65532:65532"
environment = { TUNNEL_TOKEN_FILE = "/config/tunnel-token", TUNNEL_METRICS = "127.0.0.1:20241" }
configs = { "tunnel-token" = "/config/tunnel-token" }
healthcheck = { test = ["cloudflared", "tunnel", "ready"], start_period = "30s" }
networks = ["edge"]             # it only calls others
limits = { memory = "256m" }
```

`vsd deploy` asks for a name (`main`) and which network of the server `edge` is; Enter takes the one with
the same name. It stops at the `CHANGEME` in `tunnel-token`: put the token of a tunnel managed in the Cloudflare
dashboard there (`vsd config edit tunnel-token`), then `vsd deploy` again.

Each application says in its manifest what the others call it there:

```toml
# deploy/project.toml of the application
[services.web]
networks = { edge = ["shop"] }
```

After its next `vsd deploy --network edge=edge`, enter `http://shop:8080` as the
service of a public hostname in the Cloudflare dashboard, where `8080` is the
container's port. The tunnel is not restarted, now or at later deploys of the
application. While the application is stopped the tunnel answers with an
error.

`vsd network show edge -t box/main` lists who is connected:

```text
SERVICE      PROJECT  INSTALLATION  NAMES
cloudflared  tunnel   main          -
web          shop     main          shop
```

A reverse proxy in an Installation of its own works the same way.

## Ports below 1024

Rootless Podman cannot bind them. Either use a reverse proxy (above), or let
the administrator lower the limit host-wide:
`sysctl net.ipv4.ip_unprivileged_port_start=80` (and persist it in
`/etc/sysctl.d/`).

## Staging and production

One Release, two Installations with their own configuration and ports:

```sh
vsd deploy -i staging                  # the first one: also makes the Installation
# where it stops at a CHANGEME: `vsd config edit -i staging`, then `vsd deploy -i staging` again
# test staging, then:
vsd installation create production     # every further one is made by its own command
# different passwords and hostnames for each; every file starts from its example
# (with several configs: once for each, as in `vsd config edit app.env -i production`)
vsd config edit -i production
vsd deploy -i production --release N   # N: the Release that the staging deploy named
```

From then on:

```sh
vsd deploy -i staging                  # the code here; it says which Release, for example 5
# after testing staging, the Release it named to production:
vsd deploy -i production --release 5
```

**Give production `--release N`, not the directory.** Then it gets the very images that ran on staging. A
plain `vsd deploy -i production` takes what is in the directory now. When that is unchanged it is the same Release,
but a file you touched after the test makes a new one that nobody tried.

While you work on one of them for a while, make it the context instead of
writing `-i` each time: `vsd context use -i staging`, and `vsd context use
-` to return to the one before. A shell that must stay on one Installation
whatever the context says sets `VSD_INSTALLATION=production`.

Where to put them:

| Layout | Isolation | Cost |
| --- | --- | --- |
| one Store, two Installations | none between them: the same runtime account runs both | a Release is built once |
| two Stores on one Remote | none: Stores of one runtime account can read each other | each Store builds its own Releases |
| two Remotes (two runtime accounts, or two servers) | separate accounts or hosts | each builds its own Releases; publish to each Target |

Mark the Store of production `protected = true` in its
[Remote profile](install.md#5-create-a-store): every command that changes
something there then asks, and a command of one Installation asks you to
type its whole address ([confirmation](operations.md#confirmation)). With a separate
Target for production, `-t prod/main` alone never reaches the Installation
the context holds for staging.

## Scripts and CI

- `-o id` (or `-q`) prints only IDs, one per line: the Release a publish
  created, the Plan a Prepare created, the
  operation of a command that creates nothing (or of any `--no-wait`), the
  operations of a deploy, the rows of a list, the objects a prune removes.
  A command without one (`logs`, `project files`, …) refuses `-o id` before
  it runs (exit 2).
- `-o json` (or `--json`) writes one document to stdout, either `{"schema": 17, "result": …}`
  or `{"schema": 17, "error": {"code": …, "message": …}}`. Exit 0 means success,
  1 an error and 2 a usage error, which is a document too. A completed Check that reports a failed test
  exits 3 (`check_failed`). A stopped deploy includes every accepted step in
  `.error.steps`, in submission order. Reading a ticket with `operation show`
  exits 0 on a successful read. Add `--wait` to return the outcome's exit code.
- Long-running phases appear on stderr after two seconds. A terminal animates
  the current phase. A pipe, `NO_COLOR` or `TERM=dumb` gives one line per phase. Ctrl-C
  or SIGTERM ends the local wait with exit 130; a second one ends vsd at once. Use the
  printed `vsd operation show ID --wait` from any directory to continue
  following the ticket (in the working copy, `vsd operation show --wait` is
  enough). Four cases are different:

  | Ctrl-C while… | Error | What happened | What to run |
  | --- | --- | --- | --- |
  | the sources are captured or `[prepare]` runs | `interrupted` | nothing was published | the same command again |
  | the archive or configuration uploads | `upload_interrupted` | nothing was submitted | the same command again |
  | the command itself is sent | `submission_interrupted` | the server may or may not have it | `vsd operation show ID --wait` |
  | a chain or a prune is between two operations, or asks | `wait_interrupted` | the steps before it are done, nothing else was submitted; a Revision the command itself made is removed again | the same command again |

- Useful paths (with `-o json`): the new Release of a publish,
  `.result.operation.state.Succeeded.result.Release`; the steps of a `deploy`,
  `config apply` or `rollback`, `.result.steps[].operation`, each with its `kind`; the running
  Revision, `.result.summary.active.selection.revision` of `installation
  show`; the Revisions, `.result.revisions[].revision.id` of `revision list`.
- `vsd run SERVICE COMMAND` and `vsd exec SERVICE COMMAND` exit with the command's own code, and with
  125 when vsd failed ([codes](operations.md#exit-codes-of-both)).
- ssh runs non-interactively (`BatchMode=yes`): give CI a key and a
  `known_hosts` entry; in sudo mode the narrow sudo rule is all it needs.
- `--no-wait` returns once the operation is accepted; `vsd operation log ID
  --follow` streams its log until it ends, from any machine with the Project.

### A CI job

```sh
export VSD_TARGET=box/main VSD_INSTALLATION=staging
vsd project check
release=$(vsd release publish --git-ref HEAD -q)
vsd deploy --release "$release" --settings deploy/installations/staging.toml --yes
vsd revision prune --keep 5 --yes && vsd release prune --keep 3 --yes
```

- The deploy takes the config files the server has, so the job needs no
  passwords. Leave `--settings` out when you keep no
  [settings file in Git](configuration.md#keep-it-in-git).
- Clone with the whole history (`fetch-depth: 0` of actions/checkout): vsd compares
  the commits of the settings file and, with `--git-ref`, of the code with the ones it
  got last.
- A checkout has no `.vsd/`, so the job names its scope in the environment. Without a
  terminal a command that would ask fails, so the ones that change what runs or
  remove take `--yes`.
- A job of an old commit that you run again deploys the old code as a new Release.
  The table in its log says `Older code replaces newer`. To go back, use `vsd
  rollback`.

### When the deploy of a job fails

Do not write `vsd deploy || vsd rollback`. The exit code 1 also means that nothing
was touched: another operation was running, a port was taken, a question had no
answer. Then the good version still runs, and the rollback replaces it with the one
before. Ask the server what happened, here with `jq`:

```sh
active='.result.summary.active.selection.revision'
before=$(vsd installation show -o json) || exit 1
before=$(echo "$before" | jq -r "$active")
if ! vsd deploy --release RELEASE --yes; then
  after=$(vsd installation show -o json) || { echo "nobody knows what runs"; exit 1; }
  if echo "$after" | jq -e '.result.summary.attention == null' >/dev/null; then
    echo "refused before anything stopped; what ran goes on running"
  elif [ "$(echo "$after" | jq -r "$active")" = "$before" ]; then
    vsd start               # stopped, but the new version was never installed
  else
    vsd rollback --yes      # the new version did not become ready
  fi
  exit 1
fi
```

A failed check has the exit code 3 and also leaves what runs alone. The version that failed waits as
the [prepared one](deploying.md#the-prepared-version) until somebody promotes or drops it, or another version is
prepared. When the
connection is lost, `installation show` fails too and the job ends there, which is
right: nobody knows yet how the deploy ends. An automatic rollback is
[planned](../../ROADMAP.md#011).

### The first deploy to a new server

A new server needs these steps once, from a workstation; the file in Git brings the
ports and networks, you bring the passwords:

```sh
vsd context use box/main
vsd network create proxy
vsd deploy -i staging              # reads deploy/installations/staging.toml, stops at CHANGEME
vsd config edit CONFIG             # the real values, for each file it names
vsd deploy
```

A new Release that declares another required config file needs the same once from a workstation:
`vsd config edit NEW_CONFIG`, then `vsd deploy --release N`.
