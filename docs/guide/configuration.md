# Configuration and secrets

Everything that differs between Installations, or must stay out of the
published sources, is configuration: files the manifest declares under
`[configs]`, and settings (the published ports and the shared networks). You
edit them locally and send the whole set with `vsd config push`; the server stores it as a new
Revision.

## The local copy

For each Installation, the working copy keeps:

```text
.vsd/config/box/main/web/                one file per config, mode 0600
.vsd/config/box/main/web.toml            which Release the files are for and which Revision they started from
.vsd/config/box/main/web.settings.toml   published ports and shared networks
```

The directory is named after the Installation (`web` here), under its
Target.

`.vsd/` is never committed, even when you run `git init` later. It holds its
own `.gitignore` that ignores everything in it, and in a Git work tree vsd
also adds it to `.git/info/exclude`. vsd refuses to write into it while
another rule re-includes its files. Each working copy (each colleague, each clone) has its own
copy.

| Command | What it does |
| --- | --- |
| `vsd config init` | writes the Release's example for every config that is missing; never replaces a file. A new copy is for the context's Release, else the Project's newest; an existing copy keeps its own, and `--release N` moves it to another Release. Examples go only into a copy of their own Release, also when a pull moves the copy meanwhile. |
| `vsd config edit [NAME]` | opens one config in `$VISUAL`, else `$EDITOR`, else `vi` (`code --wait` works). NAME may be left out when the Release declares one config. Afterwards it says whether the file differs from the last pushed Revision. `--push` pushes right after, unless a `config pull` or another choice of Release changed the copy while the editor was open. |
| `vsd config edit --settings` | opens the settings file instead. |
| `vsd config push` | sends every file and the settings as a new Revision for the copy's Release and records it as the copy's base. `--release N` sends them for another Release; the copy then follows it. `--no-wait` returns once the server accepted the push; the copy stands on the new Revision when a later command learns the outcome. |
| `vsd config pull` | replaces the copy with the newest Revision's files (`--revision N` for another). Refuses while you have unpushed changes, unless `--discard-local`. |

