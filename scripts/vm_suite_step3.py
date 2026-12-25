"""Native check of the Release family: the real `vsd` and `vsd-server` against rootless Podman and the runtime
account's user manager in a disposable VM, through both access modes.

Cases: `vsd server install` and the administrator's printed commands; Store
init; publish, list and show over sudo and direct access; interruptions of a
publish while it builds (cancel, the worker unit stopped, a reboot: A3 for the
Release family) with what each leaves behind; remove and prune; Store backup
and restore; a host without linger refusing submissions. Runs only on a new
clone of a frozen disposable base; the guest is checked before anything runs.
The report is written to the run directory, outside the tree.
"""

import json
import os
import shlex
import subprocess
import time
import uuid
from pathlib import Path

import local_vm
from vm_experiment_a1 import require, require_disposable, sudo

SLOW_BUILD = "RUN sleep 120\n"


class Vsd:
    """The client on the host with its own Remote profiles and tickets."""

    def __init__(self, binary, directory):
        self.binary = binary
        self.env = dict(os.environ)
        self.env.update(
            XDG_CONFIG_HOME=str(directory / "config"),
            XDG_STATE_HOME=str(directory / "state"),
        )

    def __call__(self, *args, project=None, check=True, timeout=1800, env=None):
        # `-C DIR` is the one global option; the others follow the command.
        argv = [str(self.binary)]
        if project:
            argv += ["-C", str(project)]
        argv += [*(str(arg) for arg in args), "--json"]
        result = subprocess.run(
            argv,
            capture_output=True,
            env={**self.env, **(env or {})},
            timeout=timeout,
        )
        document = json.loads(result.stdout or b"{}")
        if check:
            require(result.returncode == 0, f"vsd {' '.join(map(str, args))}: {document}")
        return document.get("result", document)


def profiles(directory, booted, store=None):
    """Remote profiles `vm-sudo` and `vm-direct` for the guest's runtime account.

    The suites run without a terminal, so no command may ask: the person's
    setting is `confirm = "never"`, and a removal, which asks whatever the
    setting when its scope comes from the context, writes its Target (D31).
    """
    remotes = directory / "config/vsdeploy/remotes"
    remotes.mkdir(parents=True, exist_ok=True)
    local_vm.private(remotes.parent / "config.toml", 'schema = 1\nconfirm = "never"\n')
    stores = f'\n[stores.main]\nid = "{store}"\n' if store else ""
    for name, host, access in (
        ("vm-sudo", booted.admin, 'mode = "sudo"\nruntime_user = "runtime"'),
        ("vm-direct", booted.runtime, 'mode = "direct"'),
    ):
        text = (
            f'schema = 2\n\n[connection]\nhost = "{host}"\nssh_config = "{booted.config}"\n\n'
            f'[access]\n{access}\n\n[server]\nbinary = "/usr/local/bin/vsd-server"\n{stores}'
        )
        local_vm.private(remotes / f"{name}.toml", text)


def install(vsd, booted):
    installation = vsd("server", "install", "vm-sudo")
    for command in installation["commands"]:
        result = booted.remote(command, timeout=60)
        require(result.returncode == 0, f"{command}: {result.stderr.decode()[-300:]}")
    upgraded = vsd("server", "upgrade", "vm-sudo")
    require(upgraded["installed_version"] == installation["version"], "upgrade sees the installed version")
    require(upgraded["installed_protocol"] == installation["protocol"], "upgrade sees the installed protocol")
    require(
        upgraded["commands"] == [], f"upgrade over the same build needs no admin step: {upgraded['commands']}"
    )
    return installation


def project(vsd, directory):
    root = directory / "app"
    vsd("project", "scaffold", root, "--template", "single", "--backend", "podman-quadlet")
    vsd("context", "use", "vm-sudo/main", project=root)
    return root


def slow(root, enabled):
    """Make the image build last long enough to interrupt it."""
    containerfile = root / "deploy/Containerfile"
    text = containerfile.read_text().replace(SLOW_BUILD, "")
    if enabled:
        text = text.replace("CMD ", SLOW_BUILD + "CMD ", 1)
    containerfile.write_text(text)


def phase(view):
    state = view["operation"]["state"]
    running = state.get("Running") if isinstance(state, dict) else None
    return running and running["phase"]


