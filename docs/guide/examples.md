# Examples

`vsd project scaffold DIR --template NAME --backend podman-quadlet` copies one
of these into a new directory with a fresh identity. Each has a README with
deploy steps and things to try, and a manifest commented section by section.
The sources are in [examples/](../../examples/) of this repository.

| Template | What it is | Read it for |
| --- | --- | --- |
| [single](../../examples/single/README.md) | one web service answering with a message from its config | the smallest complete Project; [first deploy](first-deploy.md) |
| [web-sqlite](../../examples/web-sqlite/README.md) | an application with SQLite files in two volumes, migrated by the application | volumes that outlive Releases |
| [web-postgres](../../examples/web-postgres/README.md) | an API with a Postgres database | a registry image by digest, a database a deploy restarts only on request, a shared secret, migrations, `depends_on` |
| [worker-queue](../../examples/worker-queue/README.md) | an API, a worker and a scheduler from one image, around Redis | several processes from one artifact, graceful stop, checks per process |
| [static-site](../../examples/static-site/README.md) | nginx serving files generated on your machine | `[prepare]`, multi-stage builds, another program's config per Installation |

## Which example shows what

| Feature | single | web-sqlite | web-postgres | worker-queue | static-site |
| --- | :-: | :-: | :-: | :-: | :-: |
| artifact built from a Containerfile | ✓ | ✓ | ✓ | ✓ | ✓ |
| registry image by digest (`image =`) | | | ✓ | ✓ | |
| `pull = "pinned"` with a digest | | | | | ✓ |
| multi-stage build, `COPY --from` | | | | | ✓ |
| `pip install` of pinned packages | | | ✓ | | |
| one artifact for several services | | | | ✓ | |
| `on_change = "confirm"` | | | ✓ | ✓ | |
| `command` | | | | ✓ | |
| numeric `user` | ✓ | ✓ | ✓ | ✓ | ✓ |
| `environment` | | | ✓ | ✓ | |
| `env_file` | | | ✓ | ✓ | |
| config mounted as a file | ✓ | ✓ | ✓ | | ✓ |
| one config in two services | | | ✓ | | |
| `secret = true` | | | ✓ | | |
| volumes (`[resources]`) | | ✓ | ✓ | ✓ | |
| an image `VOLUME` covered | | | ✓ | ✓ | |
| `tmpfs` | | | ✓ | | |
| published port | ✓ | ✓ | ✓ | ✓ | ✓ |
| services without ports | | | | ✓ | |
| `depends_on` | | | ✓ | ✓ | |
| health check with tuned timings | ✓ | ✓ | ✓ | ✓ | ✓ |
| service without a health check | | | | ✓ | |
| `stop_grace_period` | | | ✓ | ✓ | ✓ |
| `limits` with `cpus` and `pids` | ✓ | ✓ | ✓ | ✓ | ✓ |
| `[[checks]]` | ✓ | ✓ | ✓ | ✓ (one per process) | ✓ (`nginx -t`) |
| `[sources]` with `exclude` | | | | | ✓ |
| `[prepare]` | | | | | ✓ |
| `[deployments.podman-quadlet]` | | | ✓ `ShmSize` | ✓ `Ulimit` | ✓ `StopSignal` |
| migrations by the application | | ✓ | ✓ | | |

Not shown by any example, because they are rarely needed: `read_only =
false`, `cap_add`, `required = false` (see [projects](projects.md#files-per-installation-configs)).

## The same Release in two Installations

Every example can run as `staging` and `production` from one Release: create
two Installations, give each its own configuration and host port, deploy each.
[Recipes](recipes.md#staging-and-production) shows the layout.

## Verified how

`make check` scaffolds every template and runs `project check` and `project
bundle` on it. `make vm-examples` ([development](../development.md)) deploys
every template in a disposable VM and, with web-postgres, walks the update
and rollback steps of this guide.
