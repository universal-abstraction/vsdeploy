# Update and roll back

| You changed | Steps |
| --- | --- |
| configuration only | `config edit` → `config push` → `deploy` |
| code, Containerfile or manifest | `release publish` → `deploy --release @` |
| code and configuration together | `release publish` → `config edit` → `config push` → `deploy` |
| the image of a database (`on_change = "confirm"`) | as code, then `deploy --restart db` |
| your mind | roll back to an earlier Revision |

## Update the configuration

```sh
vsd config edit app.env
vsd config push
vsd deploy
```

A new Revision of the same Release. Only the services that use the changed
file are replaced, and the services that depend on them restart
([which services a deploy replaces](deploying.md#which-services-a-deploy-replaces)).
If the check refuses the new configuration, nothing is replaced.

## Update the code

```sh
vsd release publish        # builds the changed images on the server
vsd deploy --release @     # the Release just published, with the files the server has
```

`@` is [the last one of the context](concepts.md#the-context); a number from
`vsd release list` works too. This is all a change of code needs.

When a config file changes with the code, or the new Release declares another one,
send the files with it:

```sh
vsd release publish
vsd config edit app.env
vsd config push            # a new Revision: the new Release + your files
vsd deploy
```

A local copy records the Release its files are for, and `config push` sends
that Release. `release publish` moves the copy of the context's Installation
to the new Release and says so, and ends with the command for a change of code alone:

```text
The local files of web go with Release 6 (1.1.0) now
…
Next: vsd deploy --release 6
```

That command takes the Installation from the context, so it asks before it changes anything. With
`VSD_TARGET` or `VSD_INSTALLATION` set the line has the whole address.

Until that push, the copy has a change that was not pushed, so `vsd deploy`
refuses instead of deploying the old code again (`--allow-unpushed` deploys
the newest Revision as it is). The push answer names the Release it used:
`Revision #4 pushed to web · Release 6 (1.1.0) · …`.

Only that one copy moves; when the context's Installation has no copy, the
publish says so. For another Installation, name the Release by its number
from `vsd release list`:

```sh
vsd config push -i production --release 6
```

Details: the copy only moves forward. A publish whose outcome is learned
late (after `--no-wait`) never moves the copy back from a newer Release, nor
away from a Release you chose since; vsd says when it left the copy alone.

If the new Release declares a config the copy does not have, `vsd config
init` adds its example (it never replaces a file you have) and `vsd config
edit NEW_CONFIG` opens it. If the new Release drops a config the copy still
has, remove that file from `.vsd/config/REMOTE/STORE/INSTALLATION/` before
pushing: a push refuses undeclared files.

The application migrates its own data when it starts (see
[web-postgres](../../examples/web-postgres/app.py)). Make migrations additive
when you can (add columns and tables, drop them a Release later): then the
previous Release still runs on the migrated data, and a rollback is safe.

What runs now and what ran before: `vsd revision list -i production`.

## Update a database image

A Release that names the same database image as the one before shares that
image on the server, so the database keeps running through the update.
To change it on purpose, put the new digest into its `image =` line (or let
`refresh` pull a newer base image of a built one), publish and push as
above, then:

```sh
vsd deploy --restart db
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
(runs now), `prepared`, `ran before`, `never ran`, or what went wrong when it was
deployed last (`did not start`), which is no version to go back to. The top one is
the newest, what a plain `deploy` takes. `vsd revision show 4` prints one entry.

A rollback does not move the Installation back in its history. It creates a
new Revision that is a **copy** of the one you chose (the same Release,
config files, ports and networks; nothing is uploaded) and deploys the copy:
Prepare, Check and Promote run as for any deploy. `revision list` shows the
copy as `copy of #4`. So after a rollback:

- what runs is the newest Revision, and a plain `vsd deploy` continues from
  it;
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

If you say no to the question, or the server refuses the rollback before it stops
anything (a port that is taken now), what runs keeps running and the copy is
removed again.

The code you went back from does not come back by accident: a push or a deploy
of that Release is refused, also when you only wanted to change a port or a
network. Publish the fix as a new Release; `--allow-rolled-back` runs the code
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

**After a rollback** the local copy in `.vsd/` goes back too: it holds the files
that run now, and the command says so. The files it had are still on the server, in
their Revision (`vsd config pull --revision N`). So a setting is changed as always, with `config edit`, `config push` and `deploy`, and
the code stays the one you went back to.

Edits you had not pushed are kept instead, and the command says so. They are still
for the code you left, so choose one:

```sh
vsd config push --release 5       # your edits with the code that runs now, by its Release
vsd config pull --discard-local   # drop the edits and take the files that run
```

A rollback somebody else made is a change you have not seen: your push is
then refused as stale, as after any push of theirs
([team workflow](configuration.md#working-in-a-team)).

`vsd revision copy 4` makes the copy without deploying it, for example to
look at its Plan with `vsd prepare` first.

### Roll back the code and keep the configuration

Deploy the old Release:

```sh
vsd deploy --release 5 --allow-downgrade      # the old Release, by its number
```

This makes a new Revision with the old code and the config files, ports and
networks of today. Use it when the old code can read today's files. The Releases
you leave are guarded as after a rollback.

## Remove a bad Revision

A push you will never deploy (a wrong password, a typo) can go:

```sh
vsd revision rm 7
```

Only the active Revision is refused. When the removed one
was the newest, the newest of the others takes its place, so a plain `vsd
deploy` deploys that. Its Plans and Checks go with it, and so do its
configuration files on the server, unless another Revision has the same
content. Your local copy is not touched, and it can still be pushed: removing
a Revision never makes a copy stale, because numbers are not given again
([configuration](configuration.md#working-in-a-team)).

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
| `deploy` stops: `check_failed` | the new configuration or code failed its checks | nothing was replaced; the error names the check and shows what it printed (all of it: `vsd operation log ID`); fix, push, deploy |
| `web is not ready: api of Release … did not start` (or `did not become healthy`, `did not keep running`) | the new version did not start or did not become ready | the error shows what `api` printed (more: `vsd logs --service api`); fix forward or roll back ([deploying](deploying.md#when-promote-fails)) |
| `this deploy would replace db, which project.toml protects …` (or `restart`, `stop`) | the new Revision changes the database service, or one it depends on | find out why (another image, a changed file it mounts); run the `allow it` line on purpose |
| `… but the Installation has Revision #N now …` on push | someone deployed other files after you pulled or pushed, or pushed them before the first deploy | [team workflow](configuration.md#working-in-a-team) |
| `Release … is older than Release …, the Installation's baseline` | you are deploying an older Release | `vsd rollback` to go back; `--allow-downgrade` if this deploy is meant |
| `these files are for Release …, whose code this Installation went back from` | your edits were made before the rollback, or for a Release that was left | `vsd config push --release N` with the Release the error names ([after a rollback](#roll-back)) |
| `the installed definition of … was changed on the server by something other than vsd` | somebody edited a unit file; nothing was stopped | `vsd restart`, then deploy again ([by hand](operations.md#on-the-server-by-hand)) |
| `the local copy of web on box/main has changes that were not pushed (…)` on deploy | the copy differs from the Revision it is based on: files, or the Release after a publish | `vsd config push`, then deploy; `--allow-unpushed` deploys the newest Revision without them |
