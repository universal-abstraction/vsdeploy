# Native testing

How the product is checked on a real host: what to run, in which order, what
each stage covers, and which stages a change needs. The commands and the VM
base are in [development](development.md#native-tests-disposable-qemu-vms).
A prompt for a test run names the stages and checks it needs from this page
instead of repeating them.

Rules: only disposable VMs cloned from the frozen base, never a real server;
a run changes no tracked file; runners written for a run, reports and logs
stay under `.out/`; a failure is reported with its evidence, not fixed during
the run.

Run stage 1 in the sandbox when possible. It needs Unix socket pairs and runs
`vsd` with a stand-in for `ssh` on `PATH`. Identify any denied operation
before requesting the access it needs. The VM stages need QEMU, loopback SSH
and access to the disposable guest. Record environment failures separately.
A stage passes when its command completes successfully.

## Stages

| Stage | What | Command | Report |
| --- | --- | --- | --- |
| 1 | offline gate: format, lint, the dependencies' licenses and sources (`deny.toml`), unit and integration tests (the `vsd` binary included, end to end against the server core in the test's process with a backend that builds and deploys nothing), debug build | `make check` | terminal |
| 2a | operation families: install, Store, Releases, Installations and configuration, deploy, reboot | `make vm-test` | `.out/vm-runs/lifecycle-*/lifecycle-report.json` |
| 2b | every template deployed, update and rollback, prune, history, logs, volumes, removal | `make vm-examples` | `.out/vm-runs/examples-*/examples-report.json` |
| 3 | feature checks below | `make vm-features` | `.out/vm-runs/features-*/features-report.json` |
| 4 | [after something went wrong](#stage-4-after-something-went-wrong) | `make vm-recovery` | `.out/vm-runs/recovery-*/recovery-report.json` |

`make verify` runs them all: stage 1 first, and a failure there stops it; then
2a, 2b, 3 and 4, each suite on its own clone and each even when an earlier suite
failed; it fails if any did. Every suite runs the static release binaries
a release ships (`make vm-binaries`, [development](development.md)).

## Stage 3: feature checks

`scripts/vm_suite_features.py` sets up like every suite (`setup` in
`scripts/vm_common.py`: Remote profiles, the setting `confirm = "never"` so that no command asks without a
terminal, `server install`, `store init`), then a single-template Project, `vsd
context use` and its first Release, and runs the checks in order; they share that setup, and F2
creates the Installation later checks use. A check of the `text` form runs
the binary without `--json` and reads stdout and stderr. "Another machine" is
the same binary with another `XDG_STATE_HOME` (its own tickets). Each check
records its result, its command lines with exit codes and output, and on a
failure the guest's evidence; the run goes on after a failed check. A new
check is a function of that file and a row here.

| ID | Check | Expected |
| --- | --- | --- |
| F1 | Formats: a list with `-o text`, `-o wide`, `-o json`, `-o id`, `-q`, `--json`; `logs -i NAME -q`; `--columns in-use,release` on `release ls`; `--no-trunc` | text is a table, wide adds columns and whole IDs, json is `{"schema": 17, …}`, id one whole ID per line; `logs -q` exits 2 before contacting the server; columns by any spelling |
| F2 | Result lines: publish, `installation create`, `config push`, `prepare`, `check`, `promote`, `stop`, `start`, `restart`, `deploy` (step lines on stderr, the result on stdout), a removal, `--no-wait`; a `deploy` between the second publish and its push | one line each as in the [CLI contract](contracts/cli-output.md#forms-by-group); Revisions as `#N`; `--no-wait` prints 8 hex digits and a hint with the whole ID; the deploy before the push exits 1 with `unpushed_changes` naming `the Release` (the publish moved the copy of the context's Installation, [decision 31](decisions.md#d31-the-local-context-of-a-working-copy)) |
| F3 | IDs: the 8 digits `text` shows typed back to `release show`, `revision show`, `deploy --revision … --allow-downgrade`, `operation show`, `operation log` | each resolves to the shown object |
| F4 | Lists: `release ls` (an Installation using a Release only through a Revision is marked `(revision)`), `revision ls` (`#`, CHANGES `first`/`changed …`, STATUS), `operation ls` | as in the contract; `release ls --after N` and `revision ls --after N` page |
| F5 | One look at the backend: three Installations of the single template on different host ports (`installation create --port`), all deployed, one then stopped with `vsd stop` (it takes about a second: the template ends on SIGTERM); `installation ls` | STATE `running` and `stopped` as observed; WANTED `started`/`stopped`; for each deployed one, `autostart` in `installation show` equals `systemctl --user is-enabled` of its target in the guest; health and start time match `podman ps`; the facts of [decision 26](decisions.md#d26-what-the-server-reports-about-a-running-service) come from `podman container inspect` and systemd: the newest health check passed, memory and tasks are set |
| F6 | Observed state: deploy a two-service template (web-postgres), stop the service that depends on the other in the guest as the runtime account (`systemctl --user stop vsdeploy-…-api.service`; stopping `db` stops `api` too through `Requires=`); `installation ls` and `show` | `degraded 1/2` in the list; `show` names the stopped service in `state`; WANTED stays `started` |
| F7 | Operations from the server: an operation sent from another machine; on this machine inside the Project `operation show PREFIX` and `operation ls`; `operation cancel` of a publish another machine sent; outside the Project `operation show` of this machine's ticket | found on the server, `sent from elsewhere`, `SENT FROM elsewhere`; the cancel is recorded; the ticket alone works outside the Project |
| F8 | Tickets: a file that is not a ticket put into this machine's tickets directory; `operation ls` and `operation ls --local` | both list the others and name the file on stderr |
| F9 | Unpushed changes: change a config file of the copy, `vsd deploy -i NAME`; `deploy --allow-unpushed`; `deploy --revision ID --allow-downgrade`; `installation set --port` | the first exits 1 with `unpushed_changes` naming `FILE`; `--allow-unpushed` and `--revision` deploy; the new port is shown, deployed, and leaves the copy's change alone |
| F10 | Errors: an Installation refused for a taken host port; `project check` with `version` removed; a manifest with `name = 1`; a selected `deploy/token.pem` | `Error [operation_failed]: installation create on TARGET failed:` naming the port and the Installation that holds it, `log`; `missing project.version`; `deploy/project.toml:LINE:COLUMN: project.name:`; the file and the rule named |
| F11 | Durations: `timeout = "1m30s"` in a build and `timeout = "1m"` in `[prepare]` publish; `timeout = 900` | the first publishes; the integer is refused at `deploy/project.toml:LINE:COLUMN:` with `expected a duration such as "30s", "2m", "1h" or "1m30s"` |
| F12 | Prune: `release prune --keep 1 --dry-run`; the same without a terminal and without `--yes` | one line per entry; the second exits 1 with `not_confirmed` and changes nothing |
| F13 | The CI recipe of [recipes](guide/recipes.md#scripts-and-ci) on a copy of the Project without `.vsd/`, twice: the scope in `VSD_TARGET` and `VSD_INSTALLATION`, `--yes` on the deploy and the prunes | both runs publish and deploy the new Release with the settings file; no run creates `.vsd/context.toml` |
| F14 | A health check that never passes: publish it, deploy; then the working one, push with it and deploy | the first deploy exits 1 with `operation_failed` and `NAME is not ready: app of Release N did not become healthy` with what the health check said, the attention is set (`not ready` in the list), `show` has `wanted started`; the second deploys and clears it ([when Promote fails](guide/deploying.md#when-promote-fails)) |
| F15 | An optional config (`required = false`, in `configs` and `env_file`) on a copy of the single template: an Installation whose copy leaves it out is pushed and deployed; then the file is pushed and deployed | the first deploy succeeds and the container has neither the file nor its variable; after the push the deploy replaces the service, which has both |
| F16 | `vsd logs -i NAME --follow` started, then a request with a unique path to the Installation's port in the guest, then SIGINT | the request's line (the single template logs every request) is printed while it follows |
| F17 | `vsd doctor` on the suite's Target, as text and JSON; `vsd doctor -t vm-sudo/absent` | every fact (`server`, `linger`, `user manager`, `podman`, `quadlet`, `network`, `journal`, `store`, `free space`) `ok`; for the absent Store exit 1, `problem  store  Store absent does not exist`, `Error [host_problems]` on standard error |
| F18 | Named checks: a copy of the single template with three `[[checks]]` (`config` passes, `files` prints a colored line and exits 2, `token`), published and deployed without a terminal; `operation show` of the Check as JSON | the deploy exits 3; under `· check    runs 3 checks` come `├ ✓ config`, `├ ✗ files  exited with 2` and `└ ○ token  not run`, then `✗ check    files failed · 2 of 3 ran`; the error names `check "files"` and is followed by the output without escape sequences; JSON has `declared` with the three names and two runs |
| F19 | Networks of the Store: a Release that declares `edge` and `mon`; `network create`; Installations `shop` (on `edge` as `shop`), `blog` (on `mon` as `blog`), `caller` (on both) and `outsider` (on none); `shop` created before `edge` exists; `blog` asking for the name `shop` on `edge`; a new configuration of `shop`; `network remove` in use; `shop` detached; the removals | the missing network is refused at the creation; `caller` opens `http://shop:8080` and `http://blog:8080` and reaches the internet; `outsider` reaches neither the name nor either address of `shop`, and `blog` not the name; the second `shop` is refused by Prepare; a deploy of `shop` keeps `caller`'s container; the removal is refused while used; `installation set shop --network edge=false` shows the network as `not joined` and the name is gone; removing `caller` leaves both networks, removing the networks leaves none in Podman |
| F20 | A service without internet: a second service `inner` with `internet = false` next to `app`, its port published; deployed, then `vsd restart`; then the same without the mark; the removal | both times `app` and `inner` open each other by name, `app` reaches the internet, `inner` neither a name nor an address outside, and the published port of `inner` answers on the host; without the mark `inner` reaches the internet; the removal leaves no network of the Installation |
| F21 | `vsd exec` in a deployed service: a command with its user and exit codes, one that does not exist, 10 MB in and out, `vsd` killed while the command runs, `vsd restart` while one runs, `--history`, a stopped Installation | the exit code is the command's, 127 for a program that does not exist; the bytes come back the same; no process of the killed one is left in the guest; the one under the restart exits 125 and says that the service stopped; the history has the login and the ends and no word of the commands; the stopped service is refused with `vsd start` and `vsd run` |
| F22 | `vsd run` on a stopped and on a running Installation with a volume: exit codes, both outputs, the shared volume, the other services by name, a command that ignores TERM at `--timeout`, `vsd` killed while it waits, a second `run` meanwhile, `operation cancel` | the exit code is the command's, 124 at the limit; standard output and standard error stay apart; the service sees the file, and its name still has one address; the command goes on without its client; the second one is `busy`; no container is left |

## Stage 4: after something went wrong

`scripts/vm_suite_recovery.py` does what the guide says after a mistake or a loss.
Where the guide gives commands, the suite takes them out of its pages and runs them,
so a page that is wrong fails here.

| Case | What happens | Expected |
| --- | --- | --- |
| `edited_unit` | a line added to a unit file on the server; a deploy that changes nothing; a reboot; `vsd restart`; the deploy again | the deploy is refused before anything stops, names the service and the restart; the application answers all the time and after the reboot; the restart puts the file back and the deploy works |
| `failed_job` | the script of [recipes](guide/recipes.md#when-the-deploy-of-a-job-fails) with a Release whose check fails, then with one that never becomes ready (needs `jq` on the machine that runs the suite) | the first leaves the active Revision alone; after the second the earlier code runs again |
| `setting_after_rollback` | a rollback, then an edited setting is pushed and deployed; the same with an edit from before the rollback | the first push needs no option; the second is refused with the Release that runs, and `--release` sends it |
| `slow_recovery` | the database of web-postgres is killed and its next start answers nothing for 130 s | the same container finishes its recovery and the application answers |
| `lost_server` | a Store backup and a database dump, then an empty host; [Move to a new host](guide/operations.md#move-to-a-new-host) step by step | the Store has its ID, the volume its name, every row is there once and the application goes on |

## Which stages a change needs

`make vm-features` runs every check; the IDs say which of them a change
concerns and so which to read first.

| Changed | Stages |
| --- | --- |
| documentation only | none; 4 for the commands of [operations](guide/operations.md) and the CI script of [recipes](guide/recipes.md) |
| `vsdeploy-cli` rendering, help, output | 1, F1–F4, F10, F12, F21, F22 |
| `vsdeploy-workspace`: configuration copy, deploy | 1, 2a, 4, F9, F13 |
| `vsdeploy-workspace`: tickets, operations | 1, F7, F8 |
| `vsdeploy-client` (transport, session); `vsdeploy-workspace`: Remote profiles; `vsdeploy-setup` | 1, 2a, F17 |
| `vsdeploy-domain`: manifest; `vsdeploy-project` | 1, 2b, F10, F11 |
| `vsdeploy-protocol`, `vsdeploy-server-core` queries | 1, 2a, F4–F7 |
| `vsdeploy-server-core` pipeline, operations, Store | 1, 2a, 2b, 4, F14, F19, F21, F22 |
| `vsdeploy-backend-podman-quadlet`, `vsdeploy-backends` | 1, 2a, 2b, 4, F5, F6, F14, F15, F16, F19–F22 |
| `examples/` | 1, 2b, 4 |
| a release | `make verify` |

## Release qualification

Run these checks on a clean candidate commit. Record its SHA, binary versions,
archive SHA-256 and VM report paths in the handoff. Recheck the release commit
if review or the final version changes it. Use fresh guest credentials and the
runner's machine-ID and hostname checks for every lifecycle test.
[Build and VM commands](development.md)

1. Run `make verify` through stages 1, 2a, 2b, 3 (F1–F22) and 4. Inspect the
   reports for all five templates, update and rollback, refusal of a bad
   Check, volume ownership, interrupted publishes, Store restore, live logs
   and doctor. Also run `make advisories` with the current advisory database.
2. Run `make archive`. Verify the generated `.sha256` file with `sha256sum -c`
   from the archive's directory. Build the same commit again and compare the
   digest. Extract into an empty directory, run its `install.sh PREFIX` into a
   temporary prefix and invoke both installed binaries (`PREFIX/bin/vsd`,
   `PREFIX/libexec/vsdeploy/vsd-server`; a `-dev` version would be installed as `vsd-dev`). Verify their matching
   versions, with no `-dev` suffix, static linkage and architecture. Load each completion script from
   `PREFIX/share` in its shell and complete a subcommand and an option.
   Include `bash -n`, `zsh -n` and `fish --no-execute`. The offline Rust
   tests exercise bash and inspect the generated zsh and fish text.
3. Walk through install, first deploy, an update, a failed Check, a failed
   readiness, rollback, a stale push from a second working copy, and
   backup and restore, in a disposable VM with two environments. Follow only
   the README, the guide and `vsd help`, and fix any step that differs.
   Check the actual endpoints and the persisted test rows. Run `server
   upgrade` with compatible Store formats while an application runs, and
   compare runtime identity, data, history and private unpushed edits before
   and after.
4. Prepare a small synthetic fixture for future migration tests. In
   `fixtures/compatibility/`, supply a setup recipe and expected results that
   can be checked using the public CLI. Include multiple Releases and Revisions
   in the Store, successful and unsuccessful operations, and a negative Check.
   Include the local copy with an unpushed edit, context, tickets, manifest,
   Remote profile and representative CLI JSON. Recreate a running Installation
   in the guest with a known row in an owned volume. Keep its application dump separate from the
   Store backup. Restore and verify both against the expected identities,
   references and data. At release, keep the compact fixture bytes from the
   final binaries as versioned test inputs under `fixtures/compatibility/VERSION/`
   with their SHA-256, producing commit and format versions. A later fixture
   commit can point back to the immutable release tag. Use synthetic values.
   Keep credentials, VM disks and run logs out of the fixtures.
   Rehearse setup and restore, and capture the bytes, with
   `make vm-compatibility` on a fresh clone.
   The [recipe and expected results](../fixtures/compatibility/) describe the
   assertions and the run report.

Record any failed gate with its command, expected and observed result.

## Report

A run reports, per stage and per check: passed or failed, the duration, and
for a failure the command, the expected and the actual result, the error
document and the evidence the suites collect (operation log tails, units,
containers, images) or the runner gathered. It ends with the time of the
whole run, problems of the run itself (environment, flaky steps, missing
tools) and the commit it tested.
