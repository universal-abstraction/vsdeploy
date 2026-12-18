"""Rehearse the compatibility fixture described in fixtures/compatibility/."""

import hashlib
import json
import re
import shlex
import shutil
import subprocess
import tomllib
from pathlib import Path

import local_vm
from vm_experiment_a1 import require
from vm_suite_features import Commands
from vm_suite_step3 import profiles
from vm_suite_step5 import copy_dir, succeeded, write_message, write_settings

TARGET = "vm-sudo/main"
NAME = "compat"
PORT = 18308
LIVE = "compatibility baseline"
DIRTY = "local-only edit"
ROW = [1, "synthetic compatibility row"]
DB = "/state/primary/data.sqlite"
DUMP = "compatibility-app.sql"
BACKUP = "compatibility-store.tar"
# What a later version's migration tests read: the guest's two backups, the
# local state the client wrote, and the CLI JSON it printed.
CAPTURED_CLI = {
    "store-show": ("store", "show", "-t", TARGET),
    "release-list": ("release", "list"),
    "revision-list": ("revision", "list", "-i", NAME),
    "installation-show": ("installation", "show", NAME),
    "operation-list": ("operation", "list"),
    "operation-list-local": ("operation", "list", "--local"),
    "context-show": ("context", "show"),
    "project-check": ("project", "check"),
    "version": ("version", "-t", TARGET),
}


def admin_steps(c, action):
    result = c.data("server", action, "vm-sudo", project=False)
    for command in result["commands"]:
        c.guest(command, runtime=False)
    return result


def seed(c):
    profiles(c.directory, c.booted)
    admin_steps(c, "install")
    store = c.data("store", "init", TARGET, project=False)
    profiles(c.directory, c.booted, store["id"])
    c.data(
        "project",
        "scaffold",
        c.root,
        "--template",
        "web-sqlite",
        "--backend",
        "podman-quadlet",
        project=False,
    )
    c.data("context", "use", TARGET)
    release = succeeded(c.data("release", "publish"), "first publish")["Release"]
    installation = succeeded(c.data("installation", "create", NAME), "create")["Installation"]
    c.data("context", "use", TARGET, "-i", NAME)
    c.data("config", "init", "-i", NAME)
    write_settings(c.root, NAME, PORT)
    write_message(c.root, NAME, LIVE)
    revision = succeeded(c.data("config", "push", "-i", NAME), "first push")["Revision"]
    c.data("deploy", "-i", NAME)
    sql(c, installation, f"db.execute('INSERT INTO entries VALUES (?, ?)', {ROW!r})")
    return store["id"], installation, release, revision


def sql(c, installation, code, *, redirect=""):
    containers, _ = c.guest(
        "podman ps -q "
        f"--filter label=io.vsdeploy.installation={shlex.quote(installation)} "
        "--filter label=io.vsdeploy.service=app"
    )
    require(len(containers.splitlines()) == 1 and containers, f"expected one app container: {containers}")
    script = f"import json, sqlite3, sys\nwith sqlite3.connect({DB!r}) as db:\n    {code}\n"
    return c.guest(
        f"umask 077; podman exec -i {shlex.quote(containers)} python -c {shlex.quote(script)}{redirect}"
    )[0]


def rows(c, installation):
    return json.loads(
        sql(c, installation, "print(json.dumps(db.execute('SELECT * FROM entries').fetchall()))")
    )


def endpoint(c):
    script = f"import urllib.request; print(urllib.request.urlopen('http://127.0.0.1:{PORT}/', timeout=5).read().decode())"
    return c.guest(f"python3 -c {shlex.quote(script)}", runtime=False)[0]


def snapshot(c):
    shown = c.data("installation", "show", NAME)
    summary = shown["summary"]
    service = shown["runtime"]["Observed"]["services"]["app"]
    return {
        "store": c.data("store", "show", "-t", TARGET, project=False),
        "installation": summary,
        "resources": shown["resources"],
        "releases": c.data("release", "list"),
        "revisions": c.data("revision", "list", "-i", NAME),
        "operations": c.data("operation", "list"),
        "runtime": {"state": service["state"], "started_at": service["facts"]["started_at"]},
        "rows": rows(c, summary["id"]),
        "endpoint": endpoint(c),
        "copy": (copy_dir(c.root, NAME) / "settings.json").read_text(),
    }


def same_snapshot(before, after):
    for field, expected in before.items():
        require(after[field] == expected, f"{field}: expected {expected!r}, observed {after[field]!r}")


def error(c, *command, code, status):
    out, _ = c.cli(*command, "--json", expected=status)
    answer = json.loads(out)
    require(answer["schema"] == 12 and answer["error"]["code"] == code, f"{command}: {answer}")
    c.errors[f"error-{code.replace('_', '-')}"] = out
    return answer["error"]


