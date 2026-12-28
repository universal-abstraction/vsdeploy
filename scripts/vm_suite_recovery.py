"""Native check of what a person does after something went wrong, each case
as docs/guide/ describes it:

- a unit file edited on the server by hand: a deploy that keeps the service is
  refused before anything stops, the application answers and comes back after a
  reboot, and `vsd restart` puts vsd's definition back;
- a CI job whose deploy fails, with the script of the guide: a refused deploy
  leaves what runs alone, a version that does not become ready is taken back;
- a setting changed after a rollback: the local copy went back with the code,
  so an edit, a push and a deploy are enough; an edit from before the rollback
  is kept and pushed for the Release that runs;
- a database that recovers for longer than a minute after a crash is left to
  finish: its health check fails all that time and nothing kills it;
- the server is lost: a Store backup and a database dump, the commands of the
  guide on an empty host, and every row is there once.
"""

import os
import re
import shlex
import shutil
import subprocess
import time

import local_vm
import vm_suite_configuration
from vm_common import (
    TARGET,
    deploy,
    failed,
    fetch,
    first_deploy,
    http,
    reboot,
    remove,
    require,
    runtime,
    runtime_view,
    succeeded,
    volumes,
    wait_for,
    write_message,
)

WEB_PORT = 18401
SHOP_PORT = 18402
ID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
PASSWORD = "vm-recovery-password-1"
# Longer than the health check of the web-postgres template allowed until
# 0.9.0: 60 s, then 5 checks of 5 s, each waiting for up to 5 s.
RECOVERY_SECONDS = 130


def edited_unit(vsd, booted, root, report):
    """An edit on the server is found before a deploy stops or starts anything."""
    found = runtime(booted, "ls ~/.config/containers/systemd/vsdeploy-*/*/*-app.container")
    unit = found.stdout.decode().strip()
    require(unit and len(unit.split()) == 1, f"one unit of the application: {unit!r}")
    edited = runtime(booted, f"echo '# by hand' >> {unit} && systemctl --user daemon-reload")
    require(edited.returncode == 0, f"cannot edit the unit: {edited.stderr.decode()}")
    refused = deploy(vsd, root, "web", check=False)
    report["edited_unit"] = refused.get("error", refused)
    require("was changed on the server" in str(refused), f"the edit is named: {refused}")
    require("Restart" in str(refused["error"]), f"with the way on: {refused}")
    require(fetch(booted, WEB_PORT) == "first", "the application keeps answering")
    view = vsd("installation", "show", "web", project=root)
    require(view["runtime"]["Observed"]["autostart"] is True, f"autostart stays on: {view['runtime']}")
    require(view["summary"]["attention"] is None, f"nothing is broken: {view['summary']}")
    reboot(booted)
    require(wait_for(booted, WEB_PORT, "first"), "the application comes back after a reboot")
    succeeded(vsd("restart", "-i", "web", project=root), "restart")
    text = runtime(booted, f"cat {unit}").stdout.decode()
    require("# by hand" not in text, "the restart puts vsd's definition back")
    succeeded(deploy(vsd, root, "web")["steps"][-1], "deploy after the restart")


def setting_after_rollback(vsd, booted, root, first_release, report):
    """After a rollback a changed setting goes to the server with the code that runs."""
    app = root / "app.py"
    app.write_text(app.read_text() + "\n# the second version\n")
    succeeded(vsd("release", "publish", project=root), "publish the second version")

    def second_version():
        # The rollback left this code, so it comes back only when asked for.
        succeeded(vsd("config", "push", "-i", "web", "--allow-rolled-back", project=root), "push")
        deploy(vsd, root, "web")

    second_version()
    vsd("rollback", "-i", "web", project=root)
    write_message(root, "web", "changed after the rollback")
    pushed = vsd("config", "push", "-i", "web", project=root)
    require(pushed["release"] == first_release, f"the copy went back with the code: {pushed}")
    deploy(vsd, root, "web")
    require(fetch(booted, WEB_PORT) == "changed after the rollback", "the new setting runs")

    second = vsd("release", "list", project=root)["releases"][0]["id"]
    vsd("config", "init", "-i", "web", "--release", second, project=root)
    second_version()
    write_message(root, "web", "edited before the rollback")
    vsd("rollback", "-i", "web", project=root)
    refused = vsd("config", "push", "-i", "web", project=root, check=False)
    report["push_for_the_code_left"] = failed(refused, "operation_failed", "PushForRelease")
    vsd("config", "push", "-i", "web", "--release", first_release, project=root)
    deploy(vsd, root, "web")
    require(fetch(booted, WEB_PORT) == "edited before the rollback", "the kept edit runs")


