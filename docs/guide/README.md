# vsd user guide

How to deploy and run your own containerized applications on your own Linux
server with `vsd`. The guide assumes you know containers (Docker, Compose or
Kubernetes) and SSH; it does not assume you have read vsd's code or design
documents.

## Read in this order

1. [Concepts](concepts.md): the eight words vsd uses, the context that
   says where a command acts, and how a deploy flows.
2. [Install](install.md): the client, the server account, the first Store.
3. [First deploy](first-deploy.md): the `single` example from scaffold to a
   running service, every step explained.
4. [Writing a Project](projects.md): the manifest, task by task.
5. [Examples](examples.md): five commented templates and what each shows.

Then, as you need them:

| Page | When |
| --- | --- |
| [From Compose to vsd](compose.md) | an application with a `compose.yaml`: what becomes of each line, first errors, moving the data |
| [Configuration and secrets](configuration.md) | config files, published ports, shared networks, secrets, working in a team |
| [How a deploy works](deploying.md) | what Prepare, Check and Promote do, downtime, readiness, dependencies |
| [Update and roll back](update-and-rollback.md) | new code, new configuration, a new database image, going back |
| [Day-to-day operations](operations.md) | status, logs, start and stop, when a command asks first, a shell, backups, a new host, disk, upgrades of vsd |
| [Recipes](recipes.md) | Postgres, Redis, WordPress with MariaDB, nginx, a domain with TLS, one tunnel for several applications, staging and production, scripts |
| [Troubleshooting](troubleshooting.md) | an error message and what to do about it |
| [Limitations](limitations.md) | what vsd does not do yet, known problems, and the way around them |

## Where things are described

The guide explains how to do things. Exact rules live in one place each and
the guide links to them: the manifest in [project](../contracts/project.md),
the arguments of every command in [CLI arguments](../contracts/cli-arguments.md)
and what it prints in [CLI output](../contracts/cli-output.md), Remote
profiles and server access in [transport](../contracts/transport.md), the
server's Store in [store](../contracts/store.md).

## Status

This guide describes `main`, which becomes vsd 0.10.0. For the released 0.9.0,
read [the guide of that version](https://github.com/universal-abstraction/vsdeploy/blob/v0.9.0/docs/guide/README.md).
What comes next is in the [roadmap](../../ROADMAP.md#010).
