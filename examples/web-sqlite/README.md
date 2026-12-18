# web-sqlite

An application that keeps its own data in SQLite files on two volumes and
migrates them when it starts. There is no database service; for one, see
[web-postgres](https://github.com/universal-abstraction/vsdeploy/blob/main/examples/web-postgres/README.md).

| File | Role |
| --- | --- |
| `deploy/project.toml` | the manifest: two `[resources]` mounted into the service |
| `app.py` | the application; `migrate()` upgrades both databases at start |
| `state.py` | a sketch of the deferred managed-state driver; vsd does not run it |
| `config/settings.json.example` | the example each Installation starts from |

What it shows: volumes that belong to the Installation, survive every update
and rollback, and go away only with `vsd installation remove`.

## Deploy

Create a Project from this template with
`vsd project scaffold DIR --template web-sqlite --backend podman-quadlet`
(a scaffolded Project has this README), then run these commands in `DIR`,
with a Target set up ([install](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/install.md)):

```sh
vsd context use box/main
vsd release publish
vsd installation create web     # the commands below act on it
vsd config init
vsd config edit --settings      # [ports.app] http = 8080
vsd config push
vsd deploy
curl http://127.0.0.1:8080/         # on the server; the port is on 127.0.0.1
```

## Try next

- Deploy, call the page a few times, publish a new Release and deploy it:
  the data is still there.
- `vsd installation show`: the resources and their state.
- `vsd installation remove web` asks for the Installation's name, because it
  deletes the volumes; `--yes` skips the question in scripts.

Volumes are not backed up by vsd: [operations](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/operations.md#backups).
