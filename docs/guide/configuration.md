# Configuration and secrets

What differs between Installations comes in two parts:

- **The application's config files**, which the manifest declares under
  `[configs]`. They hold passwords and options of your program. You edit them
  locally and send the whole set with `vsd config push`.
- **The installation config**: on which port of the server each port is
  published, and which network of the server each network of the Project is.
  The server keeps it; `vsd installation edit` changes it.

Every change of either is a new Revision, and a Revision has both. So a
rollback brings back the ports and networks of the earlier Revision too.

## The config files

For each Installation, the working copy keeps:

```text
.vsd/config/box/main/web/        one file per config, mode 0600
.vsd/config/box/main/web.toml    which Release the files are for and which Revision they started from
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
| `vsd config push` | sends every file as a new Revision, with the ports and networks the server has, for the copy's Release and records it as the copy's base. `--release N` sends them for another Release; the copy then follows it. `--no-wait` returns once the server accepted the push; the copy stands on the new Revision when a later command learns the outcome. |
| `vsd config pull` | replaces the copy with the installed Revision's files, or the newest one's before the first deploy (`--revision N` for another). Refuses while you have unpushed changes, unless `--discard-local`. On a new computer or in a new clone run it first: `config edit` in a directory without a copy opens the examples of the Release, not the files that run. |

They act on the context's Installation; `-i NAME` names another one. The
copy records the Release its files are for: a push sends that Release, and
a `vsd release publish` moves the copy of the context's Installation to the
new Release ([update the code](update-and-rollback.md#update-the-code)).

A push is refused when a required config is missing, when a file is not
declared by the Release, or when the Release needs a network nobody has
answered yet; `--network` on the push answers it.

## The installation config

The manifest says what the application needs: a port with a name, a network
with a name. The installation config says what that is on this server.

```sh
vsd installation create web      # asks for each port and each network
vsd installation edit            # all values in your editor
vsd installation set --port api.http=8081
vsd installation show            # the line `config` has the values
```

`edit` opens a text with every port and network of the Release, so there is
nothing to look up:

```toml
[ports.api]
http = 8080  # port 8080 of the container

