# worker-queue

An API that queues jobs, a worker that processes them and a scheduler that
queues one every minute, all from one image, around a Redis queue.

| File | Role |
| --- | --- |
| `deploy/project.toml` | the manifest: three services from one artifact |
| `deploy/Containerfile` | the application image (standard library only) |
| `queue_app.py` | `api`, `worker`, `scheduler`, `ready`, `check ROLE` |
| `config/queue.env.example` | `JOB_SECONDS`, `SCHEDULE_SECONDS` |

What it shows:

- one artifact, several services, each with its own `command`;
- services without ports and without a health check (ready after 10 s
  without a restart);
- a graceful stop: SIGTERM, then `stop_grace_period` before SIGKILL;
- one `env_file` used by two services;
- Redis as a registry image by digest, with a volume (`appendonly` keeps
  queued jobs) and `on_change = "confirm"`;
- one release check per process;
- a backend option (`Ulimit`).

## Deploy

Create a Project from this template with
`vsd project scaffold DIR --template worker-queue --backend podman-quadlet`
(a scaffolded Project has this README), then run these commands in `DIR`,
with a Target set up
([install](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/install.md)):

```sh
vsd context use box/main
vsd release publish
vsd installation create jobs          # the commands below act on it
vsd config init
vsd config edit --settings            # [ports.api] http = 8090
vsd config push
vsd deploy
```

On the server:

```sh
curl -X POST http://127.0.0.1:8090/jobs   # {"queued": "manual-…"}
curl http://127.0.0.1:8090/               # {"queued": 0, "done": 1}
```

On your machine: `vsd logs --service worker`.

## Try next

- Set `JOB_SECONDS=20`, queue a few jobs and deploy a new Release: the worker
  finishes the job in hand before it stops (its grace period is 30 s).
- Set `SCHEDULE_SECONDS=1`: the check of the scheduler refuses it (5 or more),
  and nothing is replaced.
- A Release with changed code replaces all three application services (one
  image) and keeps Redis; a change of `queue.env` replaces only `worker` and
  `scheduler`.
