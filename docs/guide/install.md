# Install

You set up three things, once per machine and server: the client on your
machine, a runtime account on the server, and a Store on it.

## 1. The client

From source (Linux, the Rust toolchain pinned in `rust-toolchain.toml`):

```sh
git clone --branch v0.9.0 https://github.com/universal-abstraction/vsdeploy && cd vsdeploy
./install.sh            # builds vsd and vsd-server and installs them (below)
vsd --version
```

The `main` branch is a development version, which `install.sh` installs as `vsd-dev`
([below](#a-development-version-beside-it)).

Or, for an x86-64 Linux client and server, from a release archive with both
statically linked binaries. Download the archive and its `.sha256` from the
[GitHub Releases](https://github.com/universal-abstraction/vsdeploy/releases)
page, put them in one directory and run these commands there. The first
published archive is that of 0.9.0.

```sh
sha256sum -c vsdeploy-VERSION-x86_64-linux-musl.tar.gz.sha256
tar -xzf vsdeploy-VERSION-x86_64-linux-musl.tar.gz
vsdeploy-VERSION-x86_64-linux-musl/install.sh   # checks vsd-server, installs both (below)
vsd --version
```

`install.sh` puts `vsd` into `~/.local/bin`, which is on `PATH`, and
`vsd-server` into `~/.local/libexec/vsdeploy`, which is not: this machine
never runs `vsd-server`, it only carries it to the server. Beside it,
`vsd-server.sha256` records the SHA-256 that was installed, and `vsd server
install` refuses to upload a `vsd-server` that no longer matches it
(`Error [server_binary]: … is damaged or was replaced`). From an archive,
`install.sh` first checks `bin/vsd-server` against the archive's
`bin/vsd-server.sha256` and installs nothing if they differ. `install.sh
PREFIX` installs into `PREFIX/bin` and `PREFIX/libexec/vsdeploy` instead.
`make archive` builds the release archive itself
([development](../development.md)).

The `.sha256` next to the archive only shows that the download is whole:
whoever uploads one can upload the other. To check that an archive was built
from the tagged code, build it again: with the same version of the system's
C compiler the same commit gives the same bytes. Another version of it
leaves its name in `vsd-server`, which then differs in those few bytes. The
SHA-256 of a released archive is also in the message of its annotated tag
(`git show vVERSION`).

```sh
git clone --branch vVERSION https://github.com/universal-abstraction/vsdeploy && cd vsdeploy
make archive            # needs the pinned toolchain, its musl target and musl-gcc
sha256sum .out/release/vsdeploy-VERSION-x86_64-linux-musl.tar.gz
```

`vsd-server` must be the same build as `vsd`: the same version and the
same protocol, which `vsd-server --version` prints (`0.10.0 protocol 41`). `vsd server install` takes
the one `install.sh` installed (in a build tree, the one next to `vsd`), or
the file named with `--server-binary`, checked against `FILE.sha256` when
that file exists. It runs on the server: a source build links
it against the build machine's glibc, so build on a system whose glibc is
not newer than the server's, or use the archive. You also need OpenSSH
(`ssh`) and, for `--git-ref`, Git.

### Shell completion

`install.sh` also installs TAB completion for bash, zsh and fish into `~/.local/share` (`PREFIX/share`),
and writes it again with every upgrade. Open a new terminal afterwards.

- **fish** needs nothing more with the default prefix.
- **bash** needs nothing more with the default prefix and the `bash-completion` package.
- **zsh**, and the other two in other cases, need one line in the shell's configuration. When
  your shell (`$SHELL`) does not complete `vsd` yet, `install.sh` shows the line and asks whether to add it.
  To find that out it starts your shell once, as a new terminal does. Without a terminal it only
  prints the line and changes nothing.

The lines, for any shell you set up yourself:

```sh
# ~/.config/fish/config.fish, for another PREFIX
set -ga fish_complete_path PREFIX/share/fish/vendor_completions.d

# ~/.bashrc
source ~/.local/share/bash-completion/completions/vsd

# ~/.zshrc, at the end
(( $+functions[compdef] )) || { autoload -Uz compinit && compinit }
autoload -Uz ~/.local/share/zsh/site-functions/_vsd && compdef _vsd vsd
```

TAB completes commands and their short forms (`ls`, `rm`), options, the values an option lists
(`-o json`, `--template web-postgres`) and file names where a value is a path (`-C`, `--file`).

It also completes what your servers have: `vsd logs my<TAB>` becomes `vsd logs my-app/web`. These
are names that this machine has seen, so TAB answers at once and never asks a server. Run `vsd
status` outside a Project directory, or `vsd status --all`, to learn everything your servers have. In a
Project directory TAB also knows the numbers of the Releases and Revisions you worked with there (`vsd
rollback <TAB>`), the services in `deploy/project.toml` (`vsd exec <TAB>`, `--restart`, `logs --service`) and
the config files (`vsd config edit <TAB>`). It also knows the last operations you started. What TAB does not know works all the same.

Before 0.10 the script came from `vsd completions`, a command that does not exist any more. Remove
what you set up for it: a line with `vsd completions` in `~/.bashrc`, `~/.zfunc/_vsd`, or
`~/.config/fish/completions/vsd.fish`. `install.sh` names the ones it finds.

### A development version beside it

`install.sh` of a development version (`vsd --version` ends in `-dev`, as on the `main` branch) installs
`vsd-dev` and touches nothing of a released `vsd`. Use both on one machine:

```sh
git switch main && ./install.sh     # vsd-dev; TAB completes it too
vsd --version                       # vsd 0.9.0
vsd-dev --version                   # vsd-dev 0.10.0-dev
```

They share the Project's files and nothing else:

| | `vsd` | `vsd-dev` |
| --- | --- | --- |
| Remote profiles, your settings | `~/.config/vsdeploy/` | `~/.config/vsdeploy-dev/` |
| Tickets, names for TAB | `~/.local/state/vsdeploy/` | `~/.local/state/vsdeploy-dev/` |
| Context and configuration copies of a Project | `.vsd/` | `.vsd/dev/` |
| `vsd-server` to upload | `~/.local/libexec/vsdeploy/` | `~/.local/libexec/vsdeploy-dev/` |

Every hint of `vsd-dev` names `vsd-dev`. Both read `VSD_TARGET` and `VSD_INSTALLATION`; a Target without a
profile of that version is refused.

**On a server** a development version needs its own `vsd-server` and its own runtime account. Client and server must
be the same build, and a newer `vsd-server` updates a Store so that the released one cannot open it any more. On
one server that is:

```sh
sudo useradd --create-home --home-dir /srv/vsd-dev --shell /usr/sbin/nologin vsd-dev   # as in step 2
```

```toml
# ~/.config/vsdeploy-dev/remotes/box.toml, from `vsd-dev remote example`
[access]
mode = "sudo"
runtime_user = "vsd-dev"

[server]
binary = "/usr/local/bin/vsd-server-dev"
```

Then `vsd-dev server install box` and `vsd-dev store init box/main`, as below. Do not copy a profile of `vsd` without
changing these two values: `vsd-dev server upgrade` would replace the server the released `vsd` works with.
Two applications on one server still cannot publish the same port.

Before 0.10 a development version was installed as `vsd`. If `vsd --version` ends in `-dev`, install a release
over it. If its servers run that development version too, move their profiles:
`mkdir -p ~/.config/vsdeploy-dev && mv ~/.config/vsdeploy/remotes ~/.config/vsdeploy-dev/`.

## 2. The server

Tested: Debian 13 with Podman 5.4 and systemd. Podman 5.2 or later is
required. All of this is done once, by someone with root.

**A runtime account** owns everything vsd runs; it is never root. One
account can hold several Stores; separate trust domains (say, two customers)
need separate accounts.

```sh
sudo useradd --create-home --home-dir /srv/vsd --shell /usr/sbin/nologin vsd
grep vsd /etc/subuid /etc/subgid      # rootless Podman needs both ranges
# useradd usually adds both. Only if one is missing, add just that one, with a
# range no other line of /etc/subuid or /etc/subgid uses, for example:
sudo usermod --add-subuids 200000-265535 vsd    # if /etc/subuid has no vsd line
sudo usermod --add-subgids 200000-265535 vsd    # if /etc/subgid has no vsd line
```

**A persistent journal**, or `vsd logs` refuses: `ls /var/log/journal`; if it
does not exist, `sudo mkdir -p /var/log/journal && sudo systemctl restart
systemd-journald`.

**Podman**: `podman --version` prints 5.2 or later (`sudo apt install podman`
on Debian 13).

### A server behind a proxy

vsd starts Podman with a small environment of its own, so proxy variables set
for the login or for systemd do not reach a build. Give them to Podman in
`.config/containers/containers.conf` in the runtime account's home directory:

```toml
[engine]
env = ["HTTPS_PROXY=http://proxy.example.org:3128", "NO_PROXY=localhost,127.0.0.1"]
```

A setting of vsd's own is planned ([roadmap](../../ROADMAP.md#smaller-features)).

## 3. How you reach the server: a Remote profile

Choose one access mode:

| Mode | You log in as | Needs | Use when |
| --- | --- | --- | --- |
| `sudo` | your administrator account | a sudo rule that allows exactly `vsd-server` as the runtime account (printed for you below) | you already have an admin login; the runtime account can keep `nologin` |
| `direct` | the runtime account itself, with an SSH key | your public key in the runtime account's `~/.ssh/authorized_keys` and a login shell (not `nologin`) | you do not want a sudo rule |

Write the profile. `vsd remote example` prints a commented one:

```sh
mkdir -p ~/.config/vsdeploy/remotes
vsd remote example > ~/.config/vsdeploy/remotes/box.toml
```

Edit it:

```toml
# ~/.config/vsdeploy/remotes/box.toml — the Remote is called "box"
schema = 2

[connection]              # every field is one ssh option; omitted ones come from ~/.ssh/config
host = "box.example.org"  # or a Host alias of ~/.ssh/config
user = "admin"            # your login (sudo mode) or the runtime account (direct mode)
# port = 22
# identity_file = "/home/you/.ssh/id_ed25519"

[access]
mode = "sudo"
runtime_user = "vsd"      # direct mode: replace both lines with mode = "direct"

[server]
binary = "/usr/local/bin/vsd-server"
```

`vsd remote list` shows every profile, and why one cannot be used; `vsd remote
show box` shows this one. Neither contacts the server.

vsd runs ssh with `BatchMode=yes`: it never asks for a password or a host key.
Log in once with plain `ssh` first so the host key is in `known_hosts`, and
use a key or an agent.

## 4. Install vsd-server

```sh
vsd server install box
```

This uploads `vsd-server` into your login's `~/.cache/vsdeploy/`, checks its
SHA-256 and build there, and prints the commands an administrator runs
once, for example (sudo mode):

```sh
sudo install -o root -g root -m 0755 '/home/admin/.cache/vsdeploy/vsd-server-0.9.0-3f9c2a1b4c71' '/usr/local/bin/vsd-server'
printf '%s\n' 'admin ALL=(vsd) NOPASSWD: /usr/local/bin/vsd-server' | sudo tee '/etc/sudoers.d/vsdeploy-admin-vsd-f551180c.new' && sudo chmod 0440 '/etc/sudoers.d/vsdeploy-admin-vsd-f551180c.new' && sudo visudo -cf '/etc/sudoers.d/vsdeploy-admin-vsd-f551180c.new' && sudo mv '/etc/sudoers.d/vsdeploy-admin-vsd-f551180c.new' '/etc/sudoers.d/vsdeploy-admin-vsd-f551180c'
sudo loginctl enable-linger 'vsd'
```

Run them on the server. sudo ignores a rule file with a dot in its name, so
the rule takes effect only after `visudo` accepted it. vsd never changes the
host itself. It prints only the steps the server still needs: this binary
already installed and owned by root, a sudo rule that already lets you run the
server as the runtime account, or linger already enabled is listed under `Already in place` instead, so running `vsd server install` again
prints nothing new to run. Linger keeps the
runtime account's systemd user manager running without a login; without it
the server refuses every operation and says so.

## 5. Create a Store

```sh
vsd store init box/main
```

The answer contains the Store's ID and the lines to add to the profile:

```toml
[stores.main]
id = "4b1e3c1a-…"
```

Add them to `box.toml`. From now on `box/main` is a Target. `vsd store show
-t box/main` prints the same facts again, and `vsd version -t box/main` the
versions of the client and of that server.

Then check the host:

```sh
vsd doctor -t box/main
```

```text
Doctor of box/main · vsd 0.10.0 (protocol 41) · vsd-server 0.10.0 (protocol 41)
  ok       server        vsd-server 0.9.0
  ok       linger        enabled for vsd
  ok       user manager  runs for vsd
  ok       podman        Podman 5.4.2
  ok       quadlet       /usr/libexec/podman/quadlet makes the services
  ok       network       network-online.target is active
  ok       journal       /var/log/journal keeps the journal
  ok       isolation     no Installation reaches another's services by address
  ok       store         Store main 4b1e3c1a-…, schema 18
  ok       free space    41230 MiB free on the file system of /srv/vsd/.local/share/vsdeploy/stores/main
```

A `problem` line says what to do; `vsd doctor` then exits 1. It changes
nothing, and it also answers where no command can run yet (no linger, no
Store, another `vsd-server` version).

A Store that must not be changed by habit can be marked:

```toml
[stores.main]
id = "4b1e3c1a-…"
protected = true          # every command that changes something asks first
```

Do it for a Store with production in it. The context remembers the Installation of
your last command, so after `vsd deploy -i production` the next command without
`-i` acts on production too, and with `--yes` nobody asks.

On a protected Target a command of one Installation asks you to type its
whole address, such as `prod/main/shop/web` ([confirmation](operations.md#confirmation)).

## 6. Point a working copy at the Target

In each Project directory:

```sh
vsd context use box/main     # kept in .vsd/context.toml, never committed
```

Or pass `-t box/main` to a command, or set `VSD_TARGET=box/main`
([the context](concepts.md#the-context)).

## Upgrading vsd later

Client and server must be the same build: version and protocol. Between
releases the protocol can change while the version stays, so a `vsd` built
from newer sources needs its own `vsd-server` too. One person upgrades the
server, in this order:

1. Wait until no operation runs: `vsd operation list` shows none that is
   accepted or running. The new server refuses to finish an operation the old one
   accepted.
2. Back up each Store with the server that is still installed:

   ```sh
   ssh admin@box sudo -n -u vsd /usr/local/bin/vsd-server store backup main /srv/vsd/before-upgrade.tar
   ```

   A newer server may update the Store in its first session, and an older one
   cannot open it after that. This backup is the only way back to the older version.
3. Install the new `vsd` on your machine ([the client](#1-the-client)).
4. `vsd server upgrade box`, and run the printed `sudo install` line on the
   server. The sudo rule and linger stay as they were, so `upgrade` does not
   print them again.
5. `vsd doctor -t box/main`.

Everyone else then installs only the new `vsd`. An older `vsd` is refused with
`version_mismatch` until then: do not answer it with `vsd server upgrade`,
which would put the older server back. From 0.9.0 on that command refuses to
replace a server of a newer protocol; `--allow-downgrade` lifts the guard, for a
server whose Stores you then restore from the backup.

A `vsd-server` of another build than the client (one left from an earlier
`install.sh`) is refused once it is uploaded and asked for its build, before
anything is installed. `vsd version` shows both builds, and
which side to upgrade, also when they differ.

## Next

[First deploy](first-deploy.md).
