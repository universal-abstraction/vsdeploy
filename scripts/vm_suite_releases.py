"""Native check of the Release family: the real `vsd` and `vsd-server` against rootless Podman and the runtime
account's user manager in a disposable VM, through both access modes.

Cases: `vsd server install` and the administrator's printed commands; a
repeated `store init`; publish, list and show over sudo and direct access; interruptions of a
publish while it builds (cancel, the worker unit stopped, a reboot: A3 for the
Release family) with what each leaves behind; remove and prune; a host without linger refusing submissions.
"""

import shlex
import time

from vm_common import TARGET, failed, reboot, require, scaffold, slow, sudo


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


def releases(vsd, root, target=TARGET):
    return vsd("release", "list", "-t", target, project=root)["releases"]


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


def store_again(vsd):
    """`store init` of a Store that exists is an answer of the server, which
    was reached, and says how to get the Store's entry."""
    refused = vsd("store", "init", TARGET, check=False)
    error = failed(refused, "refused", f"vsd store show -t {TARGET}")
    require(vsd("store", "show", "-t", TARGET)["id"] == vsd.store, "the Store is the one of before")
    # An error of the server is shown as it wrote it.
    absent = vsd("store", "show", "-t", "vm-sudo/absent", check=False)
    failed(absent, "transport", "Store absent does not exist")
    return error


def cases(vsd, booted, directory, report):
    report["store_again"] = store_again(vsd)
    root = directory / "app"
    scaffold(vsd, root, "single")
    first = vsd("release", "publish", project=root)
    require("Succeeded" in first["operation"]["state"], f"publish: {first}")
    listed = releases(vsd, root)
    require(len(listed) == 1, f"one Release: {listed}")
    require(releases(vsd, root, "vm-direct/main") == listed, "direct access sees the same Store")
    report["show"] = vsd("release", "show", listed[0]["id"], project=root)
    report["interruptions"] = [
        interruption(vsd, booted, root, how, vsd.store) for how in ("cancel", "stop-worker", "reboot")
    ]
    for entry in report["interruptions"]:
        print(
            f"{entry['case']}: {entry['state']} images left: {len(entry['images_left'])}"
            f" build containers: {len(entry['build_containers'])}"
        )
        require("Succeeded" not in entry["state"], f"an interrupted publish must not succeed: {entry}")
        require(not entry["build_containers"], f"an interrupted publish leaves no container: {entry}")
    require(len(releases(vsd, root)) == 1, "no Release from an interrupted publish")
    for _ in range(2):
        vsd("release", "publish", project=root)
    report["prune"] = vsd("release", "prune", "--keep", "1", "--yes", "-t", TARGET, project=root)
    kept = releases(vsd, root)
    require(len(kept) == 1, f"prune keeps one: {kept}")
    removed = vsd("release", "remove", kept[0]["id"], "-t", TARGET, project=root)
    require(not releases(vsd, root), f"remove: {removed}")
    report["without_linger"] = without_linger(vsd, booted, root)