def history(c, store, installation, first_release, first_revision):
    second_release = succeeded(c.data("release", "publish"), "second publish")["Release"]
    copy = copy_dir(c.root, NAME) / "settings.json"
    copy.write_text('{"message":"rejected","unexpected":true}\n')
    second_revision = succeeded(c.data("config", "push", "-i", NAME), "second push")["Revision"]
    rejected = error(c, "deploy", "-i", NAME, status=3, code="check_failed")
    steps = [step["operation"]["kind"] for step in rejected["steps"]]
    require(steps == ["Prepare", "Check"], f"negative Check must block Promote: {steps}")
    check = rejected["operation"]
    require(check["detail"]["Checked"]["passed"] is False, f"negative Check: {check}")

    failed = error(c, "installation", "create", NAME, status=1, code="operation_failed")
    require(
        "Failed" in failed["operation"]["state"], f"duplicate create must be recorded as failed: {failed}"
    )
    write_message(c.root, NAME, DIRTY)
    state = snapshot(c)
    releases = state["releases"]["releases"]
    require(state["store"]["id"] == store and state["store"]["schema"] == 11, "Store identity or schema")
    require(state["installation"]["id"] == installation, "Installation identity")
    require(
        [(entry["id"], entry["sequence"]) for entry in releases] == [(second_release, 2), (first_release, 1)],
        f"Release order and identity: {releases}",
    )
    revisions = state["revisions"]["revisions"]
    require(
        [(entry["revision"]["id"], entry["revision"]["release"], entry["active"]) for entry in revisions]
        == [(second_revision, second_release, False), (first_revision, first_release, True)],
        f"Revision links and active selection: {revisions}",
    )
    first, second = revisions[1]["revision"], revisions[0]["revision"]
    require(
        first["number"] == 1 and second["number"] == 2 and second["derived_from"] == first_revision,
        "Revision ancestry",
    )
    bindings = {name: resource["id"] for name, resource in state["resources"].items()}
    require(
        set(bindings) == {"primary", "audit"} and first["bindings"] == second["bindings"] == bindings,
        "volume bindings",
    )
    require(state["rows"] == [ROW] and state["endpoint"] == LIVE, f"database or endpoint: {state}")
    return state, check, failed["operation"]


def verify_local(c, store, installation, check, failed):
    context = c.data("context", "show")
    selection = context["context"]
    require(
        selection["target"] == TARGET
        and selection["store"] == store
        and selection["installation"]["id"] == installation,
        f"context must select the fixture Installation: {context}",
    )
    manifest = c.data("project", "check")
    out, _ = c.cli("operation", "list", "--local", "-o", "json", project=False)
    tickets = json.loads(out)
    for operation in (check, failed):
        identifier = operation["operation"]
        seen = c.data("operation", "show", identifier, project=False)
        require(
            seen["sent_here"] and seen["operation"] == operation,
            f"ticket did not reopen its operation: {seen}",
        )
        require(
            identifier in {ticket["operation"] for ticket in tickets["result"]["tickets"]},
            f"ticket missing: {identifier}",
        )
    profile = (c.directory / "config/vsdeploy/remotes/vm-sudo.toml").read_text()
    require(tomllib.loads(profile)["stores"]["main"]["id"] == store, "Remote profile must pin the Store ID")
    dirty = error(c, "deploy", "-i", NAME, status=1, code="unpushed_changes")
    require("settings.json" in json.dumps(dirty), f"dirty file not named: {dirty}")
    return {
        "context": context,
        "manifest_check": manifest,
        "profile": profile,
        "manifest": (c.root / "deploy/project.toml").read_text(),
        "tickets": tickets,
        "dirty": dirty,
    }


def restore(c, installation):
    c.guest(f'umask 077; vsd-server store backup main "$HOME/{BACKUP}"')
    dump = (
        r"print('\n'.join(db.iterdump())); "
        "print('PRAGMA user_version = %d;' % db.execute('PRAGMA user_version').fetchone()[0])"
    )
    sql(c, installation, dump, redirect=f' > "$HOME/{DUMP}"')
    sql(c, installation, "db.execute('DELETE FROM entries')")
    require(rows(c, installation) == [], "delete the fixture row before restoring")
    c.guest('mv "$HOME/.local/share/vsdeploy/stores/main" "$HOME/compatibility-original-store"')
    c.guest(f'vsd-server store restore main "$HOME/{BACKUP}"')
    require(rows(c, installation) == [], "Store restore must leave the SQLite volume empty")
    code = (
        "from pathlib import Path; path = Path(db.execute('PRAGMA database_list').fetchone()[2]); "
        "scratch = path.with_suffix('.restore'); "
        "restored = sqlite3.connect(scratch); restored.executescript(sys.stdin.read()); restored.close(); "
        "scratch.replace(path)"
    )
    # Use the logical dump in the original owned volume. The application has
    # no data writers, and opening a scratch database leaves the live one
    # readable until the replacement is complete.
    sql(c, installation, code, redirect=f' < "$HOME/{DUMP}"')