They act on the context's Installation; `-i NAME` names another one. The
copy records the Release its files are for: a push sends that Release, and
a `vsd release publish` moves the copy of the context's Installation to the
new Release ([update the code](update-and-rollback.md#update-the-code)).

A push is refused when a required config is missing, when a file is not
declared by the Release, when a port name is not declared, or when a network
of the settings does not exist.

## Published ports

The manifest names container ports (`ports = { http = 8080 }` on service
`api`). Each Installation decides where they appear on the host:

```toml
# web.settings.toml
[ports.api]
http = 8080                    # 127.0.0.1:8080
# http = "0.0.0.0:8080"        # every address of the host
# http = "10.0.0.5:8080"       # one address
```

- Without a binding a port is reachable only inside the Installation.
- The default address is `127.0.0.1`: put a reverse proxy in front for the
  outside world ([recipes](recipes.md#a-domain-with-tls)).
- Prepare refuses a host port that another Installation of the Store already
  uses (`127.0.0.1:8080 is already published by Installation …`); `0.0.0.0`
  takes the port of every IPv4 address, `[::]` of every address. A new port
  that something else on the host uses is refused by Promote before the running
  version stops.
- Prepare shows the published addresses, and which of them are open to other
  hosts. Before the Promote, `deploy` shows the ports that change.
- Ports below 1024 need a host setting (`net.ipv4.ip_unprivileged_port_start`)
  because Podman runs rootless; a reverse proxy on 80/443 is the usual way.

## Shared networks

An Installation is closed: other Installations reach neither its names nor its
addresses. To let services of different Installations talk to each other,
make a network in the Store and join the services to it, as with an external
network in Compose:

```sh
vsd network create edge
```

```toml
# web.settings.toml
[networks.api]
edge = ["shop"]                # the others on edge open http://shop:8080
```

Then `vsd config push` and `vsd deploy`. The deploy says what changes:
`api joins edge as shop (with cloudflared of tunnel/main)`.

- The table is named after the service. Each line in it is a network and the
  names the service has there. `edge = []` joins without a name, for a
  service that only calls others.
- Others use the **container's** port (`8080`), not a host port. Nothing has to
  be published. The program must listen on `0.0.0.0`, not on `127.0.0.1`.
- The service stays in its own Installation's network, so it still reaches
  its database by name, and the internet unless it has
  [`internet = false`](projects.md#a-service-without-internet). The database does not join, and
  nobody on `edge` reaches it.
- **Services on one network reach every port of each other**, not only the
  declared ones. If two applications should not see each other, give each its
  own network and join the tunnel or the proxy to both.
- Name a service after its application (`shop`), not after its role (`web`,
  `db`). A name must mean one service for everyone who sees it, so Prepare
  refuses one that another service on the network has, and one that a member
  already uses for a service of its own Installation.
- Joining and leaving restarts only the service whose settings changed. The
  others on the network keep running and find it by name after every deploy.
- The attachment is part of the Revision. A rollback to a Revision from before
  it takes the service off the network; the deploy says `api leaves edge
  (shop)`.

| Command | What it does |
| --- | --- |
| `vsd network create NAME` | makes a network in the Store; the name cannot be changed later |
| `vsd network ls` | the Store's networks |
| `vsd network show NAME` | which services are on it, of which Installation, under which names |
| `vsd network rm NAME` | removes it; refused while a service is on it, also a stopped one |

They act on a Target and work outside a Project with `-t box/main`. Removing an
Installation leaves the network and its other members as they are.

If an application makes little sense without a shared network, say so in the
manifest with [`expects_network = true`](projects.md#processes-services): vsd then reminds
whoever forgets the settings.

[One tunnel for several applications](recipes.md#one-tunnel-for-several-applications)
is a complete example.

## Secrets

A secret store is [planned](../../ROADMAP.md#smaller-features); until then, secrets are config files. What vsd does for them:

- locally: mode 0600 under `.vsd/`, excluded from Git;
- in transit: inside the SSH session;
- on the server: stored privately by the runtime account, written into the
  Installation's directory and mounted read-only into the services that list
  them; mounted file names are keyed digests, so a Plan shown later never
  reveals a short secret by its hash;
- reading a Revision's files back (`config pull`) is a private read;
- the published sources never contain them; the private-file rules stop an
  accidental `password = "…"` in a selected file
  ([projects](projects.md#what-gets-published-sources)).

What it does not do: encrypt files at rest, share them between colleagues, or
rotate them. Server backups made with `vsd-server store backup` contain the
configuration, so keep backup files as private as the secrets.

Use a file mounted as a config (`configs = { "db-password" = "/config/db-password" }`)
rather than environment variables when the program can read a file:
environment variables show up in `podman inspect` and in child processes.

## Working in a team

Revisions of an Installation are numbered #1, #2, … in the order they were
pushed. Every push names the number its copy is based on: the newest number
when you last pulled or pushed. If a colleague pushed in between, your push is
refused:

```text
this configuration started from Revision #4, but Revision #5 of the Installation was pushed since; pull it first, or push with --allow-stale to keep these files
```

Removing Revisions (`revision rm`, `revision prune`, also after a rollback)
never makes your copy stale: numbers are not reused.

Then:

```sh
cp -r .vsd/config/box/main/web /tmp/mine   # keep your edits
cp .vsd/config/box/main/web.settings.toml /tmp/mine.settings.toml   # and your settings
vsd config pull --discard-local            # take the newest Revision
# re-apply your change, then
vsd config push
```

`--allow-stale` on push sends your files as a new Revision instead; their
Revision is not lost and can be pulled or deployed later.

Removing a Revision on the server never touches a local copy: its files and
unpushed edits stay as they are.

Share configuration between colleagues the way you share other secrets (a
password manager, a private repository): vsd keeps one copy per working copy.

## What a change restarts

A new Revision changes nothing until it is deployed. On `vsd deploy`:

- a service that mounts a changed config (or reads a changed env file) is
  replaced, the services that depend on it restart, and every other service
  keeps running ([deploying](deploying.md#which-services-a-deploy-replaces));
- if one of them has `on_change = "confirm"`, Prepare refuses until you
  deploy with `--restart SERVICE`.

So keep the files a database reads separate from the files only the
application reads: changing an API key then never touches the database
([web-postgres](../../examples/web-postgres/deploy/project.toml) has
`db-password` and `app.env` for this reason).