# A check that passes the new version on, whatever its health check says later.
CHECK = 'command = ["python", "/app/app.py", "check"]'
READY = 'test = ["python", "/app/app.py", "ready"]'


def with_vsd(vsd, root):
    """The environment of a shell on this machine that finds `vsd`."""
    tools = root.parent / "ci-bin"
    tools.mkdir(exist_ok=True)
    (tools / "vsd").write_text(f'#!/bin/sh\nexec {shlex.quote(str(vsd.binary))} "$@"\n')
    (tools / "vsd").chmod(0o755)
    return {**vsd.env, "PATH": f"{tools}:{os.environ['PATH']}", "VSD_TARGET": TARGET}


def failed_job(vsd, booted, root, report):
    """The guide's script for a CI job, run by a shell as CI does."""
    require(shutil.which("jq"), "the script of the guide needs jq on this machine")
    env = {**with_vsd(vsd, root), "VSD_INSTALLATION": "web"}

    def active():
        return vsd("installation", "show", "web", project=root)["summary"]["active"]

    def job(release):
        script = documented("When the deploy of a job fails", page="recipes", RELEASE=release)
        done = subprocess.run(
            ["bash", "-e", "-c", script], cwd=root, env=env, capture_output=True, text=True, timeout=900
        )
        require(done.returncode == 1, f"the job fails: {done.returncode} {done.stdout} {done.stderr}")
        return done.stdout + done.stderr

    good = active()
    manifest = root / "deploy/project.toml"
    text = manifest.read_text()
    for name, right in (("refused", CHECK), ("not_ready", READY)):
        require(right in text, f"the single template has {right}")
        manifest.write_text(text.replace(right, right.replace('"/app/app.py"', '"/app/none.py"')))
        release = succeeded(vsd("release", "publish", project=root), f"publish {name}")["Release"]
        report[f"job_{name}"] = job(release)
        now = active()
        if name == "refused":
            require("refused before anything stopped" in report["job_refused"], report["job_refused"])
            require(now["selection"] == good["selection"], f"what ran goes on running: {now}")
        else:
            require(now["release"] == good["release"], f"the earlier code is back: {now}")
        require(fetch(booted, WEB_PORT) == "first", f"the application answers after {name}")
    manifest.write_text(text)


def container(booted, installation, service):
    labels = (
        f"--filter label=io.vsdeploy.installation={installation} --filter label=io.vsdeploy.service={service}"
    )
    return runtime(booted, f"podman ps --quiet {labels}").stdout.decode().strip()


DATA = "/var/lib/postgresql/data"


def long_recovery(booted, installation):
    """Crash the database so that its next start recovers for as long as the
    file `hold` exists: Postgres then asks an archive for its log first, and the
    command that would fetch it waits."""
    command = f"while [ -e {DATA}/hold ]; do sleep 1; done; false"
    psql(booted, installation, f"ALTER SYSTEM SET restore_command = '{command}'")
    crashed = container(booted, installation, "db")
    killed = runtime(
        booted,
        f"podman exec {crashed} touch {DATA}/hold {DATA}/recovery.signal && "
        f"podman kill --signal KILL {crashed}",
    )
    require(killed.returncode == 0, f"cannot crash the database: {killed.stderr.decode()}")
    deadline = time.monotonic() + 60
    while (found := container(booted, installation, "db")) in ("", crashed):
        require(time.monotonic() < deadline, "systemd starts the database again")
        time.sleep(1)
    return found


