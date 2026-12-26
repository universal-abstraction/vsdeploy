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
| `-i, --installation INSTALLATION` | `VSD_INSTALLATION` | an Installation by name, ID or ID prefix |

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
| `deploy`, `prepare` | context | context | `--revision`: never (the newest); `--release` of `deploy`: never (the newest Revision's) |
| `check`, `promote` | context | context | `--plan`: never (the prepared) |
| `rollback [REVISION]` | context | context | never (the Revision that ran before) |
| `status`, `start`, `stop`, `restart`, `logs` | context | context | |
| `config init` | context | context | `--release`: for a new copy the context's, else the newest; an existing copy keeps its own |
| `config edit [CONFIG]`, `config push` | context | context | `--release` of `push`: never (the copy's) |
| `config pull` | context | context | `--revision`: never (the newest) |
| `revision list`, `revision show [REVISION]` | context | context | `show`: context |
| `revision copy REVISION`, `revision remove REVISION`, `revision prune` | context | context | required |
| `release publish`, `release list`, `release prune` | context | | |
| `release show [RELEASE]` | context | | context |
| `release remove RELEASE` | context | | required |
| `installation create NAME`, `installation list` | context | | `NAME`: required |
| `installation show [INSTALLATION]`, `installation edit\|set\|export [INSTALLATION]` | context | | context |
| `installation remove INSTALLATION` | context | | required |
| `network create NAME`, `network show NAME`, `network remove NAME` | context | | required |
| `network list` | context | | |
| `operation list` | context | never (a filter) | |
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
| `context use [REMOTE/STORE \| @N \| -]` | written, an entry (`@N`), the entry before (`-`), else the current Target | `-i`: written; looked up on the server | |

`operation list -i` is a filter: it is written or an `@` form, and neither
the variable nor the top supplies it. A whole operation ID says where it is
when this machine sent it: without a written `-t` its ticket's Target is
used, in any directory, so the command a stopped wait prints works as it
stands. Outside a Project there is no context:
`operation show|log|cancel OPERATION` find the operation among this
machine's tickets and act on the ticket's Target, which a written `-t` must
equal; `store show`, `version` and `network …`, whose objects belong to no
Project, take `-t` or `VSD_TARGET`.

## Overrides, pages, sources

- An override is named after the guard it lifts: `config push --allow-stale`
  (a Revision with other files was pushed, [decision 29](../decisions.md#d29-a-push-is-guarded-by-the-installations-revision-number)), `config pull --discard-local`
  (unpushed changes of the copy), `deploy` and `promote --allow-downgrade`
  (an older Release, [decision 36](../decisions.md#d36-a-rollback-is-a-copy-of-an-earlier-revision)), `prepare` and `deploy --allow-unpushed` (deploy
  the newest Revision although the copy has changes, [decision 30](../decisions.md#d30-the-client-keeps-as-little-state-as-it-can)), `deploy`,
  `prepare` and `config push --allow-rolled-back` (code a rollback left) and `deploy
  --overwrite` (values of a settings file over the server's, both [decision 58](../decisions.md#d58-the-server-keeps-the-installation-config)), `server
  install` and `server upgrade --allow-downgrade` (a server of a newer protocol
  than this client, [decision 43](../decisions.md#d43-the-older-side-is-the-one-to-upgrade)). No command has
  `--force`.
- Every list of the server continues with `--after ROW`, where `ROW` is
  what the first column shows for the last row printed; standard error names it (`More:
  --after 4`).
- `--git-ref REF` on `project check|files|bundle` and `release publish`
  captures a Git commit, tag or branch instead of the directory's bytes.
  `--revision` always names a Revision.

## Confirmation

A mutating command prints on standard error what it acts on and where each
value came from that was not written: `deploy of web (context) on prod/main
(VSD_TARGET) · Revision #5 · Release 7 (1.2.0)`; `(context)` is the top of
the journal, `(@N)` another entry. Commands that change what runs (`deploy`,
`promote`, `rollback`, `start`, `stop`, `restart`) and commands that remove
ask first, as [decision 31](../decisions.md#d31-the-local-context-of-a-working-copy) says: by the setting `confirm` of
`$XDG_CONFIG_HOME/vsdeploy/config.toml` (`context_used` by default, `all`,
`never`; the file has `schema = 1`), always for a removal whose scope was
not written, always on a protected Target (there every mutating command
asks, and a command of one Installation asks for its name). `deploy` and
`rollback` ask between Check and Promote, showing what the Promote does to
each service; one that would ask and has no terminal fails before its first
step, and a declined Promote says what the steps before it left (a prepared
and checked Plan, after a rollback the copy as the newest Revision). Every
command that can ask takes `-y, --yes`, which answers in advance; without a
terminal a command that would ask fails with `not_confirmed`. A removing command with `--yes` takes nothing from the
journal, not even an `@` form. `installation remove` asks for the name
whenever volumes go with it, and a prune shows what it removes and keeps
before it asks; `--dry-run` only shows.

## Commands

```text
Set up               remote  server  store  project  context
Ship                 release  installation  network  config  deploy  rollback
Run                  status  start  stop  restart  logs
History              revision  operation
Deploy step by step  prepare  check  promote
Diagnose             doctor  version  completions
```

`vsd help COMMAND...` and `-h, --help` on every command print help;
`--version` prints the client's version, `vsd version` also that of the
Target's server. A new command is one variant of the command tree with its
handler, and one name in the section list of `crates/vsdeploy-cli/src/help.rs`;
the interface tests refuse a command that is in neither or takes a second
positional argument.

## Shell completion

`vsd completions bash|zsh|fish` prints a completion script for that shell
on standard output and does nothing else: no Project, Target, profile or
journal is read, no server is asked, no file is written. The script is
generated by `clap_complete` from the command tree the binary parses with
(`help::command`), so it holds exactly this version's commands, visible
aliases, options and listed values, and is written again after an upgrade.
It is not an answer with formats: the command takes no output option.

What a value is completed with follows from its declaration, by one rule in
`crates/vsdeploy-cli/src/help.rs`: a value that lists what it can be (`-o`,
`--template`, `--backend`, the shell) is completed from that list; a value
whose type is a path is completed as a file name (`--file`,
`--server-binary`) or a directory (`-C`, `project scaffold DIRECTORY`); any
other value is marked as no file name, so a shell does not offer the
current directory's files for a Target, a name or a number. The names of
objects are not completed ([extensions](../extensions.md#completion-of-object-names)).
The tests compare what bash offers with the command tree, for every command
and option, and read the zsh and fish scripts for the same.
