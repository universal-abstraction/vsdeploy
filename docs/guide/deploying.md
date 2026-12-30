# How a deploy works

`vsd deploy` takes what you have in the Project's directory, makes a new Revision of it when
something changed, and then runs three operations, each waited for: Prepare, Check and Promote. It
stops at the first that does not succeed.

A new Revision is made over the **installed** one. What you change is changed, and the rest stays:

| You give | The new Revision has |
| --- | --- |
| nothing | the code in the directory, and the config files you edited here |
| `--release 5` | the code of that Release, and the config files you edited here |
| `--port`, `--network`, `--alias`, `--settings FILE` | those values of the [installation config](configuration.md#the-installation-config) too |

If no Release has the code in the directory, the deploy publishes one first, exactly as `vsd release
publish` does. If one has it, that one is taken and nothing is built. The first lines say which code it
is:

```text
deploy of box/main/my-app/web (context)
Takes the code here: a new Release, main 3f2a1bc4, 2 files not committed
  ✓ release publish   Release 6 (1.1.0)       12.4s
```

The table before the question shows it again, next to the code that runs now. After a "no" what runs is
as before and the new Revision is gone. The Release stays, and the next deploy of the same code finds
it.

`vsd deploy --revision 4` deploys an earlier Revision again. It makes a copy of it, as
[`vsd rollback`](update-and-rollback.md#roll-back) does, unless that Revision runs now or waits
prepared. `--revision` is never taken from the context.

## The first deploy

While the Project has no Installation on the server, `vsd deploy` makes the first one:

```text
$ vsd deploy
my-app has no Installation on box/main yet.
Name of the first one, for example production: production
Takes the code here: a new Release, main 3f2a1bc4
  ✓ release publish      Release 1 (1.0.0)    41.2s
Port api.http (8080 in the container): publish it on the server at port or ADDRESS:PORT (Enter: not at all): 8080
  ✓ installation create  succeeded             0.1s
deploy of box/main/my-app/production (Store: context)
app.env starts from its example
db-password starts from its example
Takes the files edited here: app.env, db-password
Error [example_value]: db-password still has the example value CHANGEME in line 1; nothing was deployed to box/main/my-app/production
  try        vsd config edit db-password -i box/main/my-app/production, then this command again
```

- These are the steps `vsd release publish`, `vsd installation create` and `vsd config edit`, and
  you can run each on its own. What they made stays when the deploy stops later: the Release, the
  Installation without a Revision, and the files here.
- **Look at the server in the question.** With the wrong one in the context a Project looks as if it
  had no Installation. That is why the name is typed. With `-i production` it is a yes or no.
- `deploy/installations/NAME.toml` is read as `installation create` reads it, and `--port`, `--network` and
  `--settings` answer their questions.
- vsd makes only the first one. When the Project has others there, an unknown name is refused as a
  mistyped one, with the names there are; the next Installation comes from `vsd installation create`.
- Where nobody is asked, nothing is made: run the steps.

## Config files from examples, and `CHANGEME`

A required config file that neither the server nor your directory has starts from the example in the
code that goes. The table shows a file you did not touch as `new, from the example, not edited`. This
also happens later, when new code asks for a new file.

The word `CHANGEME` in a new or edited file, outside of a comment, stops the deploy
(`example_value`) with the file and the line. Except for the very first deploy, that is before anything is
built. `--allow-changeme` takes the file as it is. An installed file with the word is only
named: what runs with it goes on.

In CI there are no files here. When new code needs a new file, the job is refused once: run `vsd deploy
--release N` from the directory where you have it. After that the server has the file.

## Without a question

A deploy of the directory's code always asks, also when you wrote the whole address. Where nobody
is asked (`--yes`, no terminal, `confirm = "never"`) the command has to say what it takes, or it is
refused with `code_not_named`:

- `--release N` deploys that Release: the usual form in CI;
- `--publish` takes the code in the directory.

An edited config file stops such a command with `unpushed_changes`. You then either:

- take the edits along: `--with-edits`; or
- leave them here: `--allow-unpushed`.

`promote` without a question needs `--plan ID` (`plan_not_named`): the prepared version may be
another one by then. Outside the Project's directory there is no code to take, so
`deploy` and `prepare` need `--release N` or `--revision N`. To start what is
installed, use `vsd start`.

## Code that is older, or that a rollback left

Two mistakes are easy to make with the code in a directory: it is an old checkout, or it is the
version you just rolled back from. The table marks both, and your answer to the question allows
them. Without a question they need an option: `--allow-downgrade` for a Release older than the
[baseline](#downgrades), `--allow-rolled-back` for code [a rollback
left](update-and-rollback.md#roll-back).

A Project with a [`[prepare]` step](projects.md) makes a part of its code when it is packed, so the same
directory can give other bytes each time. Such code can get a new Release although nothing changed, and
after a rollback vsd says that it cannot tell whether this is the code you left.

## The steps

You can also run the three one by one, for example to look at a Plan before promoting it.
`prepare` takes what `deploy` takes and makes the same Revision:

```sh
vsd prepare [--release RELEASE | --publish | --revision REVISION] [--restart SERVICE]...
vsd check [--plan PLAN]
vsd promote [--plan PLAN] [--allow-downgrade] [--restart SERVICE]...
vsd prepare --drop                      # none of it: remove what is prepared
```

`check` and `promote` take the prepared Plan. `deploy` and `promote` change
what runs, so they ask first when the Installation or the Target came from
the context ([confirmation](operations.md#confirmation)); `deploy` asks
between Check and Promote.

## The prepared version

Between Prepare and Promote a version waits on the server: nothing of it runs, and nothing builds on it. There is one
place for each Installation. A version comes there

- with `vsd prepare`, or `--no-deploy` of `config apply` and `installation set`;
- when `deploy`, `rollback`, `config apply` or `installation set` was refused after its Prepare: the check failed, or
  the Promote was refused before anything stopped.

```text
Error [check_failed]: web runs as before: check "files" failed (exited with 2)
  credential-master: the file is missing or empty.
  left       Revision #6 stays prepared, and nothing runs differently; the next deploy replaces it
  go on      vsd check -i box/main/my-app/web --plan 7d2f4c1e-…, once the cause is gone, then vsd promote -i box/main/my-app/web --plan 7d2f4c1e-…
  drop it    vsd prepare --drop -i box/main/my-app/web
```

If the cause was outside of the version, `check` and `promote` run exactly what was refused, with no new build. If it
is in the code or in a file, fix it and deploy again. When you say no to the command that made the
version, nothing of it stays. A no to `vsd promote` leaves the prepared version where it is.

`vsd status` says since when a version waits and whether its check passed, so a colleague can finish what you
prepared. The next version that is prepared takes its place, and that command names it first:

```text
This replaces the prepared version: Release 6 (1.1.0) · Revision #6, prepared 2 hours ago, its check passed
```

So two changes with `--no-deploy` do not add up: the second is made over what is installed, without the first.
Nothing removes a version because it is old. It keeps its host ports, and an Installation that
wants one of them is told so.

## Prepare

Takes the new Revision, or the one `--revision` names, and:

- checks Podman is 5.2 or later;
- renders the native unit files for every service and a fingerprint (digest)
  of each, from its image, configuration content, environment, volumes and
  dependencies;
- refuses an image `VOLUME` no mount covers, an image `USER` that is a name
  when files are mounted, a host port another Installation uses, and a
  service with `on_change = "confirm"` that the deploy would replace, unless
  it is named with `--restart` ([which services a deploy replaces](#which-services-a-deploy-replaces));
- creates the Installation's volumes that do not exist yet;
- makes the new Plan the **prepared** one, replacing any earlier prepared
  Plan. Nothing that runs is touched.

Prepare is not a dry run: a volume it creates stays (empty) even if the Plan
is never promoted, until the Installation is removed. To only see what a
deploy would replace, read the `replaces`/`keeps` line of Prepare.

## Check

Runs the Release's `[[checks]]` against the prepared Plan: one-off containers
with each service's user, environment and configuration, without volumes and
without network. The result (passed or failed) is recorded for that Plan. A
Plan whose latest check failed cannot be promoted. `vsd check` checks the same Plan
again, for a cause outside of it; a fix is a new Revision and gets a new Plan.

The checks run one by one, in the order of the manifest, and the first that
does not pass ends the Check. The step shows each check by its name as it
ends:

```text
  ✗ check    files failed · 2 of 3 ran        1.5s
             ├ ✓ config                       0.9s
             ├ ✗ files  exited with 2         0.7s
             └ ○ token  not run

Error [check_failed]: web runs as before: check "files" failed (exited with 2)
  credential-master: the file is missing or empty.
  …
```

Below the error come the last 20 lines the failed check printed; `vsd
operation log ID` has all of it, and `vsd operation show ID` lists the
checks again. What passed checks printed is shown with `--verbose`. A
Release without checks passes the step: `✓ check    no checks declared ·
passed`. [The Check step](../contracts/cli-output.md#the-check-step)

A Check that ran and found a problem has operation state `Succeeded` and
Check result `passed: false`. In a script, read the verdict with
`vsd operation show ID -o json` or use `vsd operation show ID --wait` in a
script. Waiting for a negative Check exits 3. [CLI exit codes](../contracts/cli-output.md#exit-codes)

A passed check means the declared commands passed in that offline sandbox. It
does not show that the new code works with your data or reaches the other
services: Promote's readiness is the first time it meets them.

## Promote

Requires that the Plan is still the prepared one, that its latest Check
passed, and that the running version is still the one that was running when
it was checked, and that everything the new version needs from the server is
there: its volumes, its configuration files, and the host ports it publishes
in addition to the running version. Nothing has stopped until then. Then, in this order:

1. records that a promotion is in progress (the Installation's **attention**);
2. stops the services of the running version that this deploy replaces or
   restarts (the operation log says which: `stopping api, worker`);
3. makes the new Plan the **active** one and starts every service of it; the
   ones that were not stopped keep running;
4. waits until every service is ready: its health check passes or, for a
   service without a health check, it runs 10 s without restarting;
5. turns on autostart for reboots and clears the attention.

The **active** Plan is the installed one, not necessarily a healthy one:
from step 3 on, a failed Promote leaves the new Plan active. `vsd installation show`
then says next to it `which did not become ready`, and `attention` says why.

A service that is stopped is down between step 2 and the end of step 4: the replace
strategy never runs old and new code side by side. Expect a few seconds plus
your slowest `stop_grace_period` and start time. Zero-downtime strategies are
[planned](../../ROADMAP.md#011).

### When Promote fails

If a service does not become ready, Promote fails, and the error says which one,
what it printed and how to go on:

```text
Error [operation_failed]: production is not ready: api of Release 4 (1.3.0) did not start

  api says:
    listening on 8080
    Traceback (most recent call last):
      File "/app/app.py", line 4, in <module>
        import nosuch
    ModuleNotFoundError: No module named 'nosuch'

  go back    vsd rollback -i box/main/my-app/production
  or         fix the code and deploy again
  or         vsd start -i box/main/my-app/production, if the cause was outside of it and is gone
  now        api is down, db runs; nothing starts after a reboot until `vsd start -i box/main/my-app/production`
  log        vsd operation log 5970cd17-6f0e-4f0c-9d6c-0a3f4f1c2b7e
```

| The first line says | It means |
| --- | --- |
| `api … did not start` | the program ended, or Podman could not start the container |
| `api … did not become healthy` | it runs, but its health check did not pass; the error has the check's exit code and the last line it printed. Podman keeps the first 500 characters of that output, so let a check print its error briefly |
| `worker … did not keep running` | a service without a health check restarted in its first 10 s |

Under `api says:` are at most the last 12 lines that say why, when the journal
has them: what the application printed since this start, or else what Podman
said (a port that is taken, a program the image does not have).

The new version stays active, because it may already have migrated data.
Attention stays set: `vsd status` says `not ready` and what is wrong until it is
solved, and `vsd installation show` names the phase it stopped in. Nothing
switches back by itself. You choose:

- fix forward: a corrected Revision or Release, then `vsd deploy`;
- go back: [roll back](update-and-rollback.md#roll-back) to the earlier
  Revision;
- if the cause was outside the application (the host short of memory) and is
  fixed: `vsd start`.

Services the deploy did not change keep running through all of this.

A Promote that fails, is cancelled or is cut off in step 2 leaves the earlier
version active, with its services stopped or stopping: `vsd start` runs it
again. Until then a reboot starts nothing. A `vsd restart` that ends after it
stopped the application goes on the same way.

A later successful promote, start, restart or stop clears the attention.

## Which services a deploy replaces

Prepare says what the deploy will do to each service, and Promote what it
did, in the same words:

```text
replaces api, restarts worker, keeps db
```

| Word | The service | When |
| --- | --- | --- |
| `replaces` | stops and starts in its new form | its definition changed: another image, configuration content it mounts, environment, ports, limits or any other field |
| `restarts` | stops and starts as it was | it `depends_on` a service that is replaced, started or stopped |
| `starts` | starts | it is new (on a first deploy every service is) |
| `stops` | stops for good | the new Release no longer has it |
| `keeps` | keeps running, untouched | nothing of the above |

So a Release that changes only the API leaves the database and its
connections alone. Images of equal content are one image on the server, so
publishing the same database image again changes nothing. `-o wide` adds the
reason to each service (`replaces api (image)`), and `-o json` has it typed.
The answer is recorded with the operation: `vsd operation show ID` says the
same later, whatever was removed since.

### Services that need confirmation

A service with `on_change = "confirm"` (a database, a queue) is never
stopped by surprise. If the deploy would replace, restart or stop it, Prepare
refuses:

```text
Error [operation_failed]: nothing changed on web: this deploy would replace db, which project.toml protects (on_change = "confirm"): its image changed
  allow it   vsd deploy --restart db -i box/main/my-app/web
  log        vsd operation log 3f9c2a1b-4c71-4d2e-8a10-55c3e0f1b2a7
```

The message says what would happen (`replace`, `restart`, `stop`) and why: `its image
changed` (or its configuration or definition), `a service it depends on changes`, or
`the new Release does not have it`. Nothing was stopped. To go ahead on purpose, run
the command of the `allow it` line: it is the one you typed, with `--restart db`.

`--restart` is repeatable and is accepted by `prepare`, `promote` and `deploy`.
The names are part of the Plan, so a Plan prepared with them must be promoted
with the same names, and such a Promote is a destructive-class operation. The
services that depend on `db` restart with it. A name that is no service
of the Installation is refused; naming a service that does not change does
nothing.

Typical causes: a `refresh` pull got a newer upstream base image (pin it), the
database password file changed, a new Postgres version on purpose.

## Downgrades

Every Installation has a **baseline**: the newest Release that has run on it,
or the one it was last taken down to on purpose. Promote refuses a Release
older (published earlier) than the baseline:

```text
Error [refused]: web runs as before: Release 2 is older than Release 3, the Installation's baseline
  allow it   vsd deploy --release 2 --allow-downgrade -i box/main/my-app/web
```

`vsd rollback` and `--allow-downgrade` are the two deliberate ways down, and
each makes the Release it deploys the new baseline once it is ready; one
that fails its readiness leaves the baseline as it was. After going back from
Release 3 to Release 2, a deploy of Release 2 or of a new Release needs no flag, a
deploy of Release 1 is refused again, and Release 3 needs
`--allow-rolled-back` ([roll back](update-and-rollback.md#roll-back)). An answer to the question of a
`vsd deploy` allows both. Order is publication order, not the `version`
string. `vsd installation list -o wide` shows the baseline.

## One operation at a time

An Installation runs one operation at a time; a second is refused with
`busy` until the first ends. Operations run on the server: closing your
terminal or losing SSH does not stop them. `vsd deploy` itself does stop: vsd
does not connect again and does not start the next step by itself. Find the
operation in the error or in `vsd operation list`, see how it ended with `vsd
operation show ID --wait`, then run `vsd deploy` again. Individual deploy steps take
`--no-wait` to return their ticket ID upon acceptance. `vsd operation show
--wait` then follows the outcome of the context's last operation, and `vsd
operation log --follow` streams its log
([operations](operations.md#operations-and-their-logs)).

If the server crashes or reboots during an operation, it is recorded as
`Interrupted` with its last phase. Run the same command again; an interrupted
Promote leaves attention set, as above.

## After a reboot

An Installation whose last Promote or start became ready and that was not
stopped since starts again by itself when the server boots; a stopped one
stays down. Services wait for the ones they `depends_on`.