def slow_recovery(vsd, booted, root, installation, report):
    """The database is killed, and its next start refuses everybody while it
    recovers."""
    recovering = long_recovery(booted, installation)
    started = time.monotonic()
    while time.monotonic() - started < RECOVERY_SECONDS:
        now = container(booted, installation, "db")
        report["recovery_seconds"] = round(time.monotonic() - started)
        require(now == recovering, f"killed after {report['recovery_seconds']} s of its recovery")
        time.sleep(5)
    freed = runtime(booted, f"podman exec {recovering} rm {DATA}/hold")
    require(freed.returncode == 0, f"cannot end the recovery: {freed.stderr.decode()}")
    deadline = time.monotonic() + 120
    while http(booted, SHOP_PORT)[0] != 200:
        require(
            time.monotonic() < deadline, f"the application answers again: {runtime_view(vsd, root, 'shop')}"
        )
        time.sleep(2)
    require(container(booted, installation, "db") == recovering, "the same container finished its recovery")
    psql(booted, installation, "ALTER SYSTEM RESET restore_command")


def documented(section, page="operations", **values):
    """The commands of the guide's section `section`, with the words in
    capitals that stand for something replaced by `values`."""
    guide = (local_vm.ROOT / f"docs/guide/{page}.md").read_text()
    text = guide.split(f"\n### {section}\n", 1)[1].split("\n#", 1)[0]
    commands = "\n".join(re.findall(r"(?ms)^```sh\n(.*?)^```", text))
    require(commands, f"the guide has commands under {section!r}")
    for name, value in values.items():
        require(re.search(rf"\b{name}\b", commands), f"{name} is in the commands of {section!r}")
        commands = re.sub(rf"\b{name}\b", value, commands)
    return commands


def on_server(commands):
    """The commands of a shell of the runtime account, without `vsd` ones."""
    return "set -e\nRUN=\n" + "\n".join(
        line for line in commands.splitlines() if not line.startswith(("vsd ", "ssh "))
    )


def on_this_machine(vsd, root, commands):
    """Run the commands of a person's shell, without those for the server and
    the start, which asks."""
    here = [line for line in commands.splitlines() if not line.startswith(("$RUN ", "vsd start "))]
    script = "set -eo pipefail\n" + "\n".join(here)
    done = subprocess.run(
        ["bash", "-c", script], cwd=root, env=with_vsd(vsd, root), capture_output=True, text=True, timeout=300
    )
    require(done.returncode == 0, f"the guide's commands: {script}\n{done.stdout}{done.stderr}")


def psql(booted, installation, query):
    db = container(booted, installation, "db")
    answer = runtime(booted, f"podman exec {db} psql -U app -At -c {shlex.quote(query)} app")
    require(answer.returncode == 0, f"{query}: {answer.stderr.decode()}")
    return answer.stdout.decode().split()


def lose_server(booted):
    """Nothing of vsd is left on the host but its binary, as on a new one."""
    lost = runtime(
        booted,
        "systemctl --user stop 'vsdeploy-*' ; podman rm --all --force; "
        "podman volume ls --quiet --filter label=io.vsdeploy.store | xargs -r podman volume rm; "
        "podman network ls --quiet --filter label=io.vsdeploy.store | xargs -r podman network rm; "
        "podman images --quiet --filter label=io.vsdeploy.store | sort -u | xargs -r podman rmi --force; "
        "rm -rf ~/.local/share/vsdeploy ~/.config/containers/systemd/vsdeploy-* "
        "~/.config/systemd/user/vsdeploy-* ~/.config/systemd/user/*.wants/vsdeploy-*; "
        "systemctl --user daemon-reload",
        timeout=300,
    )
    require(lost.returncode == 0, f"cannot empty the host: {lost.stderr.decode()[-500:]}")