def cases(vsd, booted, directory, report):
    for variable in list(vsd.env):
        if variable.startswith("VSD_"):
            del vsd.env[variable]
    c = Commands(vsd, booted, directory)
    c.errors = {}
    report["machine_id"] = booted.machine_id
    report["commands"] = c.entries
    store, installation, first_release, first_revision = seed(c)
    before, check, failed = history(c, store, installation, first_release, first_revision)
    report["before"] = before
    local = verify_local(c, store, installation, check, failed)
    restore(c, installation)
    report["after"] = after = snapshot(c)
    same_snapshot(before, after)
    same_snapshot(local, verify_local(c, store, installation, check, failed))

    # Pull into another working directory to prove the backup carries the
    # active Revision's configuration while keeping the original edit intact.
    clean = directory / "clean-project"
    shutil.copytree(c.root, clean, ignore=shutil.ignore_patterns(".vsd"))
    c.data("config", "pull", "-t", TARGET, "-i", NAME, "--revision", first_revision, project=clean)
    restored = json.loads((copy_dir(clean, NAME) / "settings.json").read_text())
    require(restored == {"message": LIVE}, f"restored active config: {restored}")
    report["restored_config"] = restored
    report["fixture"] = capture(c, directory / "fixture")


def capture(c, fixture):
    """Keep the fixture bytes in `fixture/` with their SHA-256, the commit
    that produced them and the format versions they carry. The run
    directory's path is replaced by `@RUN@`; nothing else is changed."""
    shutil.rmtree(fixture, ignore_errors=True)
    files = {}
    for name in (BACKUP, DUMP):
        fetched = c.booted.remote(f'cat "$HOME/{name}"', runtime=True, timeout=120)
        require(fetched.returncode == 0 and fetched.stdout, f"fetch {name}: {fetched.stderr.decode()[-300:]}")
        files[f"guest/{name}"] = fetched.stdout
    for source, prefix in (
        (c.root / "deploy", "project/deploy"),
        (c.root / ".vsd", "project/.vsd"),
        (c.directory / "config/vsdeploy", "home/config/vsdeploy"),
        (c.directory / "state/vsdeploy", "home/state/vsdeploy"),
    ):
        for path in sorted(source.rglob("*")):
            if path.is_file() and path.stat().st_size:
                files[f"{prefix}/{path.relative_to(source)}"] = path.read_bytes()
    for name, command in CAPTURED_CLI.items():
        out, _ = c.cli(*command, "--json", project=command[0] not in {"store", "version"})
        files[f"cli/{name}.json"] = out.encode() + b"\n"
    for name, out in c.errors.items():
        files[f"cli/{name}.json"] = out.encode() + b"\n"

    run = str(c.directory).encode()
    normalized = []
    for name, data in files.items():
        if run in data:
            files[name] = data.replace(run, b"@RUN@")
            normalized.append(name)
        for leak in (str(Path.home()).encode(), str(local_vm.ROOT).encode(), b"PRIVATE KEY"):
            require(len(leak) < 2 or leak not in files[name], f"{name} would keep {leak.decode()!r}")
    for name, data in files.items():
        path = fixture / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    version = json.loads(files["cli/version.json"])["result"]
    store = json.loads(files["cli/store-show.json"])["result"]
    manifest = tomllib.loads(files["project/deploy/project.toml"].decode())
    protocol = re.search(
        r"pub const PROTOCOL: u32 = (\d+);",
        (local_vm.ROOT / "crates/vsdeploy-protocol/src/lib.rs").read_text(),
    )
    git = ("git", "-C", str(local_vm.ROOT))
    commit = subprocess.run([*git, "rev-parse", "HEAD"], capture_output=True, text=True, check=True).stdout
    dirty = subprocess.run([*git, "status", "--porcelain"], capture_output=True, text=True, check=True).stdout
    require(protocol, "protocol version not found")
    description = {
        "client_version": version["client_version"],
        "server_version": version["server"]["version"],
        "commit": commit.strip(),
        "clean_tree": not dirty.strip(),
        "formats": {
            "protocol": int(protocol.group(1)),
            "store": store["schema"],
            "cli_json": json.loads(files["cli/context-show.json"])["schema"],
            "manifest": manifest["schema"],
        },
        "normalized": {"@RUN@": "the run directory", "files": sorted(normalized)},
        "files": {name: hashlib.sha256(data).hexdigest() for name, data in sorted(files.items())},
    }
    (fixture / "fixture.json").write_text(json.dumps(description, indent=2) + "\n")
    (fixture / "SHA256SUMS").write_text(
        "".join(f"{digest}  {name}\n" for name, digest in description["files"].items())
    )
    return {key: description[key] for key in ("client_version", "commit", "clean_tree", "formats")}