[networks]
edge = "proxy"  # api as shop
```

Another name on the network, for example for a staging Installation beside
production, is a table of its own: `[aliases.api]` with `edge = ["shop-staging"]`.

Save it, and vsd makes a Revision with the same Release and the same config
files, shows [what changes](../contracts/cli-output.md#the-plan-table) and
asks before it deploys it. If you say no, or the server refuses the change (a
port that is taken), the Revision is removed again. While
the Installation is stopped or was never deployed, the change waits for the
next deploy. `--no-deploy` makes it wait too.

`set` changes the values you name and leaves the others. Its options also work
on `installation create`, `config push` and `deploy`:

| Option | What it says |
| --- | --- |
| `--port api.http=8080` | publish the port; `=false` closes it |
| `--network edge=proxy` | the Project's network `edge` is the server's network `proxy`; `=false` stays out of it |
| `--alias api.edge=shop,cart` | the names of `api` on `edge` in this Installation; `=false` goes back to the ones of the manifest |

A line you delete in the editor changes nothing. Closing a port takes
`false`, so nothing closes by mistake.

### Keep it in Git

The server has the values, so a file is optional. If you want them reviewed
or want to start new servers from them, put a file into the Project:

```sh
vsd installation export          # writes deploy/installations/web.toml
```

- `vsd installation create web` reads that file by itself and starts with its
  values.
- After that vsd reads it only when you name it:
  `vsd deploy --settings deploy/installations/web.toml`.
- It is not part of a Release, so changing it does not change your code's
  version.

`vsd deploy --settings` sends only what is new in the file. If somebody
changed the same value on the server in the meantime, it stops and names both
values. Then either `vsd installation export` takes the server's value into
the file, or `--overwrite` sends the file's. A plain `vsd deploy` says when
the file and the server differ.

- A line you delete from the file changes nothing on the server. Write `false` to
  close a port or leave a network.
- A name the Release does not have stops the command before anything changes.
  `vsd project check` finds it without a server.
- After you renamed a service or a port, write the new name with its value; add the
  old name with `false` if the server still has it, as after a rollback.
- Of two files from Git, the newer commit counts, so the clone needs its history
  (`fetch-depth: 0` of actions/checkout).

A CI job sends the file with the Release, in one command
([the whole job](recipes.md#scripts-and-ci)).

vsd also keeps a copy of the server's values in
`.vsd/installations/box/main/web.toml` after each change. It never reads that
file. It is for the day the server is lost: `vsd installation create web
--settings FILE` on a new one starts with them.

## Published ports

The manifest names container ports (`ports = { http = 8080 }` on service
`api`). The installation config decides where they appear on the server:

```sh
vsd installation set --port api.http=8080            # 127.0.0.1:8080
vsd installation set --port api.http=0.0.0.0:8080    # every address of the server
vsd installation set --port api.http=10.0.0.5:8080   # one address
```

- A closed port is reachable only inside the Installation.
- The default address is `127.0.0.1`: put a reverse proxy in front for the
  outside world ([recipes](recipes.md#a-domain-with-tls)).
- vsd refuses a host port that another Installation of the Store already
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
addresses. To let services of different Installations talk to each other, make
a network on the server and connect them to it, as with an external network in
Compose.

The manifest names the network the service needs, and what the others call the
service there:

```toml
[services.api]
networks = { edge = ["shop"] }   # the others on edge open http://shop:8080
```

`networks = ["edge"]` is for a service that only calls others. The name `edge`
is the Project's own; each Installation says which network of the server it is:

```sh
vsd network create proxy
vsd installation create web --network edge=proxy
```

vsd asks for it when you leave the option out. An Installation that does not
answer cannot be deployed, so no service starts without a network it needs.
The deploy lists the network with its other changes: `Network proxy (api)
joined as shop`.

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
- Two Installations of one Project, such as staging and production, have the
  same name for the service. Give each its own network, or another name with
  `--alias api.edge=shop-staging`.
- Joining and leaving restarts only the service it is about. The others on the
  network keep running and find it by name after every deploy.
- The network is part of the Revision. A rollback to a Revision from before it
  takes the service off the network; the table before the question says so.

| Command | What it does |
| --- | --- |
| `vsd network create NAME` | makes a network in the Store; the name cannot be changed later |
| `vsd network ls` | the Store's networks |
| `vsd network show NAME` | which services are on it, of which Installation, under which names |
| `vsd network rm NAME` | removes it; refused while a service is on it, also a stopped one |

They act on a Target and work outside a Project with `-t box/main`. Removing an
Installation leaves the network and its other members as they are.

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

A push that still has the `CHANGEME` of an example names the file and the line, and sends the
files as they are.

Use a file mounted as a config (`configs = { "db-password" = "/config/db-password" }`)
rather than environment variables when the program can read a file:
environment variables show up in `podman inspect` and in child processes.

## Working in a team

Revisions of an Installation are numbered #1, #2, … in the order they were
pushed. Every push names the number its copy is based on: the one that was
installed when you pulled, or the one you pushed last. If a colleague pushed and deployed in between, your
push is refused. A push they did not deploy does not count, and yours does not take
its files along; only before the first deploy, while nothing is installed, the newest push
counts. A change of the ports or networks, or a copy of an earlier Revision
with the same files, does not count: your files are still the newest. Neither does a
way to another Release and back that changed no file.

```text
these files started from Revision #4, but the Installation has Revision #5 now; pull it first, or push with --allow-stale to keep these files
```

Removing Revisions (`revision rm`, `revision prune`, also after a rollback)
never makes your copy stale: numbers are not reused.

Then:

```sh
cp -r .vsd/config/box/main/web /tmp/mine   # keep your edits
vsd config pull --discard-local            # take what is installed
# re-apply your change, then
vsd config push
```

`--allow-stale` on push sends your files as a new Revision instead; their
Revision is not lost and can be pulled or deployed later. Only one that was prepared and never
started goes when yours is prepared: pull it first if you need its files.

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