def wait_building(vsd, booted, operation, timeout=900):
    """Wait until `podman build` runs the slow step, so the interruption hits
    the build itself and not the base image pull before it."""
    log = f"~/.local/share/vsdeploy/stores/main/logs/{operation}.log"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        view = vsd("operation", "show", operation)
        require(view["operation"]["finished_at"] is None, f"{operation} ended before its build: {view}")
        if phase(view) == {"Publish": "BuildingImages"}:
            building = booted.remote(f"grep -q 'RUN sleep' {log}", runtime=True, timeout=30)
            if building.returncode == 0:
                return
        time.sleep(2)
    raise RuntimeError(f"{operation} never reached the slow build step")


def build_containers(booted):
    """Working containers of builds, which a killed build leaves to the recovery."""
    command = "XDG_RUNTIME_DIR=/run/user/$(id -u) podman ps --all --external --format '{{.Names}}'"
    names = booted.remote(command, runtime=True, timeout=60).stdout.decode().split()
    return sorted(name for name in names if name.endswith("-working-container"))


def outcome(vsd, operation):
    """The final state; an operation that did not succeed comes as the
    `operation_failed` error, which carries the operation."""
    document = vsd("operation", "show", operation, "--wait", check=False)
    return document.get("error", document)["operation"]["state"]


def images_of(booted, operation):
    command = (
        "XDG_RUNTIME_DIR=/run/user/$(id -u) podman images -q "
        f"--filter label=io.vsdeploy.operation={shlex.quote(operation)}"
    )
    return booted.remote(command, runtime=True, timeout=60).stdout.decode().split()


def interruption(vsd, booted, root, how, store):
    """Start a slow publish, interrupt it while it builds, observe the result."""
    slow(root, True)
    started = vsd("release", "publish", "--no-wait", project=root)["operation"]["operation"]
    wait_building(vsd, booted, started)
    if how == "cancel":
        cancel = vsd("operation", "cancel", started)
        require("Succeeded" in cancel["operation"]["state"], f"cancel: {cancel}")
    elif how == "stop-worker":
        unit = f"vsdeploy-{store}-op-{started}.service"
        stopped = booted.remote(
            f"XDG_RUNTIME_DIR=/run/user/$(id -u) systemctl --user stop {unit}", runtime=True, timeout=60
        )
        require(stopped.returncode == 0, f"stop {unit}: {stopped.stderr.decode()[-300:]}")
    else:
        reboot(booted)
    state = outcome(vsd, started)
    slow(root, False)
    return dict(
        case=how,
        operation=started,
        state=state,
        images_left=images_of(booted, started),
        build_containers=build_containers(booted),
    )


def reboot(booted, timeout=900):
    try:
        booted.remote("sudo -n systemctl reboot", timeout=30)
    except subprocess.TimeoutExpired:
        pass  # the connection may hang while the guest goes down
    time.sleep(20)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            ready = booted.remote(
                "systemctl is-system-running --wait >/dev/null; sudo -n test -S /run/user/$(id -u runtime)/bus",
                timeout=180,
            )
            if ready.returncode == 0:
                return
        except subprocess.TimeoutExpired:
            pass
        time.sleep(5)
    raise RuntimeError("the guest did not come back after the reboot")


def releases(vsd, root, target="vm-sudo/main"):
    return vsd("release", "list", "-t", target, project=root)["releases"]


def backup_restore(booted):
    commands = [
        "vsd-server store backup main /tmp/vsdeploy-step3.backup",
        "vsd-server store restore copy /tmp/vsdeploy-step3.backup",
        "vsd-server store show copy",
    ]
    results = [booted.remote(command, runtime=True, timeout=120) for command in commands]
    require(all(r.returncode == 0 for r in results), f"backup/restore: {[r.stderr for r in results]}")
    return json.loads(results[-1].stdout)


def without_linger(vsd, booted, root):
    sudo(booted, "loginctl disable-linger runtime")
    refused = vsd("release", "publish", project=root, check=False)
    sudo(booted, "loginctl enable-linger runtime")
    deadline = time.monotonic() + 120
    while booted.remote("sudo -n test -S /run/user/$(id -u runtime)/bus").returncode != 0:
        require(time.monotonic() < deadline, "the user manager did not come back with linger")
        time.sleep(2)
    error = refused.get("error", {})
    require(error.get("code") == "refused" and "linger" in error.get("message", ""), f"{refused}")
    return error


