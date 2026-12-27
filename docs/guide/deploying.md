# How a deploy works

`vsd deploy` runs three operations, each waited for, and stops at the first
that does not succeed. It deploys the Installation's newest Revision;
`vsd deploy --revision 4` deploys another one, and to go back to an earlier
one use [`vsd rollback`](update-and-rollback.md#roll-back). `--revision` is
never taken from the context: a deploy that names nothing deploys the
newest.

`vsd deploy --release 5` makes a new Revision first: that Release with the
config files, ports and networks the server has. `--port`, `--network` and
`--settings FILE` change the [installation config](configuration.md#the-installation-config)
in the same step. You can also run the three one by one, for example to look at a
Plan before promoting it.

A deploy (or a Prepare) of the newest Revision refuses while the local copy
of the Installation has changes that were not pushed. The error,
`unpushed_changes`, names the files or `the Release`. You
then either:

- push the changes first; or
- pass `--allow-unpushed` to deploy the newest Revision as it is.

With `--revision` the choice is explicit and the copy is not looked at.

`vsd deploy` also says when the code in the directory is not the code of the
Release it deploys, for example after an edit that was not published:

```text
vsd: the code in /home/me/shop is not the code of Release 5 (1.0.1), which this deploys; `vsd release publish` publishes it, `vsd config push --release N` takes a Release that has it
```

This is only a warning: the deploy goes on. It is not given with
`--revision`, for a Release published with `--git-ref`, or for a Project with
a `[prepare]` step, which a deploy does not run.

```sh
vsd prepare [--revision REVISION] [--restart SERVICE]...
vsd check [--plan PLAN]
vsd promote [--plan PLAN] [--allow-downgrade] [--restart SERVICE]...
```

`check` and `promote` take the prepared Plan. `deploy` and `promote` change
what runs, so they ask first when the Installation or the Target came from
the context ([confirmation](operations.md#confirmation)); `deploy` asks
between Check and Promote.

## Prepare

Takes a Revision (the newest unless `--revision`) and:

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
Plan whose latest check failed cannot be promoted; checking again after a
fix is a new Check of a new Plan, because the fix is a new Revision.

The checks run one by one, in the order of the manifest, and the first that
does not pass ends the Check. The step shows each check by its name as it
ends:

```text
  ✗ check    files failed · 2 of 3 ran        1.5s
             ├ ✓ config                       0.9s
             ├ ✗ files  exited with 2         0.7s
             └ ○ token  not run
Error [check_failed]: deploy stopped: check "files" of box/main/my-app/web failed (exited with 2)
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

If a service does not become ready, Promote fails. For example:

```text
service app (failed) did not start or become healthy; see vsd logs
service worker is not ready (activating); see vsd logs
```

The first means the service crashed or its health check never passed. The
second means a service without a health check restarted in its first 10 s.
Both end with the last lines that say why, when the journal has them
(`; last log lines: … | …`): what the application printed since this start,
what Podman said when it could not start the container (a port that is taken,
a program the image does not have) and a failing health check.

The new version stays active, because it may already have migrated data.
Attention stays set, and `vsd installation show` names the phase it stopped
in. Nothing switches back by itself; the error says so and names both ways
on. You choose:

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
service db would be replaced (image) and its on_change is confirm; deploy with --restart db to allow it
```

The message says what would happen (`replaced`, `restarted`, `stopped`) and,
in parentheses, why: `image`, `configuration`, `definition`, `a service it
depends on changes`, or `the new Release drops it`. To go ahead on purpose:

```sh
vsd deploy --restart db
```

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
  reason     Release 2 is older than Release 3, the Installation's baseline
  try        --allow-downgrade, to go back to its code
```

`vsd rollback` and `--allow-downgrade` are the two deliberate ways down, and
each makes the Release it deploys the new baseline once it is ready; one
that fails its readiness leaves the baseline as it was. After going back from
Release 3 to Release 2, a deploy of Release 2 or of a new Release needs no flag, a
deploy of Release 1 is refused again, and Release 3 needs
`--allow-rolled-back` ([roll back](update-and-rollback.md#roll-back)). Order is publication order, not the `version`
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
