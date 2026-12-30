# web-postgres

An HTTP API that counts visits in Postgres. Postgres runs as a service of the
same Installation, from a registry image pinned by digest.

| File | Role |
| --- | --- |
| `deploy/project.toml` | the manifest, commented by section |
| `deploy/Containerfile` | the API image (Python, `pip install` of pinned packages) |
| `app.py` | the API: migrations at start, `/`, `/healthz`, `ready`, `check` |
| `requirements.txt` | every Python package pinned |
| `config/db-password.example` | the database password, shared by both services |
| `config/app.env.example` | environment of the API (`GREETING`) |

What it shows:

- a registry image by digest (`image = "…@sha256:…"`), no Containerfile;
- a deploy replaces only what changed, so the database keeps running while
  the API is replaced; `on_change = "confirm"` makes a change to the database
  itself wait for `--restart db`;
- one config file mounted into two services (`db-password`);
- `env_file` next to literal `environment`;
- a volume covering the image's `VOLUME`, a `tmpfs`, a numeric `user`;
- `depends_on`: the API starts only when the database is healthy;
- migrations applied by the application at start, under an advisory lock;
- a release check that refuses the example password;
- a backend option (`ShmSize`).

## Deploy

Create a Project from this template with
`vsd project scaffold DIR --template web-postgres --backend podman-quadlet`
(a scaffolded Project has this README), then run these commands in `DIR`,
with a Target set up
([install](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/install.md)):

```sh
vsd context use box/main
vsd release publish               # builds the API, pulls Postgres; the first publish takes a while
vsd installation create staging --port api.http=8080   # the commands below act on it
vsd config edit db-password       # a real password, 12 characters or more
vsd config edit app.env           # GREETING=Hello from staging
vsd deploy
curl http://127.0.0.1:8080/               # on the server: "Hello from staging (visit 1)"
```

`vsd deploy` alone does the same for a first Installation: it asks for the name and the port and stops at the
`CHANGEME` of `db-password`. The check of the Release refuses other passwords that are too short.

## Try next

- **Update with a migration.** Append `(2, "ALTER TABLE visits ADD COLUMN path text")`
  to `MIGRATIONS` in `app.py`, then follow [update](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/update-and-rollback.md#update-the-code).
  The database keeps running; the new API migrates it on start.
- **Change only the greeting.** `vsd config edit app.env --apply`: only the API
  restarts.
- **Change the password.** Postgres reads `POSTGRES_PASSWORD_FILE` only when
  it creates the database, so a new file alone breaks the login. Change it in
  the database first, then `vsd config apply` with `--restart db`:
  [recipes](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/recipes.md#postgres).
- **psql.** `vsd exec db psql -U app app` ([operations](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/operations.md#a-shell-or-a-one-off-command)).
- **Back up.** `vsd exec db pg_dump -U app app > dump.sql`; vsd does not back up volumes.
