# Day-to-day operations

The commands below act on the context's Target and Installation
([the context](concepts.md#the-context)); `-t REMOTE/STORE` and
`-i INSTALLATION` name another one for a single command. `status`, `logs`, `start`,
`stop` and `restart` also take the Installation directly: `vsd logs staging`.

## Where things stand

```sh
vsd status
```

```text
box/main/my-app/web  running
  version       Release 5 (1.0.1) · Revision #3, started 2 days ago
  address       127.0.0.1:8080
  not deployed  Release 6 (1.1.0)
  local files   app.env, edited and not installed
  send them     vsd config apply -i box/main/my-app/web
```

The first line is the answer: what runs, and what is wrong with it if something is. Then
come the version, its address, and what waits for a deploy. Here `app.env` was edited and
Release 6 published: `vsd config apply` sends the file alone, and `vsd deploy --release 6` both. A version that is
[prepared](deploying.md#the-prepared-version) and not installed has its own line, with its age, its check and the
commands for it. When all
is well there is nothing more. When it is not, the page has the reason and the command:

```text
box/main/my-app/web  not ready: api keeps failing
  version      Release 6 (1.1.0) · Revision #4
  api          exited with 1, restarted 2 times
               ModuleNotFoundError: No module named 'nosuch'
  address      127.0.0.1:8080
  go back      vsd rollback -i box/main/my-app/web
  reboot       nothing starts after a reboot until `vsd start -i box/main/my-app/web`
  local files  no edits
```

A file that was edited here and changed on the server since has a line of its own, with the
command that takes the server's text and keeps yours beside it. Without a connection the command
still names the local files, and exits 1. `-o wide` adds IDs and the server's version.

### Every server at once

Outside a Project directory, or with `--all`, the same command shows everything on every server you
have a [Remote profile](install.md) for:

```sh
vsd status                   # outside a Project directory
vsd status --all             # in one
vsd status --all -t box/main # one Store
```

```text
box  ssh admin@203.0.113.7 · vsd-server 0.10.0
└─ main  podman-quadlet 5.4.2 · 41 GiB free
   ├─ books
   │  └─ web         stopped       3 (1.0.0)  127.0.0.1:5000
   └─ zapis
      ├─ production  running       6 (1.3.1)  127.0.0.1:8080
      └─ staging     degraded 1/2  7 (1.4.0)  127.0.0.1:8081
lab  ssh root@lab.example.net:2222 · no answer in 5 s
└─ main
```

The first line of each branch is the server, the next one its Store. `--depth`, or `-d`,
says how far down to go, by name or by number:

```sh
vsd status -d server         # or -d1: only the servers, with a count of what is wrong
vsd status -d store          # or -d2: and their Stores
vsd status -d project        # or -d3: and the Projects
vsd status -d service        # or -d5: everything, with each service
```

After the state come the Release that runs and where its ports are published. To
look closer or act, write the path from the tree:

```sh
vsd status zapis/staging
vsd logs zapis/staging
vsd restart box/main/zapis/staging
```

With several servers a command that changes something needs the whole path. Without
it, it changes nothing and prints the commands to choose from
([the address](concepts.md#outside-a-project-directory)). With several servers
each has 5 seconds to connect and 15 more to answer. One that does not keeps its line, and the command exits 1. Servers whose SSH key
needs a passphrase must have it in `ssh-agent` here, because several servers are
asked at once.

## What runs now

```sh
vsd installation list                 # the Project's Installations on the Target
vsd installation show                 # the context's Installation
vsd installation show web -t prod/main
```

`installation show` prints:

```text
Installation web  4c71d2e8 on box/main
  active     Revision #3 · Release 5 (1.0.1)
  state      degraded 1/2: db failed
  wanted     started 2 hours ago
  latest     Revision #3
  autostart  yes
  created    3 days ago

SERVICE  STATE    HEALTH   RESTARTS  STARTED      PORTS
app      running  healthy  0         2 hours ago  127.0.0.1:8080->http
db       failed   -        3         2 hours ago  -
db: its last run exited with 1

RESOURCE  STORAGE  STATE
data      volume   created
```

| Line | Meaning |
| --- | --- |
| active | the active Revision and its Release |
| state | what runs, as the server observed it just now: `running`, `not ready` or `degraded 1/2` with what is wrong with which service, `stopped`, `failed`, `unknown` with why |
| wanted | what the last start, stop or promote asked for, and when |
| prepared | a Plan prepared and not yet promoted (only when there is one) |
| latest | the newest Revision; another than the active one was prepared, or did not start |
| active, `which did not become ready` | the last Promote started this version, but it did not get ready, or the Promote ended while it started; `attention` says why |
| attention | set after a Promote that did not finish: why, in which phase and which operation |
| autostart | whether it comes back after a reboot |
| network | only for an Installation last started by vsd 0.8.0: other Installations can reach its services by address until `vsd restart` |
| unknown | only when the backend did not answer everything: why some values are missing |
| services | observed now; a line under them for each service whose health check fails (with what the check printed) or whose last run ended badly (an exit code, out of memory, killed, timed out); `-o wide` adds whether each runs the active definition, its `on_change`, its memory, its tasks and its last exit |

`installation list` observes every Installation the same way: STATE is what
runs, WANTED what was asked; `wanted started` with `state degraded` or
`failed` means a service crashed. `-o json` gives the same as one document
(`.result.summary.active`, `.result.runtime.Observed.services`, each with
its `state`, `current` and `facts`: health, failing streak, newest check,
restarts, start time, last exit, memory, CPU time and tasks, each `null`
when the backend could not read it).

## Logs

```sh
vsd logs                                      # the newest 200 lines of every service
vsd logs -i web --service api --service worker --lines 1000
vsd logs --since 10m                          # or --since 2026-11-24T18:45:00Z
vsd logs --stderr --grep 'Traceback|ERROR'
vsd logs --failures --since 1h                # only what went wrong
vsd logs -v                                   # also every start, stop and restart
vsd logs -vv                                  # every journal line, as it is
```

On a terminal vsd takes the control sequences out of what the application printed, so a
line of a log cannot recolor or redraw your screen. Into a file or a pipe the text goes as
it is.

These are the application's logs; what vsd itself did is in [operation
logs](#operations-and-their-logs). Lines are `TIME SERVICE MESSAGE` (UTC), from
the runtime account's journal, at most 1 MiB (older lines are dropped and vsd
says so).

What a line can be:

| Shown | Comes from | With |
| --- | --- | --- |
| `api GET /health 200` | the application's stdout or stderr | always (`--stdout` or `--stderr` keeps one) |
| `worker systemd: Main process exited, code=exited, status=1/FAILURE` | systemd, about a failure: a failed exit, a kill, out of memory, a timeout | always, so a crash is never filtered out; `--failures` shows only these and failing health checks |
| `api podman: health unhealthy, failing streak 2` | a failing health check | always |
| `api podman: Error: … address already in use` | Podman, about a container it could not start | always |
| `api systemd: stopped`, `api podman: health starting` | a start, stop or restart, a health check starting | `-v` |
| `api podman: … container died …`, `api systemd: Consumed …` | everything else Podman and systemd write about the service, healthy checks included | `-vv` |

The server selects in the journal, so `--lines 50` means the 50 newest lines
that match, not 50 lines of which a few match. `--since` and `--until` take a
duration before now (`30s`, `10m`, `1h30m`) or a UTC time as vsd prints it.
`--grep` is a PCRE2 pattern on the message, case-insensitive unless it has an
upper case letter. A stream is where the program wrote, not how serious it
is: many programs (Python's `logging`, for one) write everything to stderr. `--stdout` and `--stderr` choose
the application's output, so they go with the default and `-v`, not with
`--failures` or `-vv`.

`--follow` (`-f`) prints the newest lines, then every new line, about once a
second, until Ctrl-C; it takes every filter but `--until`. When lines may be
missing in between (the journal was rotated, or more than 1 MiB arrived in a
second), it says so on standard error. A dropped SSH connection ends it; run
it again. The journal keeps an Installation's lines after it is removed,
until journald rotates them.

## Start, stop, restart

```sh
vsd stop           # every service, dependencies included; stays down after a reboot
vsd start          # the active version again, waits until ready
vsd restart        # stop and start every service, then wait until ready
```

`restart` keeps autostart on: if the host goes down in the middle, the
Installation comes back after the reboot.

## Confirmation

Before it changes anything, a command prints on standard error what it acts
on, and where each value came from that you did not write:

```text
stop of prod/main/my-app/web (Store: VSD_TARGET, Installation: context)
```

`(context)` is the current context, `(@7)` another entry of the journal, a
variable is named. When all of it came from one place, that is said once. Then:

| Command | Asks |
| --- | --- |
| `deploy`, `config apply`, `installation set`, `promote`, `rollback`, `start`, `stop`, `restart` (they change what runs) | when a value came from the context or the environment, and when it takes config files you edited; `deploy` also when it takes the code in the directory, and `promote` when it does not name the Plan |
| `release remove`, `revision remove`, `prepare --drop`, `installation remove` (they remove) | when a value came from the context or the environment; `installation remove` asks for the name whenever volumes go with it (on a protected Target for the whole address) |
| `release prune`, `revision prune` | always: they list what goes and what stays first; `--dry-run` only lists |
| `release publish`, `installation create`, `prepare`, `check`, `exec`, `run` | never, but `prepare` when it takes the code in the directory or config files you edited |
| any of them on a protected Target (`protected = true` in the Store's entry of the [Remote profile](install.md#5-create-a-store)) | always; a command of one Installation asks you to type its whole address, such as `prod/main/shop/web` |

`deploy` and `rollback` ask between Check and Promote, when the Plan says
what happens to each service and nothing runs differently yet. If you answer no:

- what runs stays as it is;
- after a `vsd deploy` that made no Revision the Plan stays prepared and checked, and `vsd promote` runs
  it later, with the `--restart` names you gave to `deploy`; vsd prints the whole
  command;
- a command that made a Revision itself (`rollback`, `installation set`, `config apply`,
  `deploy`) removes it again. Config files you edited stay edited here, and a Release that the deploy
  published stays on the server.

Ctrl-C at the question does the same as a no. Ctrl-C while Prepare or Check
runs leaves everything as it is, because the server is still working on it: vsd
prints the commands that wait for it and go on, and the one that drops the
Revision when the command made it.

Without a terminal such a command fails before its first step.

Your setting in `~/.config/vsdeploy/config.toml` changes the first two rows:

```toml
schema = 1
confirm = "context_used"   # the default, as the table says
# confirm = "all"          # both always ask
# confirm = "never"        # the first row never asks; a removal still asks
#                          # when its scope was not written
```

`--yes` answers in advance. Without a terminal a command never asks: where
it would, it fails with `not_confirmed` and needs `--yes`. A removing
command with `--yes` takes nothing from the context, so an unattended
removal names its scope (`-t`, `-i`) or takes it from the environment. The
question guards you against your own mistake; it is not an authorization.

## Operations and their logs

Every change is an operation with an ID, recorded on the server with its
outcome and a log of what it did (build output, check output, native
commands). If the connection is lost, the command ends
with an error; the operation goes on at the server, and vsd neither connects again
nor starts a further step. A waiting command displays the current work phase on
stderr once it takes two seconds. Ctrl-C prints the ticket to follow and ends
a `deploy`, a `rollback` or a prune at its current step; the operation itself
goes on. The [exit codes](recipes.md#scripts-and-ci)
apply to both the original wait and `operation show ID --wait`.

```sh
vsd operation list                    # the Project's operations, newest first, whoever started them
vsd operation list -i web --limit 50  # one Installation's history
vsd operation list --steps            # every operation of a deploy by itself
vsd operation show [OPERATION_ID] [--wait]
vsd operation cancel OPERATION_ID     # stops at its next step (a publish: before the next image)
vsd operation log [OPERATION_ID]      # its log
vsd operation log OPERATION_ID --follow   # print new lines until it ends
```

`operation show` of a Check lists its checks under `Checks`, as the deploy
showed them: passed, how it failed, or not run after the one that failed.
While the Check runs, the list has the checks that ended so far; once it
ends, every check. What a failed check printed comes with the error of the
command that waited for it, its last 20 lines; `operation log` has the
rest, up to the log's limit of 16 MiB.

```text
Checks
  ✓ config                         0.9s
  ✗ files  exited with 2           0.7s
  ○ token  not run
```

Without an ID, `show` and `log` take the context's last operation: the one
this working copy sent last. After a command with `--no-wait`, or a Ctrl-C,
`vsd operation show --wait` follows it to its outcome, and what it made (a
Release, a Revision) becomes the context's then.

Every one of them asks the server, so an operation started from CI or
another laptop is shown and cancelled the same way. `operation list` pages
with `--after ID` (standard error names the row, as for every list).

A row is one command, also of a deploy, rollback or prune, which are several
operations: which version it was about, how it ended, when it started and how
long it took. Its ID is that of the operation that says how it ended, so
`vsd operation log ID` of a failed deploy has the reason. `-o wide` adds
`SENT FROM`: `here` when this machine sent it, `elsewhere` otherwise:

```text
OPERATION  COMMAND          INSTALLATION  WHAT                        RESULT                     STARTED         TOOK
1fe76660   deploy           production    #6 → #7, Release 4 (1.3.0)  failed: api did not start  20s ago         12s
096d566e   deploy           staging       #3, Release 4 (1.3.0)       check failed               10 minutes ago  5s
5b1d0c37   release publish  -             Release 4 (1.3.0)           done                       12 minutes ago  41s

Only on this machine: tickets the server has no record of.
`vsd operation show ID` asks again; a refused one was never recorded.
OPERATION  KIND   TICKET        CREATED     ATTEMPTS
4c71d2e8   start  not received  1 hour ago  1
```

vsd keeps a local note of each operation this machine sends: a ticket, in
`~/.local/state/vsdeploy/tickets/`. It is written before the request goes
out, and it is the only operation state the client keeps. A ticket the
server has a record of is marked confirmed and not asked about again. One
the server has no record of is listed apart, for one of two reasons:

- the request was lost on the way; `operation show` asks again;
- with `--all`: it was refused before anything was recorded (a mistyped
  Revision, a busy Installation).

With the whole ID of an operation this machine sent, `operation show`, `log`
and `cancel` work in any directory: the ticket says where the operation is.
With a prefix, inside a Project they ask the server of its Target first and fall back to a ticket of
that Project and Store; outside a Project they find any ticket of this
machine. If you pass `-t` outside a Project, it must match the selected
ticket's Target. A ticket file that cannot be read (written by another version)
is named on standard error and skipped. `vsd operation list --local [--all]`
lists this machine's tickets of every Project.

## A shell or a one-off command

Two commands, for two kinds of work:

| | `vsd exec SERVICE COMMAND…` | `vsd run SERVICE COMMAND…` |
| --- | --- | --- |
| runs in | the container that serves right now | a new container of the active version, removed at the end |
| needs | the service running | an active version; the application may be stopped |
| input | a terminal, a pipe or a file | none |
| output | passed through, not kept | shown live and kept in the operation log |
| the connection is lost | the server ends the command | the command goes on |
| meanwhile | a deploy or a restart may end it | other changes of the Installation wait |
| the server records | who, where, when and the exit code, not the command | an operation, with the command and its output |
| good for | a shell, `psql`, a dump, a look at a file | a migration, a seed, a long import |

Both print on standard output only what the command prints and exit with its exit
code. Both have the service's user, files and limits, not those of an administrator.
Options of vsd go before the service; everything behind the command belongs to the command.
On a protected Target both ask, and a script needs `--yes`.

### In the running service: `vsd exec`

```sh
vsd exec app                                    # a shell (sh)
vsd exec db psql -U app app
vsd exec -i my-app/staging app python manage.py shell
vsd exec db pg_dump -U app app > dump.sql       # output to a file of this machine
vsd exec db psql -U app app < fix.sql           # and input from one
vsd exec app sh -c 'ls /data | wc -l'           # pipes and $VARIABLES of the container need its shell
vsd exec --history                              # who ran commands here, and when
```

There are no `-i` and `-t` as in Docker, where they ask for an input and a terminal: input always
passes, and a command gets a terminal when vsd has one on both sides. `-T` (`--no-tty`)
gives it none. In a `while read` loop add `--no-stdin`, or the command eats the lines of the loop.

- **The command never outlives you.** When vsd is interrupted or the connection breaks, the
  server ends the command inside the container; no forgotten `psql` keeps a lock. What a command leaves
  in the background ends with it as well. For work that must go on, use `vsd run`.
- **A restart or a deploy ends it** with its container. Then vsd says so and exits with 125.
- **What it changes outside a volume** is gone with the container.
- **An output that was cut is an error.** The exit code comes after the last byte, so exit 0 of a
  dump means that all of it arrived.

`--history` shows the login the server saw, the name the client gave itself (`FROM`, which nothing
verifies), the service and how each command ended; the newest 1000 of an Installation are kept. The words of a command are never recorded, because
they may hold a password.

### In a container of its own: `vsd run`

```sh
vsd run app ./manage.py migrate
vsd run --timeout 6h --no-wait app ./reindex    # prints the operation's ID and returns
vsd run db sh -c 'du -sh /var/lib/postgresql/data'
```

The container has what the service of the active version has: image, user, environment,
configuration files, volumes, networks and limits (but for the CPU limit). It publishes no port and no other service
finds it by name. The entry point of the image is not used: the command is
the program that runs.

- **The service is not touched.** If it runs, both use its volumes at once. Most databases do
  not survive that: run nothing that writes to the data directory of a running one.
- **It runs in the installed version**, not in the newest Release. vsd names that Release, and warns when a
  newer one is published: deploy it first if the command is a part of it.
- **It is an operation.** `vsd operation list` shows it, `vsd operation log ID` has what it printed, up
  to 16 MiB. A deploy, a restart or another `run` of the Installation is refused as busy until it ends.
- **Ctrl-C ends the wait, not the command.** `vsd operation cancel ID` ends the command.
- **It has a time limit**, one hour unless `--timeout` says otherwise (at most `168h`). At the limit
  the command is asked to end and is killed ten seconds later.
- **The command is recorded**, with its arguments: they are no place for a password. A configuration file is.
- **Its output is text.** Control characters become spaces. For a binary file use `vsd exec`. Output that
  cannot be written here (a full disk) does not end the command, but vsd exits with 125.

### Exit codes of both

The command's own, and besides:

| Code | Means |
| --- | --- |
| 124 | `run`: the command was ended at `--timeout` |
| 125 | vsd failed, or the command had no end of its own; standard error says why |
| 126, 127 | the program cannot be executed, or there is none of this name |
| 130 | `run`: Ctrl-C ended the wait |
| 141 | nobody read the output of `exec` any more, as in `vsd exec … \| head` |

### On the server, by hand

vsd has no command yet that stops one service or repairs a volume. The names below, `$RUN` among
them, are used by the steps further down. With an administrator login that has full sudo:

```sh
ssh admin@box
cd /tmp
RUN="sudo -u vsd env XDG_RUNTIME_DIR=/run/user/$(id -u vsd)"
$RUN podman ps --filter label=io.vsdeploy.service=db --format '{{.Names}} {{.Labels}}'
```

Containers are named `vsdeploy-STORE_ID-INSTALLATION_ID-0-SERVICE` and
labelled `io.vsdeploy.installation=INSTALLATION_ID` and
`io.vsdeploy.service=SERVICE` (`vsd installation show -o wide` shows the
Installation's whole ID). In direct mode, `ssh vsd@box` and run
`podman` without the prefix.

Do not change containers, units or volumes by hand: vsd treats what it
created as its own and refuses to continue when, for example, a volume is
missing. When somebody edited the unit file of a running service, or put a drop-in
beside it, a deploy that would keep this service is refused before it stops
anything, and the application goes on running. (A deploy that replaces the service
installs vsd's file with it.) `vsd restart` puts back what vsd installed, and the deploy works again. What you
wanted to change belongs in the manifest. Reading is fine.

## Backups

Backups of application data are [planned](../../ROADMAP.md#014) with managed state. Until then, there are two separate things to back up:

**Your data (volumes).** Use the application's own tool, for example a
nightly `pg_dump` through [`vsd exec`](#in-the-running-service-vsd-exec), run by cron on a machine that has a
Remote profile (with `--yes` for a protected Target):

```sh
FILE=/var/backups/app-$(date +%F).sql
vsd exec -i box/main/my-app/web db pg_dump -U app app > $FILE && gzip $FILE    # no .gz when the dump failed
```

[Put a database dump back](#put-a-database-dump-back) is the way back. A
database in a file, or a volume with uploads, is copied otherwise:
[SQLite and files](compose.md#move-the-data). A backup you have never restored is a hope: restore it now and then into a
scratch database, look at its tables and count the rows of one you know
(`visits` in the web-postgres example), then drop it:

```sh
gunzip -c app-2026-11-24.sql.gz | vsd exec db \
  sh -c 'createdb -U app restore_check && psql -q -U app restore_check'
vsd exec db psql -U app restore_check -c '\dt+'   # tables and their sizes
vsd exec db psql -U app restore_check -c 'SELECT count(*) FROM visits'
vsd exec db dropdb -U app restore_check
```

**vsd's own state** (Releases' sources, configuration, the journal of
operations) lives only on the server. Back it up with the server binary; the
sudo rule already allows it:

```sh
ssh admin@box sudo -n -u vsd /usr/local/bin/vsd-server store backup main /srv/vsd/store-main.tar
```

To put it back, copy the archive to the new host, give it to the runtime account there, and run:

```sh
ssh admin@new-box sudo -n -u vsd /usr/local/bin/vsd-server store restore main /srv/vsd/store-main.tar
```

A backup may run at any time, also during a deploy. The command reads the
finished archive back before it reports success. FILE must be an absolute path.

The archive holds the configuration, so keep it private. It does not hold
images (a new publish rebuilds them) or volumes. Restore refuses an existing
name and keeps the Store's ID, so Remote profiles stay valid.

A restore is for another host, or for the same host after the original Store
is gone. Restore refuses to put a copy next to the original under the same runtime
account, also under another name: both would keep the same IDs and control the
same running services, so a `stop` through one would stop the services of the
other. To rehearse a restore, use a separate host or VM.

### Put a database dump back

The database must run and nothing else may use it, or the application creates
its own tables first and the dump lands on top of them: rows twice, or errors
in the middle. `vsd stop` stops the database too, so stop the other services
[on the server](#on-the-server-by-hand), here with `UNIT` for
`vsdeploy-STORE_ID-INSTALLATION_ID-0`, the service `api` and the database `app`
of the web-postgres example. The old content of the database is dropped, so
save it first if you may still want it.

```sh
$RUN systemctl --user stop UNIT-api.service     # on the server: every service but the database
```

The rest runs on your machine, where DUMP is:

```sh
gunzip -c DUMP | tail -n 9 | grep 'dump complete'    # prints nothing: DUMP is cut off, stop here
vsd exec -i NAME db dropdb -U app app      # refuses while something is connected
vsd exec -i NAME db createdb -U app app
gunzip -c DUMP | vsd exec -i NAME db \
  psql -q -U app -v ON_ERROR_STOP=1 --single-transaction app
```

The first line matters: a file that was cut off would go in as far as it reaches.
An error inside the dump leaves the new database empty. Keep DUMP until you have
looked at the data. Then start the application again:

```sh
vsd start -i NAME
```

### Move to a new host

The restored Store knows Releases and volumes the new host does not have. Bring
them back in this order:

1. `vsd server install`, then `store restore` as above.
2. `vsd release publish`: it builds the images again and makes a new Release.
3. For each Installation `vsd config pull -i NAME`: on a new workstation the configuration
   comes from the Store.
4. [Make each volume again](#make-a-volume-again). A volume for a database stays
   empty; files go in now.
5. `vsd deploy -i NAME --release N` with the Release of step 2. The database starts empty and the application makes its
   first tables in it. That the earlier version never ran on this host is no
   obstacle.
6. [Put the dump of each database back](#put-a-database-dump-back), which
   replaces those tables. Count the rows of a table you know, then point the
   domain at the new host.

### Make a volume again

vsd never makes a missing volume anew, because an empty one looks like lost
data. `vsd start -i NAME` refuses and names the volume that is missing:
`vsdeploy-STORE-INSTALLATION-RESOURCE`, three whole IDs, which are also its
labels:

```sh
$RUN podman volume create --label io.vsdeploy.store=STORE \
  --label io.vsdeploy.installation=INSTALLATION \
  --label io.vsdeploy.resource=RESOURCE \
  vsdeploy-STORE-INSTALLATION-RESOURCE
```

A volume with files gets them from an archive that `podman volume export`
made: `$RUN podman volume import vsdeploy-STORE-INSTALLATION-RESOURCE data.tar`.
Repeat until `vsd start` names no other volume: then it fails for another reason,
or the earlier version runs already.

## Disk

Images are built and kept on the server. What takes space and how to free it:

| What | How to free it |
| --- | --- |
| Releases no Revision uses | `vsd release prune --keep 3` (keeps the newest three of them) or `vsd release rm RELEASE_ID` |
| Releases a Revision uses (`IN USE` in `release list`) | remove the old Revisions first: `vsd revision prune --keep 5`, then `release prune` ([clean up](update-and-rollback.md#clean-up-old-versions)) |
| configuration files of removed Revisions | removed with the Revision, from the Store and from the service's mounted copies |
| volumes | removed with their Installation |
| build working containers left by a build a reboot cut off | removed when the next command connects to the server, before the publish is shown as interrupted |

Publication refuses when the Store's file system has less than 2 GiB free.

`vsd status --all` shows the free space of every Store and says when it is too little to publish.

**Never run** these as the runtime account. Quadlet removes stopped containers,
so everything a stopped Installation or an earlier Release needs counts as unused:

- `podman volume prune` and `podman system prune --volumes` delete the volumes of
  every stopped Installation.
- `podman image prune -a` and `podman system prune -a` delete the images a
  rollback or a start needs, and no publish brings an image back to its Release.

`podman image prune` without `-a` leaves the images of vsd, which have a name
(`localhost/vsdeploy/STORE_ID`). An image vsd 0.9.0 or older built gets its name
at the next `vsd release publish`; until then do not run this one either.

### When the disk is full

What runs goes on, but most vsd commands to that Store are refused, also
`release prune`: `Store main cannot be opened: the file system it is on is full`.
The Store is not lost, so make no new one.

1. Remove something else on that file system first: old logs, downloads, a package cache.
   A few MiB are enough for vsd to work again.
2. Free the rest with vsd: `vsd release prune --keep 3`.
3. If a deploy was cut off, `vsd status` says what runs and what to do next.

## Remove an Installation

```sh
vsd installation remove web                    # asks for the name when there are volumes
vsd installation remove web -t box/main --yes  # in scripts: the scope is written
```

Removes units, containers, the network, volumes, configuration and Revisions;
a small record stays so its operations remain readable. Afterwards its
Releases can be removed. An interrupted removal is finished by running it
again.

## Host notes

- Builds run on the server with the manifest's build limits: plan CPU and
  memory for them next to the running services.
- Rootless Podman cannot bind ports below 1024 without
  `net.ipv4.ip_unprivileged_port_start`; use a reverse proxy
  ([recipes](recipes.md#a-domain-with-tls)).
- vsd needs linger for the runtime account and a persistent journal; it tells
  you when either is missing.
- Upgrading vsd: [install](install.md#upgrading-vsd-later).