def cases(vsd, booted, directory, report):
    """Run every case, recording each result in `report` as it completes, so
    a failure keeps what ran before it."""
    profiles(directory, booted)
    report["install"] = install(vsd, booted)
    store = vsd("store", "init", "vm-sudo/main")
    report["store"] = store
    profiles(directory, booted, store["id"])
    root = project(vsd, directory)
    first = vsd("release", "publish", project=root)
    require("Succeeded" in first["operation"]["state"], f"publish: {first}")
    listed = releases(vsd, root)
    require(len(listed) == 1, f"one Release: {listed}")
    require(releases(vsd, root, "vm-direct/main") == listed, "direct access sees the same Store")
    report["show"] = vsd("release", "show", listed[0]["id"], project=root)
    report["interruptions"] = [
        interruption(vsd, booted, root, how, store["id"]) for how in ("cancel", "stop-worker", "reboot")
    ]
    for entry in report["interruptions"]:
        require("Succeeded" not in entry["state"], f"an interrupted publish must not succeed: {entry}")
        require(not entry["build_containers"], f"an interrupted publish leaves no container: {entry}")
    require(len(releases(vsd, root)) == 1, "no Release from an interrupted publish")
    for _ in range(2):
        vsd("release", "publish", project=root)
    report["prune"] = vsd("release", "prune", "--keep", "1", "--yes", "-t", "vm-sudo/main", project=root)
    kept = releases(vsd, root)
    require(len(kept) == 1, f"prune keeps one: {kept}")
    removed = vsd("release", "remove", kept[0]["id"], "-t", "vm-sudo/main", project=root)
    require(not releases(vsd, root), f"remove: {removed}")
    report["backup"] = backup_restore(booted)
    report["without_linger"] = without_linger(vsd, booted, root)


DIAGNOSTICS = {
    # The newest operations last, so the cut to the newest 20000 characters
    # keeps the one that failed.
    "operation_logs": "for f in $(ls -1tr ~/.local/share/vsdeploy/stores/*/logs/*.log | tail -n 6); do "
    'echo "== $f"; tail -n 120 "$f"; done',
    "images": "podman image ls --all --no-trunc --quiet | sort -u | xargs -r podman image inspect "
    "--format '{{.Id}} created={{.Created}} parent={{.Parent}} labels={{.Labels}}'",
    "containers": "podman ps --all --external --no-trunc",
    "units": "systemctl --user list-units --all 'vsdeploy-*' --no-pager",
}


def diagnostics(booted):
    """What the runtime account's Store and Podman hold, read before the VM stops."""
    found = {}
    for name, command in DIAGNOSTICS.items():
        try:
            result = booted.remote(
                "export XDG_RUNTIME_DIR=/run/user/$(id -u); " + command, runtime=True, timeout=120
            )
            found[name] = (result.stdout + result.stderr).decode(errors="replace")[-20000:]
        except subprocess.SubprocessError as error:
            found[name] = f"not collected: {error}"
    return found


def run(args, suite="step3", run_cases=cases):
    """Run `run_cases` of `suite` on a new clone of the frozen base."""
    base = args.base.resolve()
    manifest = json.loads((base / "base.json").read_text())
    require(manifest.get("kind") == "vsdeploy-test-vm-base", "not a vsdeploy test VM base")
    vsd_binary = Path(args.vsd).resolve()
    require(
        vsd_binary.is_file() and (vsd_binary.parent / "vsd-server").is_file(),
        "build vsd and vsd-server first",
    )
    disk = Path(manifest["image"])
    directory = (args.directory or local_vm.ROOT / f".out/vm-runs/{suite}-{uuid.uuid4().hex}").resolve()
    local_vm.check_paths(directory, disk)
    local_vm.prepare(directory, disk, manifest["sha512"], clone=True)
    with local_vm.guest(directory, args.accel, args.boot_timeout) as booted:
        require_disposable(booted)
        vsd = Vsd(vsd_binary, directory)
        report = dict(suite=suite, passed=True, cases={})
        try:
            run_cases(vsd, booted, directory, report["cases"])
        except (RuntimeError, subprocess.SubprocessError, json.JSONDecodeError, KeyError) as error:
            report.update(passed=False, error=str(error), diagnostics=diagnostics(booted))
    report["base"] = manifest.get("versions")
    path = directory / f"{suite}-report.json"
    local_vm.private(path, json.dumps(report, indent=2, default=str) + "\n")
    for entry in report.get("cases", {}).get("interruptions", []):
        print(
            f"{entry['case']}: {entry['state']} images left: {len(entry['images_left'])}"
            f" build containers: {len(entry['build_containers'])}"
        )
    print(("PASSED" if report["passed"] else "FAILED: " + report["error"]) + f"; report: {path}", flush=True)
    return 0 if report["passed"] else 1
