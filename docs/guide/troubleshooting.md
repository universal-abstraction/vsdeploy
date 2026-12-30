# Troubleshooting

Errors print as `Error [CODE]: what failed and where`, then one line per
detail: the `reason`, the `operation` with its whole ID and the command to
read its `log`, and a `try` line with what to run next (`or`: another way).
Its commands name the Target and the Installation, so they can be copied as
they are. With `-o
json`: `{"schema": 17, "error": {"code": …, "message": …}}`. Find the message
or code below.

## Setting up

`vsd doctor` checks what vsd needs of the server (versions, linger, the user
manager, Podman, the journal, the Store, free space) and says what to do
about each problem ([install](install.md#5-create-a-store)).

| Message | Cause and fix |
| --- | --- |
| `no Target: pass -t REMOTE/STORE, set VSD_TARGET, or choose one with vsd context use REMOTE/STORE` | nothing says where the command acts: `vsd context use box/main` |
| `no Installation: pass -i INSTALLATION, …; the context knows web, api on box/main` | the same for the Installation; a `-t` you wrote stops the context under it: add `-i`, or `vsd context use -i web` |
| `with --yes a removing command takes nothing from the context` | an unattended removal names its scope: `-t` and `-i`, or `VSD_TARGET` and `VSD_INSTALLATION` |
| `not_confirmed`: `… asks before it goes on, and no terminal can answer; pass --yes` | the command would ask ([confirmation](operations.md#confirmation)) and runs without a terminal |
| `the context is not used: …/.vsd/context.toml: …` | the journal cannot be read; the command goes on without it, while `vsd context` itself stops with `Error [context]`. Others can write it: `chmod 600` it. Another version's file: delete it and run `vsd context use REMOTE/STORE` |
| `Remote profile is missing: …/remotes/box.toml` | `vsd remote list` shows the profiles there are; create this one ([install](install.md#3-how-you-reach-the-server-a-remote-profile)) |
| `the Remote profile lists no Store main; add the [stores.main] entry …` | a Store that exists (a colleague created it): `vsd store show -t box/main` prints the entry, check its ID with them; a new Store: `vsd store init box/main` |
| ``… vsd needs the OpenSSH client, and there is no `ssh` on PATH`` | `ssh` is not installed or not on `PATH` |
| `vsd-server is not installed with this vsd (looked for …)` | run `install.sh` again, or pass `--server-binary FILE` |
| `… vsd-server is damaged or was replaced: its SHA-256 is …, … records …` | the file `vsd server install` would upload is not the one `install.sh` installed; nothing was uploaded. Run `install.sh` again |
| `cannot check … vsd-server before the upload: … vsd-server.sha256 is missing` | the same: run `install.sh` again |
| `… differs from the file sent (SHA-256 … there, … here)` | the copy was damaged on the way; it was removed and nothing was installed, run the command again |
| `Broken pipe` from `vsd server install` | the SSH connection failed; run `ssh -o BatchMode=yes HOST true` to see why |
| `SSH host key verification failed` | log in once with plain `ssh` to accept the host key; vsd never asks |
| `SSH refused the login` | the key is not accepted; run the `ssh` command the error gives |
| `sudo did not start vsd-server: …` | the login works, the sudo rule does not fit: `vsd server install box` prints the right one |
| `the server has no executable vsd-server at …` | `vsd server install box`, or correct `server.binary` in the profile |
| `something else than vsd-server answered first; …` | a line in `~/.bashrc` or a similar file prints something in every shell; print only in interactive ones |
| `Store box/main exists already` | `vsd store init` ran before, here or by a colleague: `vsd store show -t box/main` prints the entry for the profile |
| `vsd-server on box says: …` | the server was reached and refused; the rest of the line is its own message |
| `the SSH connection was lost` | the network or the server went away, or the laptop slept. vsd notices within about a minute and never connects again by itself; the error says what goes on at the server and what to run next |
| `the server heard nothing from this machine for a minute …` | vsd was suspended, for example with Ctrl-Z; run the command again |
| `version_mismatch` | client and server builds differ, in version or protocol: `vsd version` shows both and which side is older. An older client: install the new `vsd`. An older server: `vsd server upgrade box` and the printed install command ([upgrading](install.md#upgrading-vsd-later)) |
| `… runs vsd-server …, newer than this client …` | a colleague upgraded the server: install that `vsd` here. `--allow-downgrade` puts the older server back, which cannot open Stores the newer one updated |
| `accepted by vsd-server …, this worker is …; nothing was run` | the server was upgraded while the operation waited: run the command again |
| `linger is not enabled for vsd; an administrator runs loginctl enable-linger vsd` | as it says |
| `the user manager of vsd is not running` | linger was just enabled or the host is booting; wait a few seconds; check `loginctl show-user vsd` |
| `Podman … found; Podman 5.2 or later is needed` | upgrade Podman on the server |
| `network-online.target is inactive, …` | the services wait up to 90 s for it at every start; run the two commands the message names |
| `the network of these Installations is from before 0.9.0 …` | an application deployed by vsd 0.8.0 can still be reached from other Installations by address; `vsd restart` it once |
| `podman version failed: …` | Podman is there and could not answer; the rest of the line is its own message |

## Writing the manifest

| Message | Cause and fix |
| --- | --- |
| `artifacts.A: declare exactly one of build (from the sources) or image (a registry image)` | an artifact has both or neither ([projects](projects.md#images-artifacts-and-containerfiles)) |
| `artifacts.A.image: expected REGISTRY/PATH[:TAG]@sha256:DIGEST, pinned by digest` (or another rule of the reference) | write the full reference with its digest, `docker.io/library/NAME:TAG@sha256:…` |
| `unknown field role, …` | `role` is gone: a deploy replaces only what changed; for a database write `on_change = "confirm"` ([projects](projects.md#processes-services)) |
| `unknown field X, expected one of …` | a field vsd does not have (`restart`, `replicas`, `init`, …); see [limitations](limitations.md) |
| `… line N: node:22 names no registry` or `… is not a literal image` | write `FROM docker.io/library/node:22`; no `ARG` in `FROM` |
| `… is not pinned by digest, which pull = "pinned" needs` | add the digest (`skopeo inspect --format '{{.Digest}}' docker://IMAGE` prints it), or use `pull = "refresh"` |
| `Selected inputs are missing: …` | a file the manifest needs (an example, a Containerfile) is not selected by `[sources].include` |
| `web is a directory; to publish its files, write "web/**"` | as it says |
| `the list of N source files takes … bytes` | too many files are selected: exclude what the build does not need, such as `node_modules` |
| `[prepare] sh failed (exit status: 1); the end of its output: …` | the command failed on your machine; run it by hand to see all of its output |
| `FILE cannot be published: RULE; exclude it in [sources] …` | a selected file matches a rule for private files, links or names ([projects](projects.md#what-gets-published-sources)), named in the message; exclude it, or start example values with `CHANGEME` |
| `services.X has ports but no healthcheck: …` (a warning) | add a health check, or Promote only learns that the service did not stop within 10 s |
| `services.X.healthcheck.test: it is an argument list, …` | the test is written the Compose way; the message gives the line to write instead |
| `services.X.volumes.V: … has a `$`, but variables in the manifest are not expanded` (or `configs`, `tmpfs`) | write the path itself; what differs between Installations goes into a config |
| `expected a duration such as 30s, 2m, 1h or 1m30s` | every duration is a string of hours, minutes and seconds, largest first: `"90s"`, `"1m30s"`, `"1h"` |

## Publishing

| Message | Cause and fix |
| --- | --- |
| `Project is registered as "a"; this request names it "b"` | the Store knows this Project under its first name; keep `[project] name` |
| the operation failed while building images | `app was not built`: the build failed. The error shows the end of its output; `vsd operation log OPERATION_ID` has all of it |
| a base image cannot be pulled, and the server reaches the internet through a proxy | tell Podman about the proxy: [a server behind a proxy](install.md#a-server-behind-a-proxy) |
| refused for lack of space | the Store's file system has less than 2 GiB free: [disk](operations.md#disk) |
| `Store main cannot be opened: the file system it is on is full` | [when the disk is full](operations.md#when-the-disk-is-full); the Store is still there, make no new one |

## Configuration

| Message | Cause and fix |
| --- | --- |
| `unpushed_changes`: `app.env was edited here and not on web on box/main, and nobody is asked …` | a deploy or prepare without a question found a file you edited: `--with-edits` takes it along, `--allow-unpushed` leaves it here |
| `example_value`: `db-password still has the example value CHANGEME in line 1` | a new or edited file has the word an example puts in the place of a value: `vsd config edit db-password`, then the deploy again; `--allow-changeme` if it is meant |
| `installation_not_selected`, or `Installation X not found; the Project has …` | name one of those with `-i`. A Project without any gets its first from `vsd deploy` in a terminal, or from `vsd installation create NAME` |
| `changed_on_server`: `app.env was edited here, and changed on web on box/main since` | a colleague switched to another text of the same file: the command of the message takes theirs and keeps yours beside it ([team workflow](configuration.md#working-in-a-team)) |
| `` `config push` is gone ``, `` `config init` is gone `` | the message has the command of this version |
| `… has the files of Installation ID, which had this name before` | an Installation was removed and its name used again: move the old directory and the `NAME.toml` beside it away, then `vsd config edit` starts new ones |
| `not_found`, with a line `taken  the Installation from the context (@7)` | a value of the context no longer exists on the server (removed from another machine): name it, or choose again with `vsd context use` |
| `required config X is missing` | `vsd config edit X` starts it from its example; then run the command again |
| `the Release does not declare port S.P; it has …` | a typo in `--port`, or the manifest has no such port |
| `network X does not exist` | a typo in `--network`, or the network was not made in this Store yet: `vsd network ls` |
| `the Release needs network edge and nobody said which network of the server it is` | answer with `--network edge=NAME`, or `=false` to stay out; `vsd installation edit` lists what the Release needs ([shared networks](configuration.md#shared-networks)) |
| `NAME.settings.toml has ports that were never sent` | an earlier vsd kept them in this file. Run the command of the message, then delete the file |
| `port S.P was changed meanwhile and is … now` | somebody changed it while your editor was open; nothing of yours was sent. Run `vsd installation edit` again |
| `the server has a value the file did not bring (…)` | somebody changed it on the server: [keep it in Git](configuration.md#keep-it-in-git) says how to choose |
| `these files started from Revision #…, but the Installation has Revision #… now` | somebody switched to another version while your command ran: run it again |
| `Revision … is active and cannot be removed` | deploy another version first, or keep it |
| `nothing is prepared, so there is nothing to drop` / `the Installation has no prepared Plan any more: …` | the version was promoted, dropped or replaced by another one: `vsd status` |
| `not_confirmed`: `this prune removes N …(s); pass --yes to confirm or --dry-run to see them` | prune runs without a terminal: add `--yes`, or look first with `--dry-run`; a removal that deletes volumes asks the same; answering no on a terminal is `not_confirmed` too, nothing was changed |
| `deploy/project.toml is not among the selected sources` | `[sources].include` must select `deploy/**` (the manifest and `deploy/.project-id` go with every Release) |
| `these files are for Release 6, whose code this Installation went back from; Release 5 is deployed` | you named a Release a rollback left: `--release 5` sends your files with the code that runs ([after a rollback](update-and-rollback.md#roll-back)) |
| `the local files of web on box/main have edits the server does not have` | `config pull` without a terminal: apply them, or `--discard-local`, which keeps them beside the others |
| `stopped`: `web on box/main is stopped, and this change would start it` | `--no-deploy` only prepares the change; `vsd start` first, then the change |
| `code_not_named`: `nobody is asked whether the code in this directory goes to …` | add `--publish` to take the code here, or `--release N` ([without a question](deploying.md#without-a-question)). Outside the Project's directory only `--release N` works |
| `plan_not_named`: `nobody is asked whether the prepared version of … is the right one` | `vsd promote --plan ID` with the Plan you checked; `vsd prepare -q` prints it |

## Deploying

| Message | Cause and fix |
| --- | --- |
| `Installation web has no Revision yet` | nothing was deployed to it: `vsd deploy` |
| `check_failed` | your `[[checks]]` refused the new version; nothing was replaced, and the version waits [prepared](deploying.md#the-prepared-version). The error names the check that did not pass and prints the end of its output below it; `vsd operation log OPERATION_ID` has all of it |
| `127.0.0.1:8080 is already published by Installation …` | choose another host port: `vsd installation set --port S.P=HOST` |
| `127.0.0.1:8080 is kept for the prepared version of Installation …, which does not run` | somebody prepared a version there and did not promote it: choose another host port, or drop it with the command of the message |
| `127.0.0.1:8080 is in use by another program on the host …` | `ss -ltnp` on the host names it; stop it and go on with the `go on` line, or choose another host port |
| `the name shop is taken: it means service … on network edge` | another service has this name on the network: choose another with `--alias S.edge=NAME` |
| `to service … , db would mean both … and …` | a member would see two services under one name, for example its own `db` and yours: name your service after the application |
| `this Installation went back from the code of Release 2, …` | a rollback or a deploy with `--allow-downgrade` left this code. Publish the fix, or say `--allow-rolled-back` to run it again |
| `the Release does not declare port app.htpp; it has app.http` | a typo in the command or the settings file, or a Release from before the change of `project.toml`: `vsd release publish`, then `vsd deploy --release N`. `vsd project check` finds typos in `deploy/installations/` |
| `the installed definition of web was changed on the server by something other than vsd, …` | somebody edited a unit file or put a drop-in beside it. Nothing was stopped; `vsd restart` puts back what vsd installed, then deploy again |
| a database is killed and started again and again, `exited with 137` | its health check fails longer than `start_period` allows, for example during the recovery after a crash: [a health check also kills](projects.md#a-health-check-also-kills) |
| `No module named …`, `Cannot find module …` of your own file | the file is not in `[sources].include`; `vsd project files` shows what is sent |
| `the last settings file came from commit …, which this repository does not have` | the clone is shallow: `git fetch --unshallow`, or `fetch-depth: 0` of actions/checkout |
| `network X is used by …` | `vsd network rm` counts stopped services too: take them off with `vsd installation set --network edge=false`, or remove their Installations |
| `this deploy would replace db, which project.toml protects (on_change = "confirm")` (or `restart`, `stop`) | [services that need confirmation](deploying.md#services-that-need-confirmation) |
| `--restart names X, which is not a service of this Installation` | a typo in `--restart` |
| `Plan … was prepared with other --restart services` | prepare and promote with the same `--restart` names, or use `vsd deploy` |
| `services.S: the image declares VOLUME /p; mount a resource there …` | add a volume, tmpfs or config at that path |
| `services.S: the image runs as "name"; set user to its numeric UID:GID …` | add `user = "UID:GID"` (look it up with `podman image inspect`) |
| `web is not ready: S of Release N did not start` (or `did not become healthy`, `did not keep running`) | the new version did not start properly: [when Promote fails](deploying.md#when-promote-fails) |
| `the running version changed since the check, check again` | someone promoted or started in between; `vsd check`, then promote |
| `the latest Check of Plan … did not pass, or there is none` | run `vsd check` first |
| `Plan … is not the prepared Plan any more …` / `the Installation has no prepared Plan any more …` | another command replaced it while you looked at the question. Nothing of yours ran: `vsd status` says what runs, then repeat the command |
| `Release … is older than Release N, the Installation's baseline` | going back: `vsd rollback`; a deliberate deploy of the older Release: `--allow-downgrade` ([downgrades](deploying.md#downgrades)) |
| `Revision #N of the Installation was created after Revision #M, the newest when this copy was asked for` | someone made a version while you rolled back: look at it (`vsd revision list`) and repeat the command |
| `volume … of resource … is missing; vsd never recreates a volume empty` | a volume was removed by hand; restore it, or remove the Installation |
| `busy`: `web is busy with another operation, started 12s ago` | an Installation runs one operation at a time: the `wait` line waits for it, the `or` line cancels it |
| `submission_unknown` | the connection was lost while the operation was being sent, so it may or may not have started. Do not repeat the command yet: run the `try` line of the error first |
| `submission_not_sent` | the connection was lost before the operation was sent. It did not start: run the command again, or the one in the `left` line |
| `wait_lost` | the connection was lost while vsd waited. The operation goes on at the server: the `try` line waits for it. A `deploy` does not go on with its next step by itself; the `left` line says whether the Promote was started, and `then` what to run after it. `its worker on the server is gone, and the server cannot record how it ended`: the operation does not go on; the reason follows, often a [full disk](operations.md#when-the-disk-is-full). Once it is cured, the next command records the operation as interrupted; look with `vsd status` at what runs |
| `target_not_selected`: `this command changes a server, and this machine knows several Stores: name one` | you are outside the Project directory and named no server: run the printed command with the whole address |
| `project_not_selected` | outside a Project directory a command of a whole Project needs its name: `vsd release list -p my-app` |
| `ambiguous_address` | the name fits several Installations or Projects: the `try` and `or` lines name each |
| `another_project` | the command needs the directory of the Project you named: go there, or pass `-C DIR` |
| `busy` | another operation of the same Installation is running: `vsd operation list -i web` shows it, `vsd operation log ID --follow` waits with it. If the message says that its worker is gone and that it could not be ended, the reason follows; vsd tries again with every command |
| `image … of the Release is not on this host: …`, or `image not known` under a service that did not start | `podman image prune -a` or a similar cleanup removed the image, and no publish brings it back to this Release: publish its files as a new Release (`vsd release publish --git-ref COMMIT` for older files) and deploy that; [disk](operations.md#disk) |

## Running

| Symptom | What to look at |
| --- | --- |
| a service restarts in a loop | `vsd logs --service S -v` (its output and every exit and restart); `vsd installation show` (the `state` line and the services table) |
| "Read-only file system" in the logs or at the end of a Promote error | add a `tmpfs` for that path ([recipes](recipes.md#nginx-and-other-images-that-write-to-their-file-system)) |
| "Permission denied" on a config | set `user` to the UID the program runs as |
| "Permission denied" on a volume | the same, and the image must have the directory of the volume with that owner ([volumes and `user`](projects.md#volumes-and-user)) |
| nothing answers on the port | a port binds `127.0.0.1` by default; test on the server, or bind another address |
| `vsd logs` refuses: no persistent journal | create `/var/log/journal` and restart `systemd-journald` |
| a service does not come back after a reboot | it was stopped (`wanted stopped` in `installation show`), or its last Promote did not become ready |

When nothing here fits: `vsd operation list -i web` for the failing operation
and `vsd operation log OPERATION_ID` for what it did.