def lost_server(vsd, booted, root, installation, report):
    """The guide's way to a new host: the Store from its backup, the images
    from a new publish, the database from its dump."""
    http(booted, SHOP_PORT)
    before = psql(booted, installation, "SELECT id FROM visits ORDER BY id")
    saved = runtime(booted, "umask 077; vsd-server store backup main ~/store.tar")
    require(saved.returncode == 0, f"backup: {saved.stderr.decode()}")
    dump = root.parent / "app.sql"
    on_this_machine(vsd, root, f"vsd exec -i shop db pg_dump -U app app > {dump} && gzip {dump}")
    names = volumes(booted, installation)
    configs = vm_suite_configuration.remote_files(booted, installation)
    lose_server(booted)
    require(fetch(booted, SHOP_PORT) is None, "nothing answers on the lost server")

    restored = runtime(booted, "vsd-server store restore main ~/store.tar")
    require(restored.returncode == 0, f"store restore: {restored.stderr.decode()}")
    require(vsd("store", "show", "-t", TARGET)["id"] == vsd.store, "the Store keeps its ID")
    kept = vm_suite_configuration.remote_files(booted, installation)
    require(configs and kept == configs, f"the same files with the same modes: {configs}, now {kept}")
    release = succeeded(vsd("release", "publish", project=root, timeout=3600), "publish")["Release"]
    # Another machine: the configuration comes from the Store.
    vsd("config", "pull", "-i", "shop", "--discard-local", project=root)
    vsd("config", "push", "-i", "shop", "--release", release, project=root)
    refused = vsd("start", "-i", "shop", project=root, check=False)
    missing = re.search(rf"vsdeploy-({ID})-({ID})-({ID})", str(refused))
    require(missing and names == [missing[0]], f"the missing volume is named: {names}, {refused}")
    ids = dict(zip(("STORE", "INSTALLATION", "RESOURCE"), missing.groups(), strict=True))
    made = runtime(booted, on_server(documented("Make a volume again", **ids)))
    require(made.returncode == 0, f"make the volume: {made.stderr.decode()}")
    require(volumes(booted, installation) == names, "the volume is the one the Store knows")
    deploy(vsd, root, "shop")
    unit = f"vsdeploy-{vsd.store}-{installation}-0"
    commands = documented("Put a database dump back", UNIT=unit, DUMP=f"{dump}.gz", NAME="shop")
    stopped = "\n".join(line for line in commands.splitlines() if line.startswith("$RUN "))
    put = runtime(booted, on_server(stopped), timeout=300)
    require(put.returncode == 0, f"the guide's commands: {put.stdout.decode()}{put.stderr.decode()}")
    on_this_machine(vsd, root, commands)
    succeeded(vsd("start", "-i", "shop", project=root), "start")
    versions = psql(booted, installation, "SELECT version FROM schema_version")
    report["schema_versions"] = versions
    require(versions == ["1"], f"each migration is recorded once: {versions}")
    after = psql(booted, installation, "SELECT id FROM visits ORDER BY id")
    require(after[: len(before)] == before, f"every row of before: {before}, now {after}")
    require(len(after) == len(before), f"and no other: {before}, now {after}")
    status, _, body = http(booted, SHOP_PORT)
    require(status == 200 and f"(visit {len(before) + 1})" in body, f"the application goes on: {body}")


def web(vsd, booted, directory, report):
    root, release, _ = first_deploy(
        vsd,
        directory,
        "single",
        "web",
        {"settings.json": '{"message": "first"}'},
        f"app.http={WEB_PORT}",
    )
    edited_unit(vsd, booted, root, report)
    failed_job(vsd, booted, root, report)
    setting_after_rollback(vsd, booted, root, release, report)
    remove(vsd, root, "web")


def shop(vsd, booted, directory, report):
    root, _, _ = first_deploy(
        vsd,
        directory,
        "web-postgres",
        "shop",
        {"db-password": PASSWORD + "\n", "app.env": "GREETING=Hello\n"},
        f"api.http={SHOP_PORT}",
    )
    installation = vsd("installation", "show", "shop", project=root)["summary"]["id"]
    slow_recovery(vsd, booted, root, installation, report)
    lost_server(vsd, booted, root, installation, report)
    remove(vsd, root, "shop")


def cases(vsd, booted, directory, report):
    web(vsd, booted, directory, report.setdefault("web", {}))
    shop(vsd, booted, directory, report.setdefault("shop", {}))
