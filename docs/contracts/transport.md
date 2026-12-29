# Transports and server access

The transport trait with its SSH implementation ([decision 38](../decisions.md#d38-a-transport-carries-a-session-a-launch-starts-the-server)),
Remote profiles, Targets and both access modes ([decision 18](../decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)) are implemented and pass their native checks. The session protocol is
`vsdeploy-protocol` ([decision 17](../decisions.md#d17-protocol-messages-are-rust-types-not-protobuf), [protocol](protocol.md)).

## Transport and launch

**T0.** Two things reach a server, and they are separate ([decision 38](../decisions.md#d38-a-transport-carries-a-session-a-launch-starts-the-server)):

| | What it is | In the code | In the profile |
| --- | --- | --- | --- |
| **transport** | carries the session's bytes to a host: it starts `vsd-server ARGUMENTS…` and gives its standard input and output | the trait `Transport` (`crates/vsdeploy-client/src/transport/`), one method; OpenSSH is `transport::ssh::Ssh` | `[connection]` |
| **launch** | the words that start the server binary as the runtime account: `BINARY ARGUMENTS…`, or `sudo -n -u RUNTIME -- BINARY ARGUMENTS…` | the value `Launch`, which every transport runs | `[access]`, `[server]` |

The session (`Session::open`) takes any transport and knows no SSH. A
connection is the two byte streams and a classified reason when the far end
goes away (`Failure`: a message, and how far the connection had come:
`Connecting`, `Starting` the server, `Running`, or `Refused` by the server
itself). What a transport printed is not shown, except the error `vsd-server`
ended with. Uploading the server
binary (T5) is not part of the trait: it is a shell command as the login
user, which only the SSH transport offers.

## Accounts and authorization (kept)

- The client connects with OpenSSH. The server runs as a separate non-root runtime
  account, reached either through an administrator account and `sudo -n -u
  RUNTIME` or by SSH straight to the runtime account ([decision 18](../decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n), T2).
- The host administrator owns the accounts, sudo policy, Podman and the user
  manager. vsd installation and Store initialization never change host policy.
- No password is stored. The password-prompt bridge is deferred
  ([extensions](../extensions.md#password-prompt-sudo)).

## Remotes, Stores and Targets

| Term | What it is | Where |
| --- | --- | --- |
| **Remote** | How the client reaches one vsd server, that is one host and one runtime account, and which Stores that account holds. Two runtime accounts on one machine are two Remotes. | `$XDG_CONFIG_HOME/vsdeploy/remotes/NAME.toml` |
| **Store** | Where that account keeps Releases, Installations and operations ([store](store.md)) | `stores/NAME/` under the runtime account |
| **Target** | One Store on one Remote, written `REMOTE/STORE` (`box/main`); every server command addresses exactly one | `-t`, `VSD_TARGET`, or the working copy's context |

The domain's `Subject` (what a command acts on: the Store, a Project,
Release, Installation, network or operation) is a different thing ([domain](../domain.md)).

## Remote profile

The workspace reads it (`crates/vsdeploy-workspace/src/remote.rs`)
and gives the client its transport and launch.
A profile of another schema is refused with a message, not read ([decision 1](../decisions.md#d1-compatibility-stores-migrate-forward-from-080)).

```toml
schema = 2

[connection]                    # each field is one ssh option
host = "deploy-host"            # destination: a Host of the OpenSSH config, a name or an address
# user = "admin"                # -l
# port = 22                     # -p
# identity_file = "/abs/key"    # -i
# ssh_config = "/abs/config"    # -F, instead of ~/.ssh/config

[access]
mode = "sudo"                   # SSH as the administrator, then sudo -n -u RUNTIME
runtime_user = "vsd"            # or: mode = "direct" (SSH as the runtime account)

[server]
binary = "/usr/local/bin/vsd-server"   # absolute: the sudo rule names exactly it

[stores.main]                   # one table per Store of this runtime account
id = "STORE_UUID"               # printed by `vsd store init` and `vsd store show`
# protected = true              # every mutating command on this Target asks first
```

- **T1. The connection mirrors `ssh`.** Every `[connection]` field maps to one
  `ssh` option; a field left out is taken from the OpenSSH configuration as `ssh`
  itself would. A profile can therefore name a `Host` of `~/.ssh/config` and
  nothing else, or give user, port and key explicitly; both are the same code
  path. The client adds `-T`, `BatchMode=yes`, `ClearAllForwardings=yes`,
  `ConnectTimeout=10`, `ServerAliveInterval=15` and `ServerAliveCountMax=3`,
  then the field options, then `--` and the host. These options win over the
  OpenSSH configuration. The host is never `user@host` and never starts with `-`.
  `ssh` ignores the interrupt signal: Ctrl-C in a terminal reaches every process
  of a command, and `ssh` would end at it with the session, before vsd can say
  what goes on at the server. `sh` starts it that way, in the same process group,
  so a jump host can still ask for a password.
- **T1a. Account names.** `connection.user` and `access.runtime_user` have 1–32
  bytes of ASCII letters, digits, `_`, `.` and `-`, starting with a letter or `_`,
  so no name can become an option; `runtime_user` is never `root`. The host has
  1–255 bytes of ASCII letters, digits, `.`, `-`, `_` and `:`, never starts with
  `-` or `.` and never holds `user@`.
- **T2. Access is a tagged choice of two modes** ([decision 18](../decisions.md#d18-server-access-ssh-as-the-runtime-user-or-sudo--n)). `mode = "sudo"` with
  `runtime_user`: SSH logs in as an administrator and the remote command is
  `sudo -n -u RUNTIME -- BINARY ARGS…`; it needs the narrow NOPASSWD rule.
  `mode = "direct"` (no other field): SSH logs in with a key as the runtime account
  itself (`connection.user` or the OpenSSH configuration; never `root`) and the
  remote command is `BINARY ARGS…`; no sudo rule is needed. Every word is
  single-quoted. A password-prompting sudo mode is deferred
  ([extensions](../extensions.md#password-prompt-sudo)).
- **T3. A Remote lists its Stores by name.** `[stores.NAME] id` names a Store of
  the runtime account ([store](store.md), S1) and the ID the handshake must
  confirm. There is no Store root and no expected backend: the server resolves the
  root from the name, and the backend is fixed when the Store is created.
  `protected = true` (default `false`) makes the client ask before every
  mutation on that Target, and for the whole address in a command of one Installation
  ([decision 31](../decisions.md#d31-the-local-context-of-a-working-copy)); it guards a person against a mistake and authorizes nothing ([decision 13](../decisions.md#d13-configurable-session-authorization)). A
  profile without `[stores]` allows only the bootstrap commands. **Stores of one Remote are
  not isolated from each other**; separate trust domains are separate Remotes with
  separate runtime accounts.
- **T4. vsd never rewrites the profile.** `vsd remote list|show` read the
  profiles, `vsd remote example` prints one to start from; `vsd store init` and `vsd store show`
  print the Store ID and you add it as `[stores.NAME]`. A Remote wizard
  in vsd is an open question and would revisit this rule.
- **T5. `vsd server install` and `vsd server upgrade`** upload a `vsd-server` of
  the client's own version (`--server-binary`, default: the one `install.sh` put
  in `PREFIX/libexec/vsdeploy`, for `vsd-dev` in `PREFIX/libexec/vsdeploy-dev`, else the one next to it), first checked
  against `FILE.sha256` beside it (required for the installed one), over SSH
  as the login user into `~/.cache/vsdeploy/vsd-server-VERSION-SHA`
  (`SHA` the first 12 hex digits of its SHA-256, so another build never
  replaces a file a printed command names). Each upload arrives in a file of
  its own, which gets that name once its SHA-256 is right and is removed
  otherwise. Then they check its `--version` there (`VERSION protocol N`: both must be the
  client's, a server of protocol 30 or older prints only `VERSION`), refuse to
  replace a server of a newer protocol without `--allow-downgrade`
  ([decision 43](../decisions.md#d43-the-older-side-is-the-one-to-upgrade)), and
  print those commands an administrator runs once that the server still
  needs: `sudo install -o root -g root -m 0755` into the profile's `server.binary`
  (owned by root, so the runtime account cannot replace what sudo runs), in sudo
  mode the narrow rule `LOGIN ALL=(RUNTIME) NOPASSWD: BINARY` in
  `/etc/sudoers.d/vsdeploy-LOGIN-RUNTIME-HASH` (one file per rule; other
  characters than letters, digits, `-` and `_` become `_`), checked with
  `visudo -c` before it gets that name, and what the
  server's backend needs of the host: the uploaded `vsd-server prepare
  --account RUNTIME`, run as the login user, answers it as commands and what
  is in place, which the client prints as they are; it always answers with one
  JSON document, also when the host has no such account. For Podman/Quadlet that is
  `loginctl enable-linger RUNTIME` ([decision 5](../decisions.md#d5-server-process-model)),
  in place when `/var/lib/systemd/linger/RUNTIME` exists. vsd itself never changes host policy. The
  install is left out when `server.binary` has the upload's SHA-256 and is
  owned by root, writable by no one else and executable by others; the sudo
  rule when `sudo -n -u RUNTIME BINARY --version` runs and `sudo -n -l`
  allows the server with an
  argument it never takes, so neither a rule that asks for a password nor one
  for `--version` alone counts;
  each is listed as in place instead. An account the server's account database
  does not have is refused by name before any command is printed, and in sudo
  mode a `server.binary` with `*`, `?`, `[`, `]` or `\`, which no sudo rule can
  name, before the upload. A `server.binary` the login user cannot read counts as
  another build. Both commands report the build installed before.

## Choosing a Target

Every server command addresses one Target and shows it, `REMOTE/STORE`, with every
answer. It comes from `-t REMOTE/STORE`, else from `VSD_TARGET`, else from the
context of the working copy (`vsd context use REMOTE/STORE`, kept in
`.vsd/context.toml`): the [CLI arguments](cli-arguments.md) contract. Both parts
are always given: a Store is never implied, not even when the Remote lists one. A
Remote is named by its profile name, never by a file path. The Remote profile
must exist and list the Store when the context is chosen and again whenever a
Target is used; a journal entry recorded for another Store ID than the profile
names now is not used. Only the setup commands work for a Store the profile does not list yet:
`vsd store init REMOTE/STORE` creates one, and `vsd store show`, `vsd
version` and `vsd doctor` read one that exists, so that a second client can
learn and check its ID before adding it; every other command is refused. Outside a Project, `operation show`, `operation log`
and `operation cancel` find an operation this machine started through its ticket
and need no Target; in a Project they and `operation list` ask the command's
Target, so they see every client's operations. `vsd version` asks a Remote for
its server's build (version and protocol) without a session, so it answers also when the versions
differ.

## Current client code

`crates/vsdeploy-client/src/transport/ssh.rs` starts `ssh` as described in T1
and T2 and exposes the child's standard input and output as raw byte streams.
Raw SSH stderr never enters an error: an 8 KiB tail of it is kept only to tell
the causes below apart. An upload
that `ssh` ends (`server install`, `upgrade`) is reported by that
classification with the destination, the SSH configuration in use (the
profile's `ssh_config` or OpenSSH's default with `HOME`) and what arrived: a
failure before the remote command started sent nothing, any other may have
left a partial copy in `~/.cache/vsdeploy`. A missing `ssh` is named as such.
`session.rs` speaks the session protocol over it. `operations.rs`
holds the server commands, each answering with its Target; the crate
`vsdeploy-setup` installs the server and creates or shows Stores. Server errors keep the
protocol's code (`not_found`, `busy`, `refused`, … in the CLI's JSON). A command
that waits for an operation polls `Status` every second and fails with
`operation_failed` when the outcome is not a success; that error carries the
Target and the operation's state. Every command prints exactly one document: its
result or its error.

### Why a connection ended

The exit status of `ssh` says who failed: 255 is `ssh` itself, any other status
belongs to the remote command. The words on stderr only choose the message.

| Exit status | Who | The error says |
| --- | --- | --- |
| 255, before the login | `ssh` | host key, login, host name, refusal, no route or timeout |
| 255, later | `ssh` | the SSH connection was lost |
| 127, 126 | the login shell | there is no `vsd-server`, or no `sudo`, or it may not be executed |
| 1 with a line of `sudo:` | sudo | sudo did not start `vsd-server` |
| 254 with `vsd: no ssh on PATH` | vsd | there is no `ssh` on `PATH` |
| any other with a line of `vsd-server:` | `vsd-server` | its own error, as it wrote it |
| any other | unknown | `vsd-server` ended without a reason |

A server that ends a session because the client was silent or broke the protocol
sends the reason as its last message, if it can still write; the client then
does not look at the exit status ([protocol](protocol.md#the-end-of-a-session)).

Output of a login shell in front of the handshake is recognized too, and the
error names the shell's startup files.

### How a lost connection is noticed

- `ssh` sends a keepalive after 15 s of silence and ends after three without an
  answer, so a silent connection ends after about a minute.
- A reply must arrive within 2 minutes. Answers to pings do not extend that; while
  content is put, every message of the server does.
- Once a session is lost or a reply is missing, no later request uses it.

A command that asks several servers (`vsd status`, or a search for a Project)
opens one session per Store, asks at most four servers at a time, and starts their `ssh`
without a terminal of its own (`setsid`, `SSH_ASKPASS_REQUIRE=never`): several
prompts at once could not be answered, and one server that asks must not hold the
others. `BatchMode` alone does not reach the `ssh` of a jump host. macOS has no
`setsid`, so a jump host that needs a password may still ask there. A search keeps
the sessions that answered until it knows which of them the command goes on with.

A lost session ends the command. The client never opens another by itself
([decision 56](../decisions.md#d56-a-lost-connection-ends-the-command)). What is
known of a submission is part of its error: refused, not sent, or unknown
([error codes](cli-output.md#lost-connections)).

## Host platform

vsd is qualified on Debian 13 with Podman 5.4.x and user systemd; the
disposable-VM base ([development](../development.md)) uses the same profile.
