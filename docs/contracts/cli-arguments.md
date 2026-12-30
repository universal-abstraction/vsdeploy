# CLI arguments

Background: [decision 34](../decisions.md#d34-the-clis-argument-model), [decision 31](../decisions.md#d31-the-local-context-of-a-working-copy), [decision 35](../decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number). `vsd COMMAND --help` shows each command's
own options; this page is the model they follow. What a command prints is
the [CLI output](cli-output.md) contract; why the arguments have this form is
in the decisions. The command tree is `crates/vsdeploy-cli/src/cli.rs`, the
rules of this page `crates/vsdeploy-cli/src/scope.rs`.

## The rule

A command has at most one positional argument: the object the command or its
group is named after. Where the command acts is named by options that are the
same on every command:

| Option | Variable | Value |
| --- | --- | --- |
| `-C DIR` (global, before or after the command) | | change into `DIR` first, as `git -C`; the Project and its `.vsd/` are found from there |
| `-t, --target REMOTE/STORE` | `VSD_TARGET` | one Store of a Remote profile |
| `-p, --project PROJECT` | | a Project by name, ID or ID prefix, or by its address (below); on commands of a whole Project |
| `-i, --installation INSTALLATION` | `VSD_INSTALLATION` | an Installation by name, ID or ID prefix, or by its address (below) |

`status`, `logs`, `start`, `stop` and `restart` also take the Installation as
their argument: `vsd restart box/main/app/web`. It is `-i` written shorter; both
together are an error.

## The address of an Installation

One address names an Installation from any directory ([decision 61](../decisions.md#d61-one-address-for-an-installation-in-any-directory)):
`REMOTE/STORE/PROJECT/INSTALLATION`. The end alone is enough where the rest is
known:

| Written | In a Project directory | Elsewhere |
| --- | --- | --- |
| `web` | the Installation `web` of this Project | the Project `web`, if it has exactly one Installation |
| `app/web` | `web` of the Project `app` | the same |
| `box/main/app/web` | that one; no `-t` is needed | the same |

Three parts are refused. The Project is named as its manifest names it or by the
start of its ID; one with a `/` in its name goes by its ID. In a Project directory the name of
its manifest always means that Project; another one with the same name goes by its
ID. A `-t` beside a whole
address must name the same Store. Questions and errors print the whole address, so
it can be copied into the next command.

The address of a Project is the same without its last part: `app` or
`box/main/app`. `-p` takes it on the commands that act on a whole Project: `release
list|show|remove|prune`, `installation list` and `operation list`. In a Project directory they need
none. Outside of one, the address in `VSD_INSTALLATION` names the Project too, and
nothing at all is `project_not_selected`.

**Without a Project directory** run these commands, also for another Project than the
directory's:

- `status`, `logs`, `start`, `stop`, `restart`;
- `deploy`, `rollback`, `prepare`, `check`, `promote` and `revision …`, with the address after `-i`;
- `installation show|edit|set|remove`, and `installation export` with `--file`;
- `release list|show|remove|prune`, `installation list` and `operation list`, with `-p`.

There is no context then, and the one of this directory is neither read nor changed: an `@`
form for another Project is an error. There are no config files here either, so
`deploy` and `prepare` take what the server has and say that they did not look for edited
files, and `rollback` leaves files elsewhere as they are. The Store
is the one written, else `VSD_TARGET`, else the only one the Remote profiles list.
With several:

- A command that only reads asks every Store for the Project, and goes on when
  exactly one fits; a command of a whole Project says on standard error which one it
  found. A server that could not say is named on standard
  error.
- A command that changes something never chooses. It ends with
  `target_not_selected` and prints itself again with the whole address of each
  Installation or Project that fits and every option that was written
  (`vsd rollback 4 --restart db -i box/main/app/web`), except `--yes`: that was agreed
  to before it was known where the command acts. One that was named by its ID keeps it.
- A command that removes never takes the only Installation of a Project for the
  one meant: it has to be named (`installation_not_selected`).
- Several that fit a command that reads, or one that was given its Store, are
  `ambiguous_address`, with the same lines. All three errors carry `addresses` in JSON.
  More than 20 Projects with the name are `ambiguous_address` without them: the
  Project goes by its ID then.

`release publish`, `installation create`, `config …`, `context …` and `project …` work in the
directory of their Project. There `-i` and
`VSD_INSTALLATION` also take the longer forms, and another Project's address is an
error (`another_project`). Commands of a Target alone (`network …`, `store show`,
`doctor`) use the only Store too when they run outside a Project.

## What a value can be

| Written | Meaning |
| --- | --- |
| a name | an Installation: `[a-z][a-z0-9-]{0,47}`, never only hex digits and dashes |
| a whole ID, or 4 to 32 hex digits | the object with that ID or the one whose ID starts so, in the command's scope ([decision 27a](../decisions.md#d27a-object-references-prefixes-resolved-in-scope-before-submitting)) |
| 1 to 7 decimal digits, where a Release or a Revision is named | a Release by its number in the Project, a Revision by its number in the Installation; 8 or more digits are a prefix ([decision 35](../decisions.md#d35-what-a-person-types-for-an-object-an-id-a-prefix-or-a-number)) |
| `@` | the context's value: the newest journal entry that fits what the command names |
| `@0`, `@N` | the value of the top entry, of the entry with serial N (`vsd context list`) |

A value is taken, in this order, from the command line, from the variable,
from the top of the context journal ([decision 31](../decisions.md#d31-the-local-context-of-a-working-copy)). A scope value that was written or
came from a variable and differs from the top stops the top for what lies
under it: `-t prod/main` alone never takes the Installation of another
Target. Only `-t` and `-i` have variables; an object is written, an `@` form
or the top's.

An `@` form is checked before the server is asked. `@0` and `@N` bring the
ancestors of the value from the same entry (an Installation and a Release
their Target, a Revision its Installation and Target), and an ancestor
written in the command that is not the entry's is an error; a variable is
weaker than a written `@` form and fills only what the entry leaves open.
An Installation taken from an entry binds its Target like a written `-t`:
an object's entry on another Target is an error, while a Release recorded
with another Installation of that Target is taken.
`@` is the newest entry that has the value under the ancestors the command
names, written or from a variable; none is an error that lists the newest
entries. A Plan is not kept in the journal, so `--plan` takes no `@`
form. What the journal gives is sent as a whole ID; a value that no longer
exists fails with the server's error, to which the CLI adds which values
came from where (`taken` in JSON). An entry recorded for another Store than
the Target's profile names now is not used.

## Kinds of parameters

| Kind | Rule | Help shows |
| --- | --- | --- |
| required | must be written, as a value or an `@` form | `<NAME>` |
| from the context | written, else the variable, else the top; an error names how to select one | `[context]` |
| default from the context | as above, else the server's default | `[default: context]` |
| never from the context | written, else the default the help names; `@` may be written | the default |

| Commands | Target | Installation | Object |
| --- | --- | --- | --- |
| `deploy`, `prepare` | context | context | `--release`: never (the code in the directory, which `--publish` says; outside it an error); `--revision`: never |
| `check`, `promote` | context | context | `--plan`: never (the prepared; `promote` then asks) |
| `rollback [REVISION]` | context | context | never (the Revision that ran before) |
| `status`, `start`, `stop`, `restart`, `logs` | context | context; also their argument | |
| `exec SERVICE COMMAND…`, `run SERVICE COMMAND…` | context | context; never their argument | the service: required; `exec --history` takes none |
| `config edit [CONFIG]`, `config apply` | context | context | |
| `config pull [CONFIG]` | context | context | `--revision`: never (the installed one, or the newest while nothing is installed); `--release` of `--example`: never (the code in the directory) |
| `revision list`, `revision show [REVISION]` | context | context | `show`: context |
| `revision remove REVISION`, `revision prune` | context | context | required |
| `release publish` | context | | |
| `release list`, `release prune` | context | `-p`: the Project, else the directory's | |
| `release show [RELEASE]` | context | `-p` as above | context |
| `release remove RELEASE` | context | `-p` as above | required |
| `installation create NAME` | context | | required |
| `installation list` | context | `-p` as above | |
| `installation show [INSTALLATION]`, `installation edit\|set\|export [INSTALLATION]` | context | | context |
| `installation remove INSTALLATION` | context | | required |
| `network create NAME`, `network show NAME`, `network remove NAME` | context | | required |
| `network list` | context | | |
| `operation list` | context | never (a filter); `-p` as above | |
| `operation show [OPERATION]`, `operation log [OPERATION]` | the ticket's for a whole ID this machine sent, else context | | context (its last operation) |
| `operation cancel OPERATION` | the same | | required |
| `store show` | context | | |
| `version` | context; without one only the client's version is shown; a context that cannot be read is named on standard error, also for `doctor` and `store show` | | |
| `doctor` | context | | |
| `store init REMOTE/STORE`, `server install REMOTE`, `server upgrade REMOTE` | | | required |
| `remote list`, `remote example` | | | |
| `remote show REMOTE` | | | required |
| `project …` | | | their own |
| `context [show]`, `context list` | | | |
| `context use [REMOTE/STORE[/PROJECT/INSTALLATION] \| @N \| -]` | written, by itself or in the address of an Installation of this Project, an entry (`@N`), the entry before (`-`), else the current Target | `-i`: written; looked up on the server | |

`operation list -i` is a filter: it is written or an `@` form, and neither
the variable nor the top supplies it. A whole operation ID says where it is
when this machine sent it: without a written `-t` its ticket's Target is
used, in any directory, so the command a stopped wait prints works as it
stands. Outside a Project there is no context:
`operation show|log|cancel OPERATION` find the operation among this
machine's tickets and act on the ticket's Target, which a written `-t` must
equal; `store show`, `doctor` and `network …`, whose objects belong to no
Project, take `-t`, `VSD_TARGET` or the only Store the Remote profiles list.
`version` takes `-t` or `VSD_TARGET` and asks no server a person did not choose.

## Overrides, pages, sources

- An override is named after the guard it lifts: `config pull --discard-local`
  (config files edited here), `deploy` and `promote --allow-downgrade`
  (an older Release, [decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)), `prepare` and `deploy --allow-unpushed` (go
  on without the files edited here, [decision 67](../decisions.md#d67-an-edited-config-file-goes-with-the-next-change)), `deploy` and
  `prepare --allow-rolled-back` (code a rollback left) and `--overwrite` (values of a settings file
  over the server's, both [decision 58](../decisions.md#d58-the-server-keeps-the-installation-config)), `server
  install` and `server upgrade --allow-downgrade` (a server of a newer protocol
  than this client, [decision 43](../decisions.md#d43-the-older-side-is-the-one-to-upgrade)). No command has
  `--force`.
- `deploy` and `prepare --with-edits` say that the files edited here go along. Where a question
  is asked, the question is about them too; where none is, one of `--with-edits` and
  `--allow-unpushed` is needed as soon as a file was edited. `--revision N` takes that Revision as it is and none
  of the files here, so it has neither option.
- A command that takes what it does not name asks about it, also when its scope was written: `deploy` and
  `prepare` about the code in the directory, `promote` about the prepared version. Where no question is
  asked, for whatever reason, they need `--release N` or `--publish` (`code_not_named`) and `--plan ID`
  (`plan_not_named`). An answer to the question of `deploy` also means `--allow-downgrade` and
  `--allow-rolled-back`, because the table before it warns
  ([decision 68](../decisions.md#d68-deploy-takes-the-code-in-the-directory)).
- `deploy`, `prepare` and `config apply` refuse a new or edited config file with the word `CHANGEME`
  outside of a comment (`example_value`); `--allow-changeme` takes it.
- `deploy` and `prepare` make the first Installation of a Project on a Store, with its Release and its config
  files, when a person is asked and the Project has none there
  ([decision 70](../decisions.md#d70-the-first-deploy-makes-what-it-needs)). No other command makes an object it
  was not told to.
- `prepare --drop` makes nothing: it removes the version that is prepared, and takes none of the other options
  but the scope, `--no-wait` and `--yes`.
- `config push`, `config init` and `revision copy` are gone. They are refused with exit code 2 and the commands that do
  the same now, and the help does not list them.
- Every list of the server continues with `--after ROW`, where `ROW` is
  what the first column shows for the last row printed; standard error names it (`More:
  --after 4`).
- `--git-ref REF` on `project check|files|bundle` and `release publish`
  captures a Git commit, tag or branch instead of the directory's bytes.
  `--revision` always names a Revision.

## Confirmation

A mutating command prints on standard error what it acts on and where each
value came from that was not written: `deploy of prod/main/app/web (context) ·
Revision #5 · Release 7 (1.2.0)`, or each part when they differ: `(Store: VSD_TARGET,
Installation: context)`. `(context)` is the top of the journal, `(@N)` another entry,
`(Installation: found)` the only Installation of a Project that was named alone, which
asks as a value of the context does. Commands that change what runs (`deploy`,
`promote`, `rollback`, `start`, `stop`, `restart`) and commands that remove
ask first, as [decision 31](../decisions.md#d31-the-local-context-of-a-working-copy) says: by the setting `confirm` of
`$XDG_CONFIG_HOME/vsdeploy/config.toml` (`context_used` by default, `all`,
`never`; the file has `schema = 1`), always for a removal whose scope was
not written, always on a protected Target (there every mutating command
asks, and a command of one Installation asks to type its whole address, such as
`prod/main/app/web`). `deploy` and
`rollback` ask between Check and Promote, showing what the Promote does to
each service; one that would ask and has no terminal fails before its first
step, and a declined Promote says what the steps before it left (a prepared
and checked Plan, after a rollback the copy as the newest Revision). Every
command that can ask takes `-y, --yes`, which answers in advance; without a
terminal a command that would ask fails with `not_confirmed`. A removing command with `--yes` takes nothing from the
journal, not even an `@` form. `installation remove` asks for the name
whenever volumes go with it (on a protected Target for the address), and a prune shows what it removes and keeps
before it asks; `--dry-run` only shows.

## Commands

```text
Set up               remote  server  store  project  context
Ship                 release  installation  network  config  deploy  rollback
Run                  status  start  stop  restart  logs  exec  run
History              revision  operation
Deploy step by step  prepare  check  promote
Diagnose             doctor  version
```

`vsd help COMMAND...` and `-h, --help` on every command print help;
`--version` prints the client's version, `vsd version` also that of the
Target's server. A new command is one variant of the command tree with its
handler, and one name in the section list of `crates/vsdeploy-cli/src/help.rs`;
the interface tests refuse a command that is in neither or takes a second
positional argument, `exec` and `run` apart.

### Commands that carry another command

`exec` and `run` are the only commands with an open end, and the only ones whose first argument is a
service and not an Installation: `vsd exec db psql -U app`.

- Options of vsd stand before `SERVICE` or between it and `COMMAND`. From `COMMAND` on every word is the
  command's, as it is written; no `--` is needed, and one is accepted.
- A command that begins with `-` is refused (exit 2): it is a mistyped option, or one of another tool.
  A typed `-it` gets a hint.
- `exec` has no option for an input or a terminal, since `-i` and `-t` name the Installation
  and the Target in every command. Input always passes (`--no-stdin` gives an empty one). The command gets a terminal when standard
  input and standard output of vsd are one (`-T, --no-tty` refuses it).
- `COMMAND` may be left out only for `exec` on a terminal, where it is `sh`.
- `exec` takes no `-o` except with `--history`; its answer is what the command prints.
- Both ask only on a protected Target.

## Shell completion

The scripts of bash, zsh and fish are generated by `clap_complete` from the command tree the
binary parses with (`help::command`), so they hold exactly this version's commands, visible
aliases, options and listed values. The hidden call `vsd __completions bash|zsh|fish` prints one on standard
output and does nothing else: no Project, Target, profile or journal is read, no server
is asked, no file is written. It is for `install.sh` and for packages, which put the scripts where the
shells look for them:

| Shell | Under `PREFIX/share` |
| --- | --- |
| bash | `bash-completion/completions/vsd` |
| zsh | `zsh/site-functions/_vsd` |
| fish | `fish/vendor_completions.d/vsd.fish` |

A development version is installed as `vsd-dev`: the scripts are named after it
([decision 64](../decisions.md#d64-a-development-version-is-another-command)), and a program of that name prints them for it.
With the default prefix `~/.local`, `XDG_DATA_HOME` takes the place of `~/.local/share`. `install.sh`
changes a shell's configuration only after a yes at a terminal ([install](../guide/install.md#shell-completion)).

What a value is completed with follows from its declaration, by one rule in
`crates/vsdeploy-cli/src/help.rs`: a value that lists what it can be (`-o`,
`--template`, `--backend`, the shell) is completed from that list; a value
whose type is a path is completed as a file name (`--file`,
`--server-binary`) or a directory (`-C`, `project scaffold DIRECTORY`); any
other value is marked as no file name, so a shell does not offer the
current directory's files for a Target, a name or a number.

Remotes, Targets, Projects, Installations, Releases, Revisions, operations, services and configs are
completed by `vsd` itself. The
script first runs the hidden `vsd __complete WORD…` with the words up to the cursor.
With exit status 0 each line of the output is a name that fits. With 1 (no name belongs there,
or none is known), or without `vsd`, the script completes the word itself. The call reads the Remote profiles, the
identity, the manifest, the journal and the configuration copies of the Project directory, the operation tickets and `names.json`
([client-side models](../domain.md#client-side-models)). It asks no server.

- The commands that learn names keep them: `vsd status` over all servers replaces what is
  known of each Store that answered, a command that finds or creates an Installation adds it, and
  `vsd installation remove` takes it away.
- A name is offered only while a Remote profile lists its Store with the same Store ID. It
  may be out of date all the same: the server resolves every name again, and a name that is
  not offered works.
- For bash the call is `vsd __complete --bash LINE WORD`, with the line up to the cursor and the end of
  it that bash replaces, and the answer is text for that place with its quoting. A name is made by whoever
  uses the Store, so it never becomes shell syntax. zsh and fish quote what they insert.
- An address is offered short, `app/web`, with one Store or with `-t`; with several, whole, also for
  a word that begins the short one, since a change refuses it. In a
  Project directory its own Installations come first, by their names alone.

- Releases and Revisions are offered by number, in their Project's directory: those in the
  journal for the Store and Installation that the line, the variables or the context name.
- Of the operations sent from this machine the last ten that fit are offered.
- Services are offered in their Project's directory: those that `deploy/project.toml` declares now, also
  while it is being edited and has errors. The active Release may have others. For an Installation of
  another Project none are offered.
- Configs are offered the same way, with those of the Revision that the Installation's local copy last pulled or
  pushed.
- Behind the service of `vsd exec` and `vsd run` the line belongs to the command that is run, so `vsd` completes
  nothing of its own there.

Releases, Revisions, services and configs outside a Project directory, `--plan` and the `@` forms are not completed yet; that is
[planned](../../ROADMAP.md#010) ([extensions](../extensions.md#completion-of-object-names)).
The tests compare what bash offers with the command tree, for every command
and option, and read the zsh and fish scripts for the same.
