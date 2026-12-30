# Concepts

vsd deploys an application you own to a server you own, and records every
change as an operation with an ID. Today it does this with its first backend:
it builds the images on a Linux server, and runs every service there as a
rootless Podman container under systemd (Quadlet). Other backends are
[planned](../../ROADMAP.md#012).

## The words

| Word | What it is | Closest thing you may know |
| --- | --- | --- |
| **Project** | your application's directory with `deploy/project.toml` (the manifest) and `deploy/.project-id` (its identity, a UUID) | a repository with a `compose.yaml` |
| **Release** | an immutable published version: the source archive, the images built from it, the parsed manifest | a built image tag plus the chart that uses it |
| **Installation** | one running copy of a Project on a server, with its own name, configuration, ports and volumes | a Compose project, a Helm release |
| **Revision** | an immutable pair "this Release + this configuration" for one Installation | a Helm release revision (chart + values) |
| **Operation** | one change (publish, push, prepare, promote, start, …) with an ID chosen by the client and a recorded outcome | a deployment job |
| **Remote** | a local profile: how to reach one server account over SSH | an Ansible inventory host |
| **Store** | the directory on the server where vsd keeps Releases, Installations and operations | a cluster's state |
| **Target** | one Store on one Remote, written `REMOTE/STORE`, for example `box/main` | a kube context |

Two more appear in messages: a **Plan** is what Prepare renders from a Revision
(the native unit files and a fingerprint of every service); a **Check** is
the result of running the Release's checks against a Plan.

Every ID is a UUID, but you rarely type one. A Release and a Revision have a
number, shown wherever they are named (`Release 5`, `Revision #3`) and typed
without the `#`: `vsd revision show 3`. Any argument that takes an ID
also takes its first digits as vsd shows them: `vsd operation show
9f3e1a2b`. vsd looks the prefix up among that Project's or Installation's
objects. If it matches several, the error lists them with their whole IDs. An
Installation is named by its name (lower-case letters, digits and dashes,
starting with a letter) or by its ID. A name, a number and an ID never look
alike. In scripts, use whole IDs or numbers.

Staging and production are two Installations, of one Project, on one or two
Targets. There are no overlay files: each Installation has its own
config files and its own installation config (published ports and networks).

Installations are closed to each other. A **network** made in the Store with
`vsd network create` connects the services that name it
([shared networks](configuration.md#shared-networks)). A service reaches the
internet unless its Project says [`internet = false`](projects.md#a-service-without-internet).

## The context

A command acts on a Target, and most commands on one Installation of it.
Both are options: `-t REMOTE/STORE` and `-i INSTALLATION`. A command's only
positional argument is the object the command is named after: `vsd revision show 3`,
`vsd release remove 2`. So the `vsd installation …` commands take the Installation
there and have no `-i`: `vsd installation set web --port app.http=8080`.

You rarely write `-t` and `-i`, because a working copy remembers where its
commands acted. A value comes, in this order, from

1. the command line;
2. the environment: `VSD_TARGET`, `VSD_INSTALLATION` (for CI and for a shell
   that works on one Installation);
3. the **context**: the newest entry of a journal kept in
   `.vsd/context.toml` of the working copy.

```sh
vsd context use box/main          # choose a Target; nothing contacts the server
vsd context use -i staging        # an Installation on it (looked up on the server)
vsd context                       # where a command acts that names nothing
vsd context list                  # the journal, newest first
vsd context use -                 # back to the entry before
vsd context use @3                # back to the entry the list shows as 3
```

An entry is a path: a Target and under it an Installation, a Release, a
Revision and the last operation sent there. Every mutation the server
accepts moves the context to where it acted and to what it made: after
`release publish` the context has the new Release, after `installation
create` the new Installation, after `config apply` or `deploy` the new Revision. A read
never moves it: looking at production does not make production current. Neither
does a command that was refused or that you answered with no: the context is
then what it was before.

Three rules keep this safe:

- A value you write overrides the context, and everything the context holds
  under it. `vsd deploy -t prod/main` never takes the Installation that the
  context holds for another Target; it asks for `-i`.
- `@` in place of a value takes it from the journal and says so: `@` is the
  newest entry that fits what the command names, `@0` the current one, `@N`
  the entry `vsd context list` shows as N. `vsd revision show @` shows the
  Revision you made last; `vsd logs -i @` reads the Installation you last
  worked on although the current context has none.
- A command that changes something prints what it acts on and where each
  value came from (`stop of prod/main/my-app/web (context)`), and
  one that changes what runs or removes something asks first when a value
  was not written ([confirmation](operations.md#confirmation)).

The context keeps your choices, never the state of the server: what runs is
always asked from the server. A checkout without `.vsd/context.toml` (a CI
job) has no context; its commands name their scope or take it from the
environment. Only `vsd project init`, `vsd project scaffold` and `vsd
context use` create the file.

## Outside a Project directory

What already runs can be looked at and managed from any directory. An Installation then has an address:

```text
box / main / my-app / web
 |     |       |       +-- the Installation
 |     |       +---------- the Project
 |     +------------------ the Store on that server
 +------------------------ the Remote profile
```

```sh
vsd status                          # everything on every server
vsd logs my-app/web                 # finds the server that has it
vsd restart box/main/my-app/web     # the whole address: works everywhere
vsd rollback -i box/main/my-app/web # after -i where a command has another argument
vsd release list -p my-app          # a whole Project: the address without its end
```

You write as much of the address as is needed. `vsd status my-app` is enough when
the Project has one Installation. When you have several servers, a command that
changes something wants the whole address; without it, it prints the commands to choose
from and changes nothing. The context belongs to a Project directory and is not
used here.

For a series of commands in one terminal, set the address once:

```sh
export VSD_INSTALLATION=box/main/my-app/web
vsd revision list
vsd deploy --release 5
```

Everything about what the server has works this way. The directory of the Project is
needed for its files: `vsd release publish`, `vsd config`, `vsd installation create`, `vsd
project` and `vsd context`. A deploy from elsewhere needs `--release N` or
`--revision N`. It takes the config files the server has and does not see
what you edited in the directory; it says so.

[TAB](install.md#shell-completion) completes the addresses that this machine has seen, without
asking a server. `vsd status` learns all of them.

## How a deploy flows

```text
your machine                                  the server (runtime account)
------------                                  ----------------------------
project directory -- vsd release publish -->  Release R1 (sources, images built here)
.vsd/config/*/web/ -- vsd prepare --------->  Revision V1 = R1 + configuration of "web",
                                              Plan P1 (unit files, volumes created)
                      vsd check ----------->  Check of P1 (the Release's checks, offline)
                      vsd promote --------->  old version stopped, P1 started, readiness awaited
                      (vsd deploy = publish when needed + prepare + check + promote)
```

- **publish** sends the sources, never images; the server builds them.
- **prepare** (and `deploy`) makes the Revision: the installed one with the Release, the ports
  and the edited config files you give it. You keep those files in the working copy under
  `.vsd/config/` (never committed). `vsd config apply` is a deploy of the edited files alone.
- **The installation config** (ports and networks) lives on the server, in
  every Revision. `vsd installation edit` changes it and deploys the change.
- **prepare, check, promote** are three separate operations. A failed check
  stops everything before the running version is touched.

## What never changes, what does

- Releases and Revisions are immutable. A new configuration is a new
  Revision; new code is a new Release and then a new Revision. Old ones are
  removed explicitly (`rm`, `prune`), never by an update.
- An Installation changes only through operations, one at a time.
- Volumes belong to the Installation. They survive every update and rollback
  and are deleted only with `vsd installation remove`.
- vsd touches only what it created: units, containers, networks, volumes and
  images carry labels with the Store's and Installation's IDs.

## What runs where

| Where | What |
| --- | --- |
| your machine | `vsd`, the Project, Remote profiles in `~/.config/vsdeploy/remotes/` and your settings in `~/.config/vsdeploy/config.toml`, the working copy's context and configuration copies in `.vsd/`, operation tickets in `~/.local/state/vsdeploy/tickets/` |
| the server, as root (once) | `/usr/local/bin/vsd-server`, a sudo rule, linger for the runtime account |
| the server, runtime account | the Store in `~/.local/share/vsdeploy/stores/NAME/`, images, containers, volumes, Quadlet files in `~/.config/containers/systemd/`, the user journal |

There is no daemon. Each command opens an SSH session, `vsd-server` answers
it, and long operations run as a separate `vsd-server worker` process under
the runtime account's systemd user manager, so they finish even if your SSH
connection drops.

## Next

[Install](install.md) the client and prepare a server.
