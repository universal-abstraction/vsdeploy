# From Compose to vsd

You have an application that runs with `docker compose up`, and want the same
on a server under vsd. This page translates a `compose.yaml` line by line,
names the errors nearly everybody meets on the way, and moves the data over.
It needs [an installed server](install.md); the words Release, Installation and
Revision are in [concepts](concepts.md).

## What becomes of each part

| In Compose | In vsd |
| --- | --- |
| `compose.yaml` | `deploy/project.toml`, for what is the same everywhere |
| `.env` | a [config](configuration.md) of each Installation, kept out of the sources: `vsd config edit`, `vsd config push` |
| `build: .` | `[artifacts.NAME] build = { context = ".", file = "Dockerfile", … }`; the server builds the image |
| `image: postgres:17-alpine` | `[artifacts.NAME] image = "docker.io/library/postgres:17-alpine@sha256:…"`, the full name with its digest |
| `environment:` | `environment` for values without secrets; everything else in a config the service lists in `env_file` |
| `${VARIABLE}` | nothing is expanded; write the value into the config |
| `ports: ["8000:8000"]` | `ports = { http = 8000 }` says the container's port; the port of the server is asked at `vsd installation create` and is `127.0.0.1` unless you say otherwise |
| `volumes: ["data:/app/data"]` | `[resources.data]` and `volumes = { data = "/app/data" }` |
| `volumes: ["./app:/app"]` (a directory of yours) | not possible: `COPY` it into the image; a file that differs between servers is a config |
| `depends_on:` | `depends_on = ["db"]`, which waits until `db` is healthy, or only until it runs when it has no health check |
| `healthcheck.test: ["CMD", …]` | `test = […]` without the `CMD`; a shell line is `["sh", "-c", "…"]` |
| `restart: always` | nothing: a service that fails is started again, and all come back after a reboot. One that ends without an error stays stopped |
| `mem_limit`, `deploy.resources` | `limits = { memory = "256m" }`, required |
| `networks:` | nothing for services of one application; [shared networks](configuration.md#shared-networks) between applications |
| `init: true` | `services.NAME.container = { RunInit = "true" }` in the [backend section](projects.md#podman-options-the-backend-section) |
| `docker compose up -d --build` | `vsd release publish`, then `vsd deploy --release @` ([update](update-and-rollback.md)) |
| `docker compose ps`, `logs -f`, `down` | `vsd status`, `vsd logs --follow`, `vsd stop` |
| `docker compose exec db psql …`, `exec -T` | `vsd exec db psql …`; without a terminal it needs no option ([a shell](operations.md#a-shell-or-a-one-off-command)) |
| `docker compose run --rm app …` | `vsd run app …`, which has no input and waits for no other service |

A container also has less freedom than with Docker: its file system is
read-only, it has no Linux capabilities, and it does not run as root of the
server ([nginx and other images that
write](recipes.md#nginx-and-other-images-that-write-to-their-file-system)).

## An example: Flask with Postgres

Before:

```yaml
# compose.yaml
services:
  web:
    build: .
    restart: always
    ports: ["8000:8000"]
    environment:
      DATABASE_URL: postgresql://app:${DB_PASSWORD}@db/app
      SECRET_KEY: ${SECRET_KEY}
    volumes: ["uploads:/app/uploads"]
    depends_on: [db]
  db:
    image: postgres:17.9-alpine
    restart: always
    environment:
      POSTGRES_USER: app
      POSTGRES_PASSWORD: ${DB_PASSWORD}
    volumes: ["pgdata:/var/lib/postgresql/data"]
volumes:
  uploads:
  pgdata:
```

After, `vsd project init --name notes` in the same directory makes the Project and its
identity, `deploy/.project-id`. Then replace the manifest it wrote and add the other
files:

```toml
# deploy/project.toml
schema = 4

[project]
name = "notes"
version = "1.0.0"          # only shown; change it when it helps you

[artifacts.web]
kind = "oci-image"
build = { context = ".", file = "Dockerfile", pull = "refresh", memory = "512m", cpus = 1 }

[artifacts.postgres]
kind = "oci-image"
image = "docker.io/library/postgres:17.9-alpine@sha256:c7526c0f6c3f30260a563d7bcf8ad778effac59a44f8ffa86678c35418338609"

[configs."web.env"]        # DATABASE_URL and SECRET_KEY
example = "config/web.env.example"
secret = true

[configs."db.env"]         # POSTGRES_PASSWORD
example = "config/db.env.example"
secret = true

[resources.uploads]
storage = { type = "volume" }

[resources.pgdata]
storage = { type = "volume" }

[services.web]
artifact = "web"
user = "1000:1000"
env_file = ["web.env"]
volumes = { uploads = "/app/uploads" }
ports = { http = 8000 }
depends_on = ["db"]
healthcheck = { test = ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/', timeout=3)"], interval = "5s", start_period = "30s" }
limits = { memory = "256m" }

[services.db]
artifact = "postgres"
on_change = "confirm"      # a deploy stops the database only with --restart db
user = "70:70"
environment = { POSTGRES_USER = "app" }
env_file = ["db.env"]
volumes = { pgdata = "/var/lib/postgresql/data" }
tmpfs = { "/var/run/postgresql" = "8m" }
healthcheck = { test = ["pg_isready", "-h", "127.0.0.1", "-U", "app"], interval = "5s", start_period = "10m" }
stop_grace_period = "60s"
limits = { memory = "512m" }

[sources]
include = ["app.py", "requirements.txt", "Dockerfile", "config/*.example", "deploy/**"]
```

```sh
# config/web.env.example
DATABASE_URL=postgresql://app:CHANGEME@db/app
SECRET_KEY=CHANGEME
```

```sh
# config/db.env.example
POSTGRES_PASSWORD=CHANGEME
```

```dockerfile
# Dockerfile
FROM docker.io/library/python:3.13-alpine
WORKDIR /app
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt
COPY app.py .
RUN mkdir uploads && chown 1000:1000 uploads
CMD ["gunicorn", "--bind", "0.0.0.0:8000", "--worker-tmp-dir", "/dev/shm", "app:app"]
```

The Dockerfile changed in two places: the base image has its full name, and
nothing is started as root. `USER` is not needed, `user` in the manifest does it.

Then check it on your machine and send it:

```sh
vsd project check
vsd context use box/main
vsd release publish
vsd installation create production      # asks for the port of the server
vsd config init
vsd config edit web.env                # real values instead of CHANGEME
vsd config edit db.env
vsd config push
vsd deploy
```

A Compose file that calls its image by a tag needs the digest once. Any machine
with Podman or Docker tells it:

```sh
podman pull docker.io/library/postgres:17.9-alpine
podman image inspect docker.io/library/postgres:17.9-alpine --format '{{index .RepoDigests 0}}'
```

## What goes wrong at first

- **`missing field limits`, `missing services`, …** `vsd project check` finds
  these without a server. Fix and repeat until it says `ready to publish`; it
  can take a few rounds, since some rules are looked at only when the earlier
  ones hold.
- **`No module named 'helpers'` after the deploy.** A file is missing in
  `[sources] include`: only what is listed there reaches the image, whatever
  `COPY . .` says. `vsd project files` prints the list. A
  [release check](projects.md#release-checks) that imports the program finds
  this before the old version stops:

  ```toml
  [[checks]]
  service = "web"
  command = ["python", "-c", "import app"]
  ```
- **The site runs with the password `CHANGEME`.** vsd sends the config as it is
  and only says which line has it.
  Edit every file `vsd config init` wrote before the first push, and let the
  program refuse such a value at start.
- **`did not start or become healthy`, though the log shows answers with 200.**
  The health check itself fails. Most often its program is not in the image: the
  slim and alpine images have no `curl`. `vsd installation show` prints what the
  check said, while the service still tries. Use the language you have: `python -c` as above, or for Node
  `["node", "-e", "fetch('http://127.0.0.1:3000/').then(r => process.exit(r.ok ? 0 : 1), () => process.exit(1))"]`.
- **An image whose `USER` is a name** (`node`, `postgres`) needs `user` as numbers
  when it has a volume or a config. `podman run --rm IMAGE id` prints them.
- **`operation not permitted` or `read-only file system` at the start.** The image
  expects to be root first or writes beside its volume. Give it `user`, a
  `tmpfs`, or the one capability it needs (`cap_add`).
- **Every deploy takes ten seconds longer.** The program does not end at
  SIGTERM, which is usual for Node: see
  [`stop_grace_period`](projects.md#processes-services).
- **The password is in two files.** Compose put `DB_PASSWORD` into both services;
  here `web.env` and `db.env` each have it, and both must agree. Changing it later
  takes [one step in the database first](recipes.md#postgres).

## Move the data

Deploy first, so that the volumes exist. On the old server stop what writes, so that
nothing is written after the copy, but not the database: `docker compose stop web`. The names of containers and volumes and the
prefix `$RUN` are explained in [on the server, by hand](operations.md#on-the-server-by-hand).

**A database server.** Dump the old one, copy the file to the server, and
[put the dump back](operations.md#put-a-database-dump-back), which replaces the
empty tables the application just made:

```sh
docker compose exec -T db pg_dump -U app --no-owner app > app.sql && gzip app.sql
```

**SQLite and folders of files** live in a volume. Copy a SQLite file only from a
stopped application, or with `sqlite3 OLD.db ".backup NEW.db"`: a plain copy of
a file in use can be broken. Pack the files, stop the application, unpack the
archive into the volume, start again:

```sh
# where the files are now; `docker volume ls` prints the name of the volume
docker run --rm -v notes_uploads:/data docker.io/library/alpine tar -C /data -cf - . > uploads.tar
scp uploads.tar admin@box:/tmp/
ssh admin@box                               # then on the server, with $RUN:
$RUN podman container inspect CONTAINER --format '{{range .Mounts}}{{.Name}} {{.Destination}}{{println}}{{end}}'
```

For a directory of the host instead of a volume: `tar -C ./uploads -cf uploads.tar .`
The last command prints the volume behind each path of the service. Stop the
application (`vsd stop -i production` on your machine), then:

```sh
$RUN podman volume import VOLUME /tmp/uploads.tar
$RUN podman unshare chown -R 0:0 "$($RUN podman volume inspect VOLUME --format '{{.Mountpoint}}')"
```

The files keep the owner they had in the archive, and the service could read them
but not write; the second line gives them to it. `0:0` is right whatever `user` the
service has, because vsd maps that user to the runtime account.

Then `vsd start -i production` from your machine, and look at a page that needs the data.

**A regular copy of a SQLite file.** The program's own language can make a
consistent one while it runs:

```sh
vsd exec app python -c \
  "import sqlite3; sqlite3.connect('/app/data/app.db').backup(sqlite3.connect('/tmp/copy.db'))"
vsd exec app cat /tmp/copy.db > app-$(date +%F).db
```
