# Configuration and secrets

What differs between Installations comes in two parts:

- **The application's config files**, which the manifest declares under
  `[configs]`. They hold passwords and options of your program. You edit them
  locally, and `vsd config apply` sends what you edited.
- **The installation config**: on which port of the server each port is
  published, and which network of the server each network of the Project is.
  The server keeps it; `vsd installation edit` changes it.

Every change of either is a new Revision, and a Revision has both. So a
rollback brings back the ports and networks of the earlier Revision too.

## The config files

For each Installation, the working copy keeps:

```text
.vsd/config/box/main/web/        one file per config, mode 0600
.vsd/config/box/main/web.toml    which installed file each of them was last compared with
```

The directory is named after the Installation (`web` here), under its
Target.

`.vsd/` is never committed, even when you run `git init` later. It holds its
own `.gitignore` that ignores everything in it, and in a Git work tree vsd
also adds it to `.git/info/exclude`. vsd refuses to write into it while
another rule re-includes its files. Each colleague and each clone has its own files.

**An edit is a file that differs from the installed one.** Nothing else about the files has to
be kept in mind: a file without an edit is brought to what is installed by the next command that
needs it, and that command names it (`Updated here to what web has installed: app.env`).

| Command | What it does |
| --- | --- |
| `vsd config edit [CONFIG]` | opens one file in `$VISUAL`, else `$EDITOR`, else `vi` (`code --wait` works). CONFIG may be left out when there is one. A file that is not here yet starts from the installed one, or from the example in the directory's code. Afterwards it says how to send the edit; `--apply` sends it at once. |
| `vsd config apply` | makes a new Revision of the installed one with your edited files, checks it, shows [what changes](../contracts/cli-output.md#the-plan-table), asks and switches. The code, the ports and the networks stay the installed ones. `--no-deploy` only prepares it. |
| `vsd config pull [CONFIG]` | takes the installed files: all, or one. `--revision N` takes those of another Revision, `--example` the examples of the directory's code (`--release N` of a Release). |

They act on the context's Installation; `-i NAME` names another one.

- `vsd deploy` and `vsd prepare` take your edits along too, with another Release or other ports.
  Where nobody is asked, as in a script, they stop and name the edited files:
  `--with-edits` takes them along, `--allow-unpushed` leaves them here.
- A "no" at the question leaves your edits as they are and switches to nothing: the Revision made for
  it is removed again. A volume that its Prepare created stays ([Prepare](deploying.md#prepare)).
- `config pull` never replaces an edit without a question. What the file was is kept beside the
  others, in `.vsd/config/box/main/web.before/`. In a script, `--discard-local` says yes.
- A file the Release does not declare stays here, and the command says so. A required config that
  is missing starts from its example when a person is asked, and refuses the new Revision
  otherwise. An example that `[prepare]` makes is not in the directory: `vsd release publish`, then
  `vsd config pull --example --release @` brings it. A network that nobody has
  answered yet refuses the new Revision as well; `--network` on `deploy` answers it.
- An optional config you delete here is an edit as well: the next Revision does not have it.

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
asks before it deploys it. If you say no, or another Installation has the port, nothing is left. If
the check fails, for example because another program holds the port, the change stays
[prepared](deploying.md#the-prepared-version). `--no-deploy` only prepares the change:
`vsd check` and `vsd promote` go on with it. Before the first deploy the values wait for it.
A stopped application is started by the change, so without a terminal the command refuses and
gives both ways: `--no-deploy`, or `vsd start` first.

`set` changes the values you name and leaves the others. Its options also work
on `installation create`, `deploy` and `prepare`:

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
  uses (`127.0.0.1:8080 is already published by Installation …`) or keeps for its
  [prepared version](deploying.md#the-prepared-version); `0.0.0.0`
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

A new or edited file that still has the `CHANGEME` of an example is refused, with the line, unless the
command has `--allow-changeme`; after `config edit --apply` that is `vsd config apply --allow-changeme` ([more](deploying.md#config-files-from-examples-and-changeme)).

Use a file mounted as a config (`configs = { "db-password" = "/config/db-password" }`)
rather than environment variables when the program can read a file:
environment variables show up in `podman inspect` and in child processes.

## Working in a team

Revisions of an Installation are numbered #1, #2, … in the order they were made. A new one is
always made over the installed one, so a change of yours never undoes a colleague's:

- a file only they changed: your directory follows at your next command, which names it;
- a file only you edited: it goes with your next `config apply` or `deploy`;
- a file both changed: the command stops, because neither text has the other's change.

```text
Error [changed_on_server]: app.env was edited here, and changed on web on box/main since
  try        vsd config pull app.env -t box/main -i web --discard-local, which takes the server's and keeps yours beside it, then vsd config edit app.env
```

A version a colleague only prepared does not count: what you compare with is what is installed.
A version switched to while you looked at the table refuses yours, and running the command
again compares anew.

Removing a Revision on the server never touches the files here. Before the first deploy, the
files of the only Revision are yours alone once it is removed: they stay, as edits.

Share configuration between colleagues the way you share other secrets (a
password manager, a private repository): vsd keeps one copy per working copy.

## What a change restarts

When a new Revision is switched to:

- a service that mounts a changed config (or reads a changed env file) is
  replaced, the services that depend on it restart, and every other service
  keeps running ([deploying](deploying.md#which-services-a-deploy-replaces));
- if one of them has `on_change = "confirm"`, Prepare refuses until you
  deploy with `--restart SERVICE`.

So keep the files a database reads separate from the files only the
application reads: changing an API key then never touches the database
([web-postgres](../../examples/web-postgres/deploy/project.toml) has
`db-password` and `app.env` for this reason).
