# Update and roll back

| You changed | Steps |
| --- | --- |
| configuration only | `config edit` → `config apply` |
| code, Containerfile or manifest | `deploy` |
| code and configuration together | `config edit` → `deploy` |
| the image of a database (`on_change = "confirm"`) | as code, then `deploy --restart db` |
| your mind | roll back to an earlier Revision |

## Update the configuration

```sh
vsd config edit app.env
vsd config apply
```

A new Revision of the installed Release, whatever was published since. Only the services that use the changed
file are replaced, and the services that depend on them restart
([which services a deploy replaces](deploying.md#which-services-a-deploy-replaces)).
If the check refuses the new configuration, nothing is replaced, and your edit is still here.

## Update the code

```sh
vsd deploy
```

This takes the code in the directory with the config files you edited, builds the changed images on the
server and shows what changes before it asks ([how a deploy works](deploying.md)):

```text
Takes the code here: a new Release, main 3f2a1bc4
  ✓ release publish   Release 6 (1.1.0)       12.4s
```

To build first and deploy later, or to deploy on another Installation what you tested on this
one ([staging and production](recipes.md#staging-and-production)), do it in two steps:

```sh
vsd release publish        # builds the changed images on the server; changes nothing that runs
vsd deploy --release @     # the Release just published
```

`@` is [the last one of the context](concepts.md#the-context); a number from
`vsd release list` works too, and `release publish` ends with the line that has it:

```text
Next: vsd deploy --release 6
```

That command takes the Installation from the context, so it asks before it changes anything. With
`VSD_TARGET` or `VSD_INSTALLATION` set the line has the whole address.

If the new Release declares a config you do not have, `vsd config edit NEW_CONFIG` starts it from
its example. If the new Release drops a config, its file stays here and is not sent.

The application migrates its own data when it starts (see
[web-postgres](../../examples/web-postgres/app.py)). Make migrations additive
when you can (add columns and tables, drop them a Release later): then the
previous Release still runs on the migrated data, and a rollback is safe.

What runs now and what ran before: `vsd revision list -i production`.

## Update a database image

A Release that names the same database image as the one before shares that
image on the server, so the database keeps running through the update.
To change it on purpose, put the new digest into its `image =` line, then:

```sh
vsd deploy --restart db
```

A newer base image of a service you build with `pull = "refresh"` changes no
code, so `deploy` finds the Release it has. Publish a new one to pull it:

```sh
vsd release publish
vsd deploy --release @ --restart db
```

Without `--restart db`, Prepare refuses because the service has `on_change =
"confirm"`. The database restarts once, and so do the services that depend on
it. Back up its data first ([operations](operations.md#backups)). For a
major version (Postgres 17 → 18) follow the database's own upgrade procedure:
a new major version usually cannot open the old data directory.

## Roll back

Going back means running an earlier Revision again. Revisions are immutable,
so the one you deployed yesterday still exists, with its Release and its
configuration, unless someone removed it (`revision rm`, `revision prune`).

```sh
vsd rollback
```

goes back to the Revision that ran before the one that runs now, as a whole:
its code, its config files, its ports and its networks. To choose
another one:

```sh
vsd revision list
vsd rollback 4
```

A second `vsd rollback` goes forward again: the Revision that ran before is then
the one you just left. To go further back, name the number.

The list comes newest first. Each row has the Revision's number, its Release,
what it changed against the Revision before it, and whether it is `active`
(runs now), `prepared`, `ran before`, what went wrong when it was
deployed last (`did not start`), which is no version to go back to, or `never ran` when nobody switched to it. `vsd revision show 4` prints one entry.

A rollback does not move the Installation back in its history. It creates a
new Revision that is a **copy** of the one you chose (the same Release,
config files, ports and networks; nothing is uploaded) and deploys the copy:
Prepare, Check and Promote run as for any deploy. `revision list` shows the
copy as `copy of #4`. So after a rollback:

- what runs is the newest Revision, and the next change is made over it;
- the history says what happened: #5 was deployed, then #6, a copy of #4;
- the Release of the copy is the Installation's new baseline once it is
  ready ([downgrades](deploying.md#downgrades)): later deploys of that
  Release or a newer one need no flag. A rollback that fails its readiness
  leaves the baseline as it was.

Before the Promote, vsd shows what changes against what runs now, and which
services go down ([the plan table](../contracts/cli-output.md#the-plan-table)).
Read the `Release` row: `same code` means that this rollback does not take
back a fault in the code, because only a port, a network or a file changed
since. The line under the table then names the command for the code before it:

```text
  Same code as now. For the code before it: vsd rollback 3 -t box/main -i web
```

If you say no to the question, what runs keeps running and the copy is removed again. If its
check fails or the server refuses the Promote, what runs keeps running too, and the copy waits as the
[prepared version](deploying.md#the-prepared-version).

The code you went back from does not come back by accident, although it is still in your directory. The
table of the next `vsd deploy` warns `A rollback went back from this code`; where nobody is asked the
deploy is refused. Fix the code and deploy again; `--allow-rolled-back` runs the code
you left on purpose. The server remembers the ports and networks that only the newer
Release has, so the fix does not ask for them again. A port that both Releases have
stays as the rollback set it.

The check guards the old version too, and the services that differ are
stopped and started in their earlier form. Volumes are untouched: the old code
runs on today's data. If the newer Release migrated the data in a way the old
code cannot read, restore the data first or fix forward instead. The same goes
for a password you changed in the database: the old password file comes back,
the database keeps the new password. Go back with [the old code and today's
files](#roll-back-the-code-and-keep-the-configuration) then.

**After a rollback** the files here go back too: they are the ones that run now, and the command
names them. The files of the Revision you left are still on the server
(`vsd config pull --revision N`). So a setting is changed as always, with `config edit` and
`config apply`, and the code stays the one you went back to.

A file you had edited is kept instead, and the command says so:

```text
Edited here and not installed: app.env; `vsd config apply -i box/main/my-app/web` sends that, `vsd config pull -i box/main/my-app/web` takes the installed files
```

`vsd prepare --revision 4` makes the copy and prepares it without running it. Then `vsd check` tries it, and
`vsd promote` shows the table and asks. For a Release that is older than the baseline it is
`vsd promote --allow-downgrade`; `vsd status` prints the command that fits.

### Roll back the code and keep the configuration

Deploy the old Release:

```sh
vsd deploy --release 5 --allow-downgrade      # the old Release, by its number
```

This makes a new Revision with the old code and the config files, ports and
networks of today. Use it when the old code can read today's files. The Releases
you leave are guarded as after a rollback.

## Remove a bad Revision

A version you will never deploy can go:

```sh
vsd revision rm 7
```

The active Revision is refused; `vsd prepare --drop` removes the prepared one without its number. Its Plans and Checks go with it, and so do its
configuration files on the server, unless another Revision has the same
content. The files here are not touched, and numbers are not given again.

## Clean up old versions

```sh
vsd revision prune --keep 5 --dry-run    # what would go
vsd revision prune --keep 5              # asks; --yes in scripts
vsd release prune --keep 3               # then the Releases nothing uses any more
```

In this order: a Release goes only when no Revision uses it, so `release prune`
alone often finds nothing to remove. Then it names the Revisions that hold the
Releases. When Revisions hold every Release, and two or more of them only through old Revisions of
one Installation, it also prints the command that removes those Revisions.

`revision prune` keeps the active and the prepared Revision, then five more:
the newest that have run first (a deploy, start or restart of them
succeeded), then the newest of the rest. `release prune` keeps every Release a
Revision uses, then the three newest others. Both remove oldest first with the
ordinary `remove`, and stop at the first that fails. The Revisions you keep
are your rollback window.

## When something goes wrong during an update

| What you see | What happened | What to do |
| --- | --- | --- |
| `deploy` stops: `check_failed` | the new configuration or code failed its checks | nothing was replaced; the error names the check and shows what it printed (all of it: `vsd operation log ID`); fix it and run the command again |
| `web is not ready: api of Release … did not start` (or `did not become healthy`, `did not keep running`) | the new version did not start or did not become ready | the error shows what `api` printed (more: `vsd logs --service api`); fix forward or roll back ([deploying](deploying.md#when-promote-fails)) |
| `this deploy would replace db, which project.toml protects …` (or `restart`, `stop`) | the new Revision changes the database service, or one it depends on | find out why (another image, a changed file it mounts); run the `allow it` line on purpose |
| `changed_on_server`: `app.env was edited here, and changed on web on box/main since` | a colleague switched to another text of the file you edited | [team workflow](configuration.md#working-in-a-team) |
| `Release … is older than Release …, the Installation's baseline` | you are deploying an older Release | `vsd rollback` to go back; `--allow-downgrade` if this deploy is meant |
| `… whose code this Installation went back from` | the Release you deploy is one a rollback left | publish the fix as a new Release; `--allow-rolled-back` if this deploy is meant ([after a rollback](#roll-back)) |
| `the installed definition of … was changed on the server by something other than vsd` | somebody edited a unit file; nothing was stopped | `vsd restart`, then deploy again ([by hand](operations.md#on-the-server-by-hand)) |
| `unpushed_changes`: `app.env was edited here and not on web on box/main, …` | a deploy without a question found an edited file | `--with-edits` takes it along, `--allow-unpushed` leaves it here |
