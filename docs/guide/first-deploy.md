# First deploy

The `single` example from scaffold to a running service. It assumes a Target
`box/main` from [Install](install.md).

## 1. Create the Project

```sh
vsd project scaffold ./hello --template single --backend podman-quadlet
cd hello
```

You get `README.md`, `app.py`, `config/settings.json.example`,
`deploy/Containerfile`, `deploy/project.toml` (commented) and a fresh
identity in `deploy/.project-id`. Commit it all if you use Git; vsd does not
need Git.

```sh
vsd project check     # the manifest, the Containerfile rules, the source selection; no SSH
vsd project files     # exactly which files a publish would send
```

`project check` runs the same validation the server runs at publish, so most
mistakes show up here. See [Writing a Project](projects.md).

## 2. Publish a Release

```sh
vsd context use box/main
vsd release publish
```

`context use` chooses where the commands of this working copy act: from now
on they need no `-t box/main`. It only reads the Remote profile; nothing
contacts the server yet. `vsd context` shows the choice, and
[The context](concepts.md#the-context) explains it.

Before it sends anything, a command that changes something says on standard
error what it acts on and where each value came from that you did not
write: `release publish on box/main (context)`.

vsd packs the selected files into an archive with a checksum per file,
uploads it and waits while the server builds the images. The first build
pulls base images and takes longest. The answer names the new Release, by
its sequence number, version and the start of its ID:

```text
Release 1 (1.0.0) published on box/main · 9f3e1a2b · built app
```

A shown ID prefix can be typed back wherever a command takes the ID;
`-o wide` shows whole IDs, `-q` only the ID, `-o json` the JSON document.

`vsd release list` shows every Release of the Project, newest first.

## 3. Create an Installation

```sh
vsd installation create web
```

vsd asks where to publish the port of the application. Ports in the manifest
are container ports with names (`ports = { http = 8080 }` on service `app`);
each Installation has its own port on the server. Answer `8080`:

```text
Port app.http (8080 in the container): publish it on the server at port or ADDRESS:PORT (Enter: not at all): 8080
```

This binds `127.0.0.1:8080`; `0.0.0.0:8080` is for every address. In a script,
say it with `--port app.http=8080 --yes`. `vsd installation edit` changes it
later.

The Installation has no files and runs nothing yet. The one you just
created is now the context's: the commands below act on `web` without
naming it. Elsewhere its name works as `-i web`; so does its ID.

## 4. Give it a configuration

```sh
vsd config init
```

This copies the Release's example files into a private local copy:
`.vsd/config/box/main/web/settings.json` (mode 0600, `.vsd/` is excluded
from Git). Edit it:

```sh
vsd config edit              # opens $VISUAL, else $EDITOR, else vi
```

`settings.json` should read `{"message": "Hello from web"}`. Send it as a
Revision:

```sh
vsd config push
```

The answer names the new Revision by its number:
`Revision #1 pushed to web · Release 1 (1.0.0) · settings.json`.
A push sends every file of the copy; the server refuses it if a required
config is missing or a file is not declared by the Release.

## 5. Deploy

```sh
vsd deploy
```

`deploy` runs three operations and stops at the first that fails:

1. **Prepare** renders the unit files for the newest Revision, creates
   missing volumes, checks the host port is free among vsd's Installations
   (Promote also checks that nothing else on the host uses it).
2. **Check** runs `python /app/app.py check` (the manifest's `[[checks]]`)
   in a one-off container with the new configuration. A failed check ends
   here; nothing running is touched, and what the check printed follows the
   error ([Check](deploying.md#check)).
3. **Promote** stops the running version (none yet), starts the new one and
   waits until every service is ready: here, until its health check passes.

Because the Installation came from the context, `deploy` asks before the
Promote, when the Plan is known and nothing runs differently yet:

```text
deploy of box/main/my-app/web (context) · Revision #1 · Release 1 (1.0.0)
  ✓ prepare  starts app                       1.4s
  ✓ check    1 check passed                   0.9s
             └ ✓ app                          0.9s

Deploy of box/main/my-app/web: first start, Revision #1
  STARTS WITH
  Release        1 (1.0.0)
  Port app.http  127.0.0.1:8080
  Files          settings.json

  SERVICE        ACTION  WHY
  app            starts  first start

Continue? [y/N]
```

`vsd deploy -t box/main -i web` names everything and does not ask; `--yes`
answers in advance, which a script needs ([confirmation](operations.md#confirmation)).

Each step prints one line on stderr as it finishes, the Check also a line
per check under its own (here one, named after its service `app`), then
the answer what runs: `web runs Revision #1 · Release 1 (1.0.0)`. On the server, `curl
http://127.0.0.1:8080/` answers `Hello from web`.

## 6. Look at it

```sh
vsd installation show        # summary, resources, newest Revision, what runs now
vsd logs --lines 50          # the newest lines of every service
```

`installation show` names the running Revision and shows the service `app`
as `running`.

```sh
vsd revision list            # every Revision, newest first, with its status: active, prepared, ran before,
                             # never ran, or what went wrong, such as did not start
vsd operation list -i web    # what was done to the Installation, by anyone
```

Each Revision stays available: `vsd rollback` brings the previous one back
([roll back](update-and-rollback.md#roll-back)).

## 7. Change something

Change the message, push, deploy:

```sh
vsd config edit
vsd config push
vsd deploy
```

A port changes with one command. It shows what changes, asks, and restarts
only the service it is about:

```sh
vsd installation set --port app.http=8081
```

Now try a bad one: add an unknown key to `settings.json`, push and deploy.
The check fails, `deploy` stops before Promote and the service keeps answering
with the previous message. Fix the file, push and deploy again.

## 8. Stop, start, restart, remove

```sh
vsd stop           # stops every service; it stays down after a reboot
vsd start          # starts the active version again and waits until ready
vsd restart        # stop and start in one operation
vsd installation remove web
```

A started Installation comes back by itself after the server reboots; a
stopped one does not. Removal deletes the Installation's units, containers,
network, volumes and configuration; `installation remove` takes the
Installation as its argument, and with volumes it asks you to type the
name (`--yes` in scripts).

## Next

- [Writing a Project](projects.md) for your own application.
- [Update and roll back](update-and-rollback.md) to ship new code.
