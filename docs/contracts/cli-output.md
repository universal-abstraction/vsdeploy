# CLI output

**Current** (`crates/vsdeploy-cli/src/render/`). The
[guide](../guide/README.md) shows the forms by example.

## Format flag

`-o, --output FORMAT`, on every command that prints a result, as in
`kubectl`:

| Format | What |
| --- | --- |
| `text` (default) | the human form of the command's group (below) |
| `wide` | `text` with more columns and full IDs |
| `json` | the versioned JSON document (`--json` stays as its alias) |
| `id` | only the ID of the object the command created or chose, one per line; `-q, --quiet` is its alias |

Every format of a command consumes the same typed answer and makes the same
requests. Presentation flags select fields, layout and spelling locally. A list row includes the fields
used by its widest form. A terminal `Accepted` and a terminal `Status` use
the same server view builder, including the recorded outcome, applicable
detail or removal summary. Either finishes a waiting command immediately.

Lists also take `--columns NAME,…` (the column names of `wide`, in that order; case and the separator of words do not matter: `in-use` is `IN USE`; a name the list does not have is a usage error that names those it has)
and `--no-trunc` (full IDs in `text`). `vsd project bundle` writes its archive
with `--file FILE`.

`id` prints the object the command created or chose (a publish its Release,
`installation create` its Installation, Prepare its
Plan, a `show` its object, `store init|show` the Store, `project
init|scaffold` the Project), the rows of a list, the objects a prune
removes, and otherwise the operation's ID: of any `--no-wait`, of a command
that creates nothing (Check, Promote, start, stop, restart, removals), of
`operation show|cancel`, and of each step of `deploy` or `rollback` in
order. A command
without one (`logs`, `operation log`, `config pull|edit`,
`project check|files|bundle`, `context`, `server`,
`version`, `doctor`, `status`, `remote`) refuses `-o id` and `-q` as a usage error before it runs.
`doctor` prints its report (a header, then `ok` or `problem`, the fact and
what was found, one line each; in JSON the findings with `fact`, `ok` and
`detail`) and exits 1 when a finding is a problem, with `Error
[host_problems]` on standard error in text and no second document in JSON.

**One global option.** `-C DIR` changes into `DIR` before anything is read,
as `git -C`, and may be written before or after the command. The output
options belong to the commands they change and are written after the
command (`vsd release list --json`, not `vsd --json release list`); a
command that has no use for one refuses it as an unknown argument: `-o` and
`--json` on every command that prints an answer (`-o` offers `id` only where
IDs are printed; `remote example` prints a file and takes none),
`-q` on commands that print IDs (the list above), `--columns` on lists,
`--no-trunc` where text abbreviates IDs. The rules are
`crates/vsdeploy-cli/src/options.rs`; the scope options `-t` and `-i` are
the [CLI arguments](cli-arguments.md) contract. `-h`/`--help` works
everywhere, `--version` on `vsd` itself.

## Streams, terminal, color

- Standard output carries only the result; progress, hints and warnings go to
  standard error, so `-o id` and redirection stay clean.
- Before a mutating command changes anything it prints one line on standard
  error, in every format: what it acts on, and where each value came from
  that was not written (`deploy of prod/main/app/web (context) ·
  Revision #5 · Release 7 (1.2.0)`). A question
  ([confirmation](cli-arguments.md#confirmation)) is asked there too, and
  only on a terminal.
- `vsd: cannot record the context: …` and `vsd: the context is not used: …`
  are warnings: the journal of the working copy could not be written or
  read, and the command goes on ([decision 31](../decisions.md#d31-the-local-context-of-a-working-copy)).
- What an operation's outcome did to this machine's state is said when the
  outcome is learned, by the command that waited or a later `operation
  show` or `operation list`: `vsd: the
  ticket of operation ID could not be updated: …`. The files under `.vsd/config/` are not such
  state: a command compares them with what is installed when it uses them. One that brought
  some up to date names them (`Updated here to what web has installed: app.env`), and one that
  switched to a version without the files edited here says so (`Edited here and not installed: …`,
  with the two commands). A publish
  ends with `Next: vsd deploy --release 6`, with `-t` and `-i` where the context
  alone does not name that Installation. A `deploy` or `prepare` of
  the directory's code says which it is (`Takes the code here: Release 5 (1.0.1), main 3f2a1bc4, 2
  files not committed`, `a new Release` when none has it, `not in Git` without a commit,
  `Git did not say of which commit` when it took over ten seconds). None of them changes the
  exit code: the server's answer stands.
- `vsd: the session did not end cleanly, after the answer below was
  received: …` is a warning too: the answer is printed and decides the exit
  code.
- An installed config file that has the `CHANGEME` of an example is named with its line by a `deploy` or
  `prepare` that compares the files here (not with `--revision` or `--allow-unpushed`, and not outside of
  the Project's directory). A new or edited one is an error (`example_value`) unless the command has `--allow-changeme`.
- Control sequences of an application (colors, cursor movement, titles) are taken out of
  `vsd logs` when standard output is a terminal, so a log line cannot redraw the screen. A
  file or a pipe gets the text as the application wrote it.
- A reader that goes away (`vsd logs | head`) ends the command quietly with exit code 141,
  what a shell reports for a program ended by `SIGPIPE`. An operation that was sent goes on at
  the server.
- `vsd exec` and `vsd run` pass the output of the command on: its standard output on standard output, its
  standard error on standard error, nothing added to the first. `exec` passes on every byte. `run` prints
  text from the operation log: what is not UTF-8 is replaced, control characters but tab become spaces, and
  when the log is full (16 MiB) the output stops and standard error says so. The line that says where they act is
  printed only when standard error is a terminal, because a program that reads it wants the
  command's; for `run` it names the Release too. When a newer Release is published, `run` says on
  standard error which one it runs in, always. With `-o json`, `run` prints the outcome alone; the output stays in the log.
- Color and redrawn lines only when the stream is a terminal, `NO_COLOR` is
  unset and `TERM` is not `dumb`. Otherwise every line is final when printed. Redrawn lines fit
  the width the terminal has at that moment.
- `logs --follow` and `operation log --follow` print lines as they come and refuse `-o`.

## IDs and times

- `text` shows an ID by its first 8 hex digits, which can be typed back; a Revision is named by its number
  ("Revision #3"), a Release by its number and version ("Release 5
  (1.0.1)"); `wide` adds the ID
  ([decision 27a](../decisions.md#d27a-object-references-prefixes-resolved-in-scope-before-submitting)).
  A Release and a Revision are also typed by their number, without the `#`:
  `--revision 3` ([decision 35](../decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)).
  `wide`, `json`, `id` and `--no-trunc` show full IDs. With `--no-wait -o id`
  the ID is the accepted operation's.
- Every argument that takes an ID also takes a prefix of 4 to 32 hex digits;
  dashes are ignored and case is folded. Where a Release or a Revision is
  named, 1 to 7 decimal digits are its number instead. It is
  resolved in the command's
  scope: the Project's Releases and operations, an Installation's Revisions
  and Plans, the Installations of the Project by name or ID; a local ticket
  for `operation show|cancel`. A prefix that matches nothing is `not_found`;
  one that matches several is `ambiguous_prefix`, listing up to 10 matches
  with their whole IDs (`.error.candidates` in JSON):

  ```text
  Error [ambiguous_prefix]: 2 Revisions match '9f3e1a2b'. Use a longer ID
    9f3e1a2b-4c71-4d2e-8a10-55c3e0f1b2a7  Revision  created 2026-11-19T10:02:11.000Z
    9f3e1a2b-77d0-4b9c-9e33-0a6f2c4d8e15  Revision  created 2026-11-16T08:40:57.000Z
  ```

  A name never looks like a prefix (hex digits and dashes only, 4 or more
  digits), so names and IDs are never confused. A name finds only an
  Installation that is not removed; an ID or prefix also a removed one.
  Git revisions and digests keep their own syntax.
  Scripts use full IDs: a prefix unique today can match more objects later.

- `text` shows times relative to now ("2 hours ago"); `wide` shows RFC 3339
  to the second, `json` with milliseconds.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | the command did what it was asked |
| 1 | it did not: an error, a refusal, a failed operation, an unreachable server |
| 2 | the command line is invalid: nothing was read, asked or changed. With `-o json` in it the answer is an error document with the code `invalid_input` |
| 3 | a Check ran successfully and reported a failed check, including as a step of `deploy` or `rollback`, or when waiting for that Check by ID |
| 130 | Ctrl-C or SIGTERM ended the local wait. Report the current operation ID and how to follow it; while the submission was being sent, say that the server may not have received it (`submission_interrupted`); while the command's content was being put, say that nothing was submitted (`upload_interrupted`); while the sources were captured or `[prepare]` ran, say that nothing was published (`interrupted`). Between two operations of a command, or at its question, say what ran before; nothing else is submitted but the removal of a Revision the command made, as after a "no". A second one ends vsd at once. While an editor that vsd started runs, Ctrl-C is the editor's |
| 141 | nobody reads the output any more (`vsd … \| head`); nothing is printed about it |

`vsd exec` and `vsd run` exit with the code of the command they ran. What they say themselves stays out of the
way of the codes a program commonly uses:

| Code | Meaning |
| --- | --- |
| 124 | `run`: the command was ended at its time limit |
| 125 | vsd did not do it: any error of the table above that is 1 there, a lost connection, a command that ended with its container |
| 2 | the command line is invalid; nothing ran |
| 130 | `run`: Ctrl-C ended the wait; the command goes on |
| 141 | `exec`: standard output was closed by its reader |

`operation show --wait` of a `run` whose command failed exits 3 (`command_failed`), as for a
negative Check: the operation did its work, the command did not.

`json` documents carry the same outcome; the exit code never contradicts them.

A plain `operation show` reports success when it reads the state.
`operation show --wait` reports the terminal outcome. `--no-wait` reports
whether submission was accepted, even if a final state is already available.
Prepare and Promote report 0 on success and 1 on refusal or execution failure.

## Errors

Human diagnostics on stderr are plain on purpose. For an operation that failed the first line
says how the Installation is now and why, the output that explains it follows as a quoted
block, and the lines below are what to do, with commands that can be pasted. An
operation's ID is there once, in its `log` line. `Error [code]` is red on a terminal. In
JSON mode stdout carries one versioned document, also on error; its
`message` is the first line with the reason. A negative Check includes its
typed result and failed check ([below](#a-check-in-json)). A prune's `applied` says whether its removals
ran: `false` for `--dry-run` even when nothing would be removed, `true` for a
prune that ran, also with nothing to remove.

```text
Error [operation_failed]: production is not ready: api of Release 4 (1.3.0) did not start

  api says:
    listening on 8080
    Traceback (most recent call last):
      File "/app/app.py", line 4, in <module>
        import nosuch
    ModuleNotFoundError: No module named 'nosuch'

  go back    vsd rollback -i box/main/app/production
  or         fix the code and deploy again
  or         vsd start -i box/main/app/production, if the cause was outside of it and is gone
  now        api is down, db runs; nothing starts after a reboot until `vsd start -i box/main/app/production`
  log        vsd operation log 5970cd17-6f0e-4f0c-9d6c-0a3f4f1c2b7e
Error [operation_failed]: nothing changed on web: this deploy would replace db, which project.toml protects (on_change = "confirm"): its image changed
  allow it   vsd deploy --restart db -i box/main/app/web
  log        vsd operation log 3f9c2a1b-4c71-4d2e-8a10-55c3e0f1b2a7
Error [project_configuration]: the Project's manifest is incomplete
  missing    project.version
  try        complete deploy/project.toml, then vsd project check
Error [project_source]: the Project cannot be published as it is
  problem    config/.env cannot be published: an .env file is private unless it ends with .example; list it in [sources] allow if it is meant to be published; exclude it in [sources] of deploy/project.toml
  problem    web is a directory; to publish its files, write "web/**" in [sources].include
Error [busy]: staging is busy with another operation, started 12s ago
  wait       vsd operation show 0a83a184-e57a-4f7c-9380-0a2a7179f550 --wait -t box/main
  or         vsd operation cancel 0a83a184-e57a-4f7c-9380-0a2a7179f550 -t box/main
Error [unpushed_changes]: app.env was edited here and not on web on box/main, and nobody is asked whether that goes along
  try        vsd deploy --yes --with-edits -t box/main -i web, which takes them along
  or         vsd deploy --yes --allow-unpushed -t box/main -i web, which leaves them here
Error [not_found]: no Revision 3f9c2a1b in this Installation
  taken      the Installation from the context (@7)
```

Problems of the manifest or of the sources that are found together get a
`problem` line each; the JSON `message` joins them with `; `. A result that
shows a complete manifest names its advice `warning`. In JSON they are
`problems` and `advice`; one of the two is always empty.

| The first line | When |
| --- | --- |
| `X is not ready: api of Release 4 (1.3.0) did not start` | the new version is installed and does not run as it should |
| `X runs as before: …` | the deploy ended before it stopped anything |
| `X was not deployed: …`, `X stays stopped: …` | the same, when no version was installed or it was stopped |
| `nothing changed on X: …` | the same, when a service of X did not run before either, when the deploy ended before it was known what runs (Prepare refused it), or a refused change of the installation config |
| `DESCRIPTION failed while PHASE: …` | any other operation, named by its command, Installation and Target; a refusal before any phase, such as a taken host port, has none |

An interrupted operation or one with an unknown outcome says what that means. A quoted block is
`api says:`, `the health check of api exited with 7:` or `the build of app says:` with at most
12 lines of 200 characters, for at most 4 services; it is the server's typed `symptoms`
([protocol](protocol.md#queries-of-the-deploy-family)), not text the CLI looks through. The rows:

| Row | Meaning |
| --- | --- |
| `go back`, `or`, `try` | the way back, and the way forward |
| `allow it` | the command as it was typed, with the option that allows what was refused and the Installation's whole address |
| `now` | which services are down and which run, and that a reboot starts nothing |
| `why` | the reason, when the first line does not have it |
| `log` | the command for the whole log |

`try`
says what to run next and `or` another way; both come from one place in the
CLI (`render/advice.rs`), by what the error is and not by its text. A rule
that refuses names the way on itself, as a typed `Remedy` of the domain
(`AllowDowngrade`, `{"CreateNetwork": "edge"}`); the CLI writes the command or
option for it (`render/remedy.rs`), and the JSON error has it as `remedy`. A
command there is whole where the error knows its place: it has `-t` and `-i`, or
a whole ID, so it acts on what the error is about whatever the context is. `taken` lines, and `taken` in the JSON error,
say which values of a command came from the context or the environment when
the server did not find what the command names (`not_found`,
`ambiguous_prefix`): one of them may be stale. Where a command acts is
decided before the server is asked; its errors are `target_not_selected`,
`project_not_selected`, `installation_not_selected`, `object_not_selected` and `context` (an `@`
form that names no entry, a journal recorded for another Store), and a
question that could not be asked is `not_confirmed`. The finished steps of a stopped `deploy` were printed above; the step that failed says
in short why (`api did not start`, `db needs a confirmation`).

A reference that does not resolve ends the command before any ticket is
written or anything is submitted.

### The end of a command

```text
vsd: the command in app exited with 7; its log: vsd operation log 3f9c2a1b-4c71-4d2e-8a10-55c3e0f1b2a7
```

`run` ends with this line on standard error when the exit code is not 0; `exec` adds nothing, since the command said
what there is to say. In JSON a `run` whose command failed is an `error` with the code
`command_failed` and the `operation`, whose `state.Succeeded.result.Ran` has `service` and `end`:
`{"Exited": 7}` or `"TimedOut"`. A `run` that succeeded is `.result.operation`. Both have
`detail.Ran` with the `revision` and the `release` the command ran in.

### Lost connections

A lost connection ends the command ([decision
56](../decisions.md#d56-a-lost-connection-ends-the-command)), and Ctrl-C ends it
the same way. The error says how far the command came:

```text
Error [wait_lost]: deploy stopped: the wait for check of box/main/app/web was cut off: the SSH connection was lost
  operation  c0064593-40c3-4dc1-b524-d748f241533f (accepted 2026-12-25T22:01:05.494Z; when last seen it is running check 1/1 app)
  left       the check goes on at the server; the Promote was not started and nothing runs differently
  try        vsd operation show c0064593-40c3-4dc1-b524-d748f241533f --wait
  then       once it passed, `vsd promote -t box/main -i web --plan 7d2f4c1e-0a53-4b6f-9a7e-2c81d5e0b934 --restart app` runs it
```

| Line | Meaning |
| --- | --- |
| `operation` | the operation that was running, with its last known state |
| `left` | for `deploy`, `rollback` and `installation set`: whether the Promote was started, and what the finished steps left. After a refusal before anything stopped the version stays prepared ([decision 69](../decisions.md#d69-what-was-refused-waits-as-the-prepared-version)); one that could not be prepared is removed again |
| `go on`, `drop it` | the commands for a version that was refused and stays prepared: its Check and its Promote, or `vsd prepare --drop` |
| `try`, `then` | the command that finds out, and the one that goes on |
| `or` | what to do when the server never got the operation |

| Code | Exit | What is known |
| --- | --- | --- |
| `transport` | 1 | the server was not reached, or the connection ended during a request that changes nothing |
| `submission_not_sent` | 1 | the operation was not sent and did not start |
| `submission_unknown` | 1 | the operation was sent and no answer came |
| `wait_lost` | 1 | the operation was accepted and goes on; or its worker is gone and the server cannot record that, which the message says |
| `submission_interrupted` | 130 | Ctrl-C while the operation was sent: as `submission_unknown` |
| `wait_interrupted` | 130 | Ctrl-C while waiting: as `wait_lost`; between two steps or at a question nothing was running |

In JSON these errors carry `target`; those that name an operation carry
`operation` with its last known state, or `operation_id`, or both. The steps of a chain
that finished are in `steps`.

### A Check in JSON

A Check that ran is an operation that succeeded, whatever its verdict. Where its
operation stands depends on the command and the verdict:

| Command | Every check passed (exit 0) | A check did not pass (exit 3, `check_failed`) |
| --- | --- | --- |
| `vsd check`, `vsd operation show ID --wait` | `.result.operation` | `.error.operation` |
| `vsd deploy`, `vsd rollback` | the step of kind `Check` in `.result.steps` | `.error.operation`, and the last of `.error.steps` |

A plain `vsd operation show ID` reads the state, so it answers `.result.operation`
and exits 0 for both. In the operation, `.detail.Checked` has `passed`,
`declared` and `runs`; the `outcome` of a run is `"Passed"`, `{"Exited": {"code":
2}}`, `"Signalled"` or `"TimedOut"`; `name` is `null` in records of 0.8.0. The checks that did not
pass, after any of these commands:

```sh
vsd deploy --yes -o json > deploy.json
jq -r '[.error.operation, .result.operation?, (.result.steps[]?.operation)][]
  | .detail.Checked? // empty | .runs[] | select(.outcome != "Passed")
  | "\(.name // .service): \(.outcome | tojson)"' deploy.json
```

## Forms by group

**Operations** (`release publish`, `prepare`, `check`, `promote`, `deploy`,
`rollback`, `start`, `stop`, `restart`, `installation create|edit|set|remove`,
`config apply`, `release remove`, `revision remove`, `network create|remove`,
`operation cancel`): one line
per finished
operation of a chain, then the command result. The client's existing wait
loop publishes typed state changes to an optional observer. The CLI starts a
spinner only after two seconds of waiting for that operation and an observed
work phase (for example building images or waiting for readiness).
`Accepted` and the common `Recording` phase alone do not trigger it. A fast
operation prints its result immediately. Each animation tick redraws stderr
locally, with the time since the operation was first seen (`⠋ waiting for
readiness  12s`). In plain output, an observed eligible phase gets at most one final
line. On success the CLI clears transient phase lines. On failure it keeps
the observed context and identifies the failing step. Polling can skip short
phases. A disconnect reports the last known state and ID.

`deploy` submits Prepare, Check and Promote in order; `rollback` submits the
copy of the Revision first ([decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)). Each accepted step has its own ID and
ticket and appears in the result even if a later step fails. After a negative Check the chain ends with two accepted steps. Ctrl-C
detaches from the current accepted step and ends the client-side chain.
The `try` line gives `vsd operation show FULL_ID --wait` with the ticket,
which also works outside the Project.

```text
$ vsd deploy -i staging
deploy of box/main/app/staging (context) · Revision #3 · Release 5 (1.0.1)
  ✓ prepare  replaces api, keeps db           3.0s
  ✓ check    2 checks passed                  5.0s
             ├ ✓ migrate                      3.1s
             └ ✓ worker                       1.9s

Deploy of box/main/app/staging: Revision #2 → #3
  CHANGES  NOW        AFTER
  Release  4 (1.0.0)  5 (1.0.1)

  SERVICE  ACTION     WHY
  api      replaces   image

  Down during the switch: api
  Keeps running: db

Continue? [y/N] y
  ✓ promote  replaced api, kept db           12.0s

staging runs Revision #3 · Release 5 (1.0.1)
```

The first line is what the command acts on. Between Check and Promote comes
[the plan table](#the-plan-table); the question follows it only when the
command asks ([confirmation](cli-arguments.md#confirmation)).

```text
$ vsd rollback -i staging --yes
rollback of box/main/app/staging (context) · to Revision #2 · Release 4 (1.0.0)
  ✓ revision copy  Revision #4, a copy of #2        0.1s
  ✓ prepare        replaces api, keeps db           3.0s
  ✓ check          2 checks passed                  5.0s
                   ├ ✓ migrate                      3.1s
                   └ ✓ worker                       1.9s

Rollback of box/main/app/staging: Revision #3 → #4 (copy of #2)
  …

  ✓ promote        replaced api, kept db           12.0s

staging runs Revision #4 · Release 4 (1.0.0)
```

Durations end in one column, for the step lines and the lines under them.

An empty line stands between the blocks: what was prepared and checked, the plan,
the question with the Promote after it, and the outcome, which is the result or the
error. The empty lines are on standard error, so standard output has the result alone.

### The plan table

`deploy`, `rollback` and `promote` show on standard error what the Promote is
about to do, before it stops anything. The table is the same for every command that
runs a Plan, with a question and without one, so the log of a script has it
too. With `-o json` and `-o id` it is shown only before a question.

```text
Deploy of box/main/app/web: Revision #6 → #7
  CHANGES        NOW             AFTER
  Release        2 (1.3.0)       3 (1.4.0)
  Port app.http  127.0.0.1:3457  0.0.0.0:3457
  app.env        as in #6        changed

  SERVICE        ACTION          WHY
  app            replaces        image, app.env, port http
  db             replaces        image (allowed by --restart)
  worker         restarts        needs app
  legacy         stops           not in Release 3

  ! Port app.http will be open to other hosts: 0.0.0.0:3457
  ! Stops for good: legacy
  Down during the switch: app, db, worker

Continue? [y/N]
```

- **What changes** against the version that runs: the Release (`same code`
  when it is the same one), then only the ports, networks and configuration
  files that differ. When the code came from the directory, `Code` has the branch, the commit and how many
  files are not committed. A port without a host address is `closed`. Of a file
  the table says which Revision has it, or `changed`, `new` or `none`, never
  what is in it. Another `command` or backend setting of a service, such as
  `container.Entrypoint`, is shown before and after as `project.toml` has it
  (`not set` when it has none).
- **Every service the Promote touches, and why:** `image`, the names of its
  changed files, ports and networks, `project.toml` when its section there
  changed, `needs app` for one that only waits for another, and `how vsd
  runs it` when nothing of the Project changed, as after an upgrade of vsd.
- **`!` marks what is easy to regret:** a port that opens to other hosts, a
  service that stops for good, older code over newer (published before it, from
  an earlier commit or with a lower version), code a rollback left, an older Release, whose volumes
  keep the data they have now, and config files a rollback brings back beside such
  volumes.
- **`Same code as now`** under the table of a rollback names the command for the
  Revision that ran last with other code.
- **Last, next to the question, what goes down.** Services that keep running
  are one line, and a number when there are more than six. After `vsd stop`
  every service starts, and the table says that. A service the Plan keeps but that does not run now
  is not among those: `Not running now, and this starts it: app`.
- Networks that are joined also name who is there already: all members
  reach each other.
- On a narrow terminal the last column breaks into lines; when that is not
  enough, every row becomes a few short lines. Without a terminal no line is
  broken.

### The Check step

The Check step shows every check the Release declares, by its name
([manifest](project.md#manifest-schema-4)) and in the order the checks run,
on lines that hang under the step's text. A check that passed is one short
line; one that did not pass says how it ended; the checks after it, which a
Check does not run, are listed as `not run`. A Release without checks passes
the step and says so:

```text
  ✓ check    no checks declared · passed
```

On a terminal, after two seconds the step shows which check runs and for how
long, and redraws as each check ends:

```text
  ⠙ check    3/3 token
             ├ ✓ config                       0.9s
             ├ ✓ files                        0.7s
             └ ⠙ token                          1s
```

When the Check ends, the step line says how, and the lines stay:

```text
  ✓ prepare  keeps app                        0.0s
  ✓ check    3 checks passed                  2.7s
             ├ ✓ config                       0.9s
             ├ ✓ files                        0.7s
             └ ✓ token                        1.3s
  ✓ promote  kept app                         0.0s
```

A check that does not pass (exit 3). The error names the check, and what
the failed check printed follows it once, cleaned (below): its newest 20
lines, with `… 14 earlier lines: vsd operation log ID` above them when
there were more. A check that ran out of time keeps what it printed until
then; one ended by a signal says `ended by a signal (a memory limit?)`:

```text
  ✓ prepare  keeps app                        0.0s
  ✗ check    files failed · 2 of 3 ran        1.5s
             ├ ✓ config                       0.9s
             ├ ✗ files  exited with 2         0.7s
             └ ○ token  not run

Error [check_failed]: web runs as before: check "files" failed (exited with 2)
  credential-master: the file is missing or empty.
  It encrypts the groups' model keys. Create it with:
    openssl rand -base64 32 | tr '+/' '-_' > .vsd/config/box/main/web/credential-master
  then run: vsd config apply
  log        vsd operation log dc42f6d6-4101-454d-babc-950bede3ec99
```

Other endings read `✗ token  timed out after 60s` and `✗ token  ended by a
signal (a memory limit?)`. What checks that passed printed is shown only with
`--verbose` (`deploy`, `rollback`, `check`), after the step, as `output of
config:` and its lines.

Without a terminal nothing is redrawn and every line is printed once, when it
is known: the step's first line says how many checks run, each check's line
follows when the check ends, and the step line comes last:

```text
  ✓ prepare  keeps app                        0.0s
  · check    runs 3 checks
             ├ ✓ config                       0.9s
             ├ ✗ files  exited with 2         0.7s
             └ ○ token  not run
  ✗ check    files failed · 2 of 3 ran        1.5s

Error [check_failed]: web runs as before: check "files" failed (exited with 2)
  credential-master: the file is missing or empty.
  …
```

A standalone `vsd check` prints its result line on standard output and a
line per check under it, two spaces in and without the tree guide; a
Check that did not pass lists them under its error instead. `vsd operation
show` of a Check lists them under `Checks`, the same way:

```text
$ vsd check
Check of Plan 26525311 passed · 1 check
  ✓ app                            2.8s
```

The lines come from
the runs the server records as each check ends ([decision 40](../decisions.md#d40-a-check-is-named-recorded-as-it-ends-and-shown-when-it-fails)),
so a Check that failed, was interrupted or still runs shows the checks that
ended, also after its Plan was removed (then only the checks that ran are
known). In JSON, `detail.Checked` (or `detail.Checking` before the Check
succeeded) carries `declared`, the names of every check, and `runs`: per
check that ran its `name`, `service`, `command`, `outcome`, `duration_ms`,
`output` and `output_cut`.

**Cleaned output.** A check's output is the application's text, so it is
cleaned before it is stored: terminal control sequences (colors, cursor
movement, titles) and every other control character except newline and tab
are dropped, and bytes that are not UTF-8 are replaced with `�`. Only the newest
4 KiB are kept (`output_cut` says when more was printed); the whole output is
in the operation log. Text and JSON carry the cleaned text. It is printed on
standard error, with the error, never on standard output.

A standalone operation prints a single result on stdout, for example
`Network edge created on box/main`:

| Operation | Line |
| --- | --- |
| publish | `Release 5 (1.0.1) published on box/main · 9f3e1a2b · built api · reused db` |
| `installation create` | `Installation staging created on box/main · 4c71d2e8` |
| `network create`, `network remove` | `Network edge created on box/main`, `Network edge removed on box/main` |
| `installation set`, `installation edit` | what a deploy prints; without a deploy `Revision #4 made for staging · Release 5 (1.0.1) · port web.http: 127.0.0.1:8080 → 127.0.0.1:8081` |
| `config apply` | what a deploy prints; with `--no-deploy` what a prepare prints. In `operation show`: `Revision #3 made for staging · Release 5 (1.0.1) · app.env, db-password` |
| the copy a rollback makes, in `operation show` | `Revision #6 created on staging as a copy of Revision #4 · Release 4 (1.0.0)` |
| prepare | `Plan 1a2b3c4d prepared for staging · Revision #3 · Release 5 (1.0.1) · replaces api, restarts worker, keeps db · publishes 127.0.0.1:8080` |
| check | `Check of Plan 1a2b3c4d passed · 2 checks`; no checks: `Check of Plan 1a2b3c4d passed · no checks declared`; not passed: `Check of Plan 1a2b3c4d failed · files exited with 2 · 2 of 4 checks ran` |
| promote, start, restart | `staging runs Revision #3 · Release 5 (1.0.1) · replaced api, restarted worker, kept db`; a start names the services that ran before: `… · already running: api, db` |
| stop | `staging stopped` |
| removals | `Release 4 (1.0.0) removed · 2 images freed`, `Revision 77d0e1f2 of staging removed · Release 4 (1.0.0)`, `Installation staging removed · 3 Revisions, 1 volume` |
| `operation cancel` | `Cancel recorded for prepare 3f9c2a1b; it stops at its next step`; a promote or restart adds `, which may leave the application stopped` |

A Check's line, as a result, as a step and in `operation show`, is the
outcome recorded with the operation. Only a completed Check has a verdict;
a failed (also cancelled), interrupted or unknown one shows its state and
reason.

A service that did not end on its stop signal and was killed after its stop
grace period (the operation's `notices`) has a line of its own, under the step
of a chain, under the result of one command, also of one that failed, and in `operation show`:

```text
! worker did not stop by itself and was killed after 10s; handle SIGTERM or set RunInit
```

What a deploy does to each service is the Plan's recorded effects ([decision 37](../decisions.md#d37-a-deploy-records-what-it-does-to-each-service)), by
action in this order: `replaces` (it stops and starts in its new form),
`restarts` (it stops and starts as it was: a service it depends on changes,
or the command is `restart`), `starts`, `stops`, `keeps`; once done
`replaced`, `restarted`, `started`, `stopped`, `kept`. These words exist only
here. `wide` adds why to each service where the reason says more than the
action: `replaces api (image and configuration), restarts worker (a service
it depends on changes), starts cache (new), stops cron (dropped by the
Release)`. JSON carries the typed effect of each service, `{"action":
"Replace", "cause": {"Difference": {"Changed": {"image": true, …}}}}`.

A removed Revision is named by its ID: the removal's record has no number.
An operation that has not succeeded (`operation show` without `--wait`)
prints its command, ID and state. With `--no-wait` an operation prints the
accepted operation's ID and the recovery hint with the whole ID.
A
Promote that failed or was interrupted once it began to stop the application
adds `installed`, `try` and `or` lines to its error: what is installed now and
the ways on. Before the switch that is `vsd start`, which runs the earlier
version again; after it, going back (`vsd rollback`, unless
the Installation ran nothing before), fixing forward, and `vsd start` for a cause outside of the version. A restart or stop that ended while it
stopped the application adds `try`.

**Prune**: on a terminal what goes and what stays, by number and age
(`Release 4 (1.0.0), published 3 days ago`), and the question on stderr; then
the result in two blocks, one line per entry (`Would remove …` and `Keeps …`
with `--dry-run`). A kept entry says why: `active`, `prepared`, the Revisions that use a
Release, or `within --keep`; `wide` adds the IDs:

```text
Removed 2 Releases, oldest first:
  3 (0.9.0)
  4 (1.0.0)
Kept 2 Releases:
  6 (1.2.0)  within --keep
  5 (1.1.0)  production #5, #7
```

When Revisions use every Release, `--keep` decides nothing. If two Releases or more
are used only by old Revisions of one Installation, the answer says how to free some:

```text
Nothing to remove: Revisions still use all 3 Releases
  6 (1.2.0)  production #8
  5 (1.1.0)  production #5, #7
  4 (1.0.0)  production #2
To free some, remove old Revisions first:
  vsd revision prune --keep 1 -t box/main -i production
```

**Lists** (`release`, `installation`, `revision`, `operation`, `network`): a table,
newest first, networks by name.

`installation ls` defaults to all non-removed Installations in the selected
Project and Target. The client library follows the server's bounded pages,
sorts the collected rows by creation time descending and full ID ascending
for ties, then applies any explicit `--after NAME` and `--limit N`. A
named anchor must occur in this ordered result. The next CLI anchor is the
last displayed name when more rows remain. Wire continuation stays internal.
Creation time comes from the creating operation's committed finish time.
`SINCE` continues to describe the last change to the running state. The planned
TUI will use the same ordered rows.

| List | `text` columns | `wide` adds |
| --- | --- | --- |
| `release ls` | RELEASE (its number and version, `6 (1.2.0)`), SOURCE, PUBLISHED, IN USE (Installations: `(active)`, `(prepared)`, `(revision)` when only a Revision uses it) | ID, PACKAGE, CREATED BY, ARTIFACTS |
| `installation ls` | NAME, ACTIVE (Revision · Release), STATE (observed now: running, running with N unhealthy, starting, not ready, degraded N/M, stopped, failed, not deployed, unknown), WANTED (what the last start, stop or Promote asked: started, stopped), SINCE, ATTENTION (what is wrong: `api keeps failing`, `web is stopped but should run`) | ID, CREATED, PREPARED (Plan), BASELINE (the Release sequence a Promote is compared with); ATTENTION with the reason of the failed operation |
| `revision ls` | #, RELEASE, CHANGES (against the one it was made over: added, changed, removed configs, `Release 3 → 4`, each port or network that differs as `port web.http: 127.0.0.1:8080 → 127.0.0.1:8081`; `first`; a copy shows `copy of #N` instead), CREATED, STATUS (`active`, `prepared`, `ran before`, `did not start` or what else kept its newest Promote from success, `never ran` for one nobody switched to) | ID, CONFIGS, PORTS, NETWORKS (`edge is proxy`, or `edge` for a network of the same name), BASE, CREATED BY |
| `operation ls` | one row per command, whose operations are `command.steps` in JSON: OPERATION (the one that says how it ended), COMMAND (what was typed: `deploy`, `rollback`, `run`), INSTALLATION, WHAT (`#6 → #7, Release 3 (1.2.0)`, or how many a prune removed), RESULT (`done`, `failed: app keeps failing`, `check failed`, `not promoted`, `command failed: exited with 7` for a `run`, or the state of an unfinished one), STARTED, TOOK; `--steps` has a row for every operation; then apart the tickets of this machine the server has no record of (TICKET: not received, refused with `--all`) | SENT FROM (here, elsewhere), ERROR, ACCESS, SERVER VERSION |
| `operation ls --local` | OPERATION, KIND, TARGET, STATE (pending, accepted, refused), CREATED | ATTEMPTS, STORE |
| `network ls` | NAME, STATE (active, deleting), CREATED | ID |
| `remote ls` | REMOTE (the file's name), HOST, USER, ACCESS (`sudo as vsd`, `direct`), STORES, PROBLEM (why a profile cannot be used; it is a row like any other, and the exit code stays 0) | PORT, SERVER BINARY, FILE |
| `context ls` | @ (the entry's serial, typed as `@N`), TARGET, INSTALLATION, RELEASE, REVISION, OPERATION; the first row is the current context | STORE, INSTALLATION ID, RELEASE ID, REVISION ID |

A missing value is `-`. When more rows remain, standard error says how to
see them: every list continues with `--after ROW`, where `ROW` is what the
first column names for the last row (`More: --after 4`, `More: --after web`;
a Revision's number without its `#`, an operation's whole ID). A server page
holds at most its limit of rows and no more than fit in half a message
frame, so a page of large rows is shorter and says so the same way.

`project files` prints one path per line.

**Details** (`release show`, `installation show`, `revision show`,
`operation show` with where it was sent from, `store show`): a header line with name, ID and Target, then
"key value" lines, then small tables (services, artifacts, configs,
resources). A deploy that failed is quoted above the services as its error did. Under the services of `installation show`, one line per
service whose health check fails (exit code, streak, what it printed) or
whose last run ended badly; `wide` adds MEMORY, TASKS and LAST EXIT. A service on a network of the
Store adds the column NETWORKS (`edge as shop`). `installation show` has every port and
network of the installation config in its line `config` (`port web.http:
127.0.0.1:8080, network edge: proxy`), also a closed one and one nobody
answered. `network show` lists the
members: SERVICE, PROJECT, INSTALLATION (`main (prepared)` before the Promote
that joins it) and NAMES.

**Status** (`status`): the address and how it is, then only the lines there is something to
say in.

```text
$ vsd status
box/main/app/web  running
  version       Release 5 (1.0.1) · Revision #3, started 2 days ago
  address       127.0.0.1:8080
  not deployed  Release 6 (1.1.0)
  local files   app.env, edited and not installed
  send them     vsd config apply -i box/main/app/web
```

```text
$ vsd status
box/main/app/web  not ready: api keeps failing
  version      Release 6 (1.1.0) · Revision #4
  api          exited with 1, restarted 2 times
               ModuleNotFoundError: No module named 'nosuch'
  address      127.0.0.1:8080
  go back      vsd rollback -i box/main/app/web
  reboot       nothing starts after a reboot until `vsd start -i box/main/app/web`
  local files  no edits
```

```text
$ vsd status
box/main/app/web  running
  version       Release 5 (1.0.1) · Revision #3, started 2 days ago
  address       127.0.0.1:8080
  prepared      Release 6 (1.1.0) · Revision #4, prepared 3 hours ago, its check passed
  switch to it  vsd promote -i box/main/app/web
  drop it       vsd prepare --drop -i box/main/app/web
  local files   no edits
```

The first line has the state: `running`, `running, 1 unhealthy`, `starting`, `not ready` (the last
deploy did not get ready, or a service starts again and again), `degraded 1/2`, `stopped`, `failed`,
`not deployed` or `unknown`. After a colon comes what is wrong. On a terminal a state that needs
somebody is red, one to watch yellow.

| Line | JSON | Shown |
| --- | --- | --- |
| `version` | `server.installation.summary` (`active`, `since`) | when a version is installed; the time is left out for one that did not become ready |
| a service's name | `server.installation.runtime` and `summary.attention.symptoms` | for a service that fails: how it ended, its restarts, its health check, the last 3 lines it printed when its deploy failed |
| `address` | `server.installation.runtime` | the addresses its ports are open on |
| `prepared` | `server.installation.waiting` | the version that is prepared and does not run: since when, and whether its Check passed |
| `not deployed` | `server.newest_release`, `server.newest_revision` | a Release newer than the active version and the prepared one; while nothing is installed also a Revision that was made |
| `check` | `server.installation.failed_check` | the Check that keeps the prepared version from being promoted |
| `switch to it`, `check it`, `drop it` | | the commands for the prepared version |
| `go back` | `server.installation.fallback` | a version that did not become ready, when an earlier one ran |
| `start it` | | what should run, does not, and nothing tries |
| `reboot` | `server.installation.runtime` (`autostart`) | what should run and would not start after a reboot |
| `server` | `server.version`, or `server_error` | when it is not this vsd's version; always in `wide` |
| `local files` | `copy`: `"Absent"`, `{"Unusable": {"reason": …}}` or `{"Present": {"files": […], "compared": {"edited": […], "conflicts": […], "behind": […]}}}` | in the Project's directory; `compared` is `null` when the server could not say what is installed |
| `send them` | | when a file was edited here |
| `take the server's` | `copy.Present.compared.conflicts` | for each file that was edited here and changed on the server since |

It changes nothing on the server. When the server cannot be asked, the first line says `unknown` with the error's code
(`server_error` in JSON, and `server` is `null`), the local copy is still shown,
the error follows on standard error in text, and the exit code is 1; JSON stays one
document. Then `compared` is `null`, and `copy` is `null` when only the server knows
which Installation is meant.

For an Installation of another Project than the directory's there are no lines about a
local copy, and `copy` is `null`. `--depth service` adds the services as `installation show`
prints them; the JSON has them always.

**Everything** (`status` outside a Project directory, `status --all`): one tree of
the servers in the Remote profiles, with `-t` of that Store alone. Each part of an
address has its own line, so the names down a branch are the address:

```text
$ vsd status
box     ssh admin@203.0.113.7 · vsd-server 0.10.0
└─ main  podman-quadlet 5.4.2 · 41 GiB free · protected
   ├─ books
   │  └─ web         stopped       3 (1.0.0)  127.0.0.1:5000
   └─ zapis
      ├─ production  running       6 (1.3.1)  127.0.0.1:8080
      └─ staging     degraded 1/2  7 (1.4.0)  127.0.0.1:8081
client  ssh client.example.net · vsd-server 0.10.0
└─ main  podman-quadlet 5.4.2 · 12 GiB free
   └─ blog  no Installation
lab     ssh root@lab.example.net:2222 · vsd-server 0.9.0 is older: vsd server upgrade lab
└─ main
```

- **A server** has its transport and destination as the profile gives them, then the
  version of `vsd-server` or the reason why it did not answer. `wide` adds the
  account it runs as.
- **A Store** has its backend with the version of the software it drives, the free
  space of its file system (`only 300 MiB free: too little to publish` below the limit of a
  publish), and `protected` when the profile says so. `wide` adds its ID.
- **An Installation** has the state as the server observes it, the Release that is
  active and the addresses its ports are published at. What is wrong comes at the end
  (`api keeps failing`); `vsd status` with the address of the row, such as
  `box/main/zapis/staging`, has the reason and what to do.
- Projects of one Store with the same name, and all of them in `wide`, show their IDs.

`-d`/`--depth` says which level is the last one with lines of its own:

| Level | Number | Shows |
| --- | --- | --- |
| `server` | 1 | the servers |
| `store` | 2 | and their Stores |
| `project` | 3 | and the Projects |
| `installation` | 4 | and the Installations; the default |
| `service` | 5 | and each service with its state, health and ports |

The last level sums up what is under it: the number of Installations, and every state
that is not simply running. `--depth` hides lines and nothing else: the servers are
asked the same, and JSON is always whole. Levels above `installation` mean the tree also in a
Project directory; beside an address they are refused (`invalid_input`).

```text
$ vsd status -d1
box     ssh admin@203.0.113.7 · vsd-server 0.10.0 · 3 Installations: 1 degraded, 1 stopped
client  ssh client.example.net · vsd-server 0.10.0 · no Installation
lab     ssh root@lab.example.net:2222 · vsd-server 0.9.0 is older: vsd server upgrade lab
```

In JSON, `servers` has one object per profile: `remote`, `connection` (`transport`, `host`,
`user`, `port`, `access`), `version` and `stores`. A Store has `target`, `id`, `protected`,
`backend` (`kind`, `version`), `free_bytes` and `projects` (`id`, `name` and `installations`,
each a `summary` and a `runtime` as in `installation list`). What is not known is `null`. An `error`
(`code`, `message`) stands on the server when none of its Stores could answer, and on
a Store when it alone did not; `connection` and `stores` are `null` for a profile that
cannot be read.

What did not answer keeps its line, and the command then exits 1. An
application that is stopped or degraded is an answer: the exit code stays 0. At most
four servers are asked at a time, the Stores of one server after each other, each in one
session with 5 seconds to connect and 15 to answer; `ssh` cannot ask for a passphrase or a
password then. A server that cannot be reached is tried once for all of its Stores. A
single Store is asked like by any other command.

**Remotes** (`remote show`): the file, what it says (a field it leaves out is
`from the OpenSSH configuration`, `null` in JSON), and its Stores: STORE, ID,
PROTECTED. In JSON, `remote list` has `directory` and `remotes`, each with
`name`, `path`, and `profile` or `problem` (`code`, `message`). `remote example`
prints a commented profile as it is. None of them contacts a server.

**Text streams** (`logs`, `operation log`): the text as it is; their notes on
standard error. `logs --follow` and `operation log --follow` print as the
text comes and take no `-o` (`operation log --follow` still accepts `-o json` and
prints one document at the end, [issue 37](https://github.com/universal-abstraction/vsdeploy/issues/37)); `logs --follow` notes on standard error where
lines may be missing.

**Local commands** (`project …`, `config edit|pull`, `installation export`): one summary line
and what to do next; `project check` lists every problem with its field.
**Context** (`context`, `context use`): the current entry as a header (`Context
@7  prod/main`) with its Installation, Release, Revision and last operation,
then a line for each scope variable that is set, since it is read before the
context; in JSON `context` (the entry, or `null`) and `variables`.
**Setup** (`server install|upgrade`, `store init`): the commands for the
administrator that the server still needs and the profile entry as blocks to
copy, then what is already in place; in JSON `commands`, `in_place`,
`protocol` and `installed_protocol`. `version` prints the client's build and,
with a Target, the build its server answers without a session, each as
`VERSION (protocol N)` (`client_version`, `client_protocol`,
`server.target`, `server.version`, `server.protocol` in JSON, `null` for a
server of protocol 30 or older), and how to upgrade when they differ. The
client's build is printed also when the server does not answer: then
`server_error` (`code`, `message`) stands in place of `server`, the error follows on
standard error in text, and the exit code is 1.
`doctor` names both builds the same way (`client_protocol`,
`server_protocol`).
