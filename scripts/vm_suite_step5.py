"""Native check of the deploy family, after the cases of the suites step3
and step4 in the same disposable VM.

Cases, with the single example (one application service with a health
check and a published port):
- settings publish the port; `vsd deploy` prepares, checks and promotes;
  the application answers on the host with its configuration;
- `installation show` observes the running service, its definition and
  autostart; `vsd logs` returns its journal lines;
- a configuration the application's check refuses blocks Promote and leaves
  the running version alone; a corrected one is deployed;
- stop and start, and two reboots: one with the Installation started
  (it comes back by itself), one after stop (it stays down);
- a second Installation asking for the same host port is refused at Prepare.

With the web-sqlite example (two volumes):
- the volumes carry vsd's labels; after one is removed by hand, `vsd start`
  refuses and a start through systemd fails without recreating it empty;
- `installation remove --yes` takes units, containers, network, the
  configuration files and the volumes.
"""

import json
import time
from pathlib import Path

import vm_suite_step3
import vm_suite_step4
from vm_experiment_a1 import require

PORT = 18080
DB_PORT = 18081
RUNTIME_ENV = "export XDG_RUNTIME_DIR=/run/user/$(id -u); "


def runtime(booted, command, timeout=120):
    """A command of the runtime account with its user manager reachable."""
    return booted.remote(RUNTIME_ENV + command, runtime=True, timeout=timeout)


def fetch(booted, port):
    """The application's answer on the guest's loopback, or None."""
    script = (
        "import urllib.request; "
        f"print(urllib.request.urlopen('http://127.0.0.1:{port}/', timeout=5).read().decode())"
    )
    result = booted.remote(f'python3 -c "{script}"', timeout=60)
    return result.stdout.decode().strip() if result.returncode == 0 else None


def succeeded(document, what):
    state = document["operation"]["state"]
    require(isinstance(state, dict) and "Succeeded" in state, f"{what}: {document}")
    return state["Succeeded"]["result"]


def copy_dir(root, name):
    """The configuration copy of an Installation, named after it."""
    return root / ".vsd/config/vm-sudo/main" / name


def write_settings(root, name, port):
    path = copy_dir(root, name).parent / f"{name}.settings.toml"
    path.write_text(f"[ports.app]\nhttp = {port}\n")


def write_message(root, name, message):
    path = copy_dir(root, name) / "settings.json"
    path.write_text(json.dumps({"message": message}))


def runtime_view(vsd, root, name):
    return vsd("installation", "show", name, project=root)["runtime"]


def deploy(vsd, root, name, check=True):
    return vsd("deploy", "-i", name, project=root, check=check, timeout=1800)


def single(vsd, directory):
    root = directory / "web"
    vsd("project", "scaffold", root, "--template", "single", "--backend", "podman-quadlet")
    vsd("context", "use", "vm-sudo/main", project=root)
    succeeded(vsd("release", "publish", project=root), "publish single")
    created = vsd("installation", "create", "web", project=root)
    installation = succeeded(created, "create web")["Installation"]
    vsd("config", "init", "-i", "web", project=root)
    write_settings(root, "web", PORT)
    write_message(root, "web", "first")
    succeeded(vsd("config", "push", "-i", "web", project=root), "push")
    return root, installation


def first_deploy(vsd, booted, root, installation, report):
    deployed = deploy(vsd, root, "web")
    report["deploy"] = [step["operation"]["kind"] for step in deployed["steps"]]
    require(fetch(booted, PORT) == "first", "the application answers with its configuration")
    view = runtime_view(vsd, root, "web")
    report["runtime"] = view
    observed = view.get("Observed", {}) if isinstance(view, dict) else {}
    app = observed.get("services", {}).get("app", {})
    require(app.get("state") == "Running" and app.get("current") is True, f"observed: {view}")
    require(observed.get("autostart") is True, f"autostart after Promote: {view}")
    units = runtime(booted, f"ls ~/.config/containers/systemd/vsdeploy-*/{installation}/")
    require(units.returncode == 0 and b".container" in units.stdout, "units in the Installation's directory")
    logs = vsd("logs", "-i", "web", "--lines", "50", project=root)
    report["logs_truncated"] = logs["truncated"]
    require(" app " in logs["text"], f"journal lines of the service: {logs['text'][-500:]}")
    selected_logs(vsd, root, logs["text"], report)


def selected_logs(vsd, root, default, report):
    """The journal selects what logs ask for (D32): the default holds the
    application's output and of Podman only failing health checks; -v adds the start;
    -vv is every line; --failures has no output; --grep and --since select in the journal."""
    podman = [line for line in default.splitlines() if " app podman: " in line]
    require(all(" app podman: health " in line for line in podman), f"no Podman event but health: {podman}")
    events = vsd("logs", "-i", "web", "-v", project=root)["text"]
    require(" app systemd: started" in events, f"-v shows the start: {events[-500:]}")
    raw = vsd("logs", "-i", "web", "-vv", project=root)["text"]
    require(" app systemd: " in raw, f"-vv shows systemd's lines as they are: {raw[-500:]}")
    failures = vsd("logs", "-i", "web", "--failures", project=root)["text"].splitlines()
    require(all(" systemd: " in line or " podman: " in line for line in failures), f"--failures: {failures}")
    lifecycle = (
        "systemd: started",
        "systemd: starting",
        "systemd: stopped",
        "systemd: stopping",
        "health healthy",
    )
    require(
        not any(word in line for line in failures for word in lifecycle),
        f"--failures shows no lifecycle: {failures}",
    )
    none = vsd("logs", "-i", "web", "--grep", "VSD_NEVER_PRESENT", project=root)
    require(none.get("text", None) == "", f"no match is an empty answer: {none}")
    bad = vsd("logs", "-i", "web", "--grep", "(", project=root, check=False)
    require("Bad pattern" in json.dumps(bad), f"a bad pattern says why: {bad}")
    found = vsd("logs", "-i", "web", "--since", "1h", "--grep", "GET", "--lines", "5", project=root)["text"]
    lines = found.splitlines()
    # Every mode's lines as answered (the newest 40 of each), so a report
    # shows what each selected, not only how many.
    report["logs_selected"] = {
        "default": default.splitlines()[-40:],
        "events": events.splitlines()[-40:],
        "raw": raw.splitlines()[-40:],
        "failures": failures[-40:],
        "grep": lines,
    }
    require(lines and all("GET" in line for line in lines), f"--grep selects in the journal: {found}")


def refused_check(vsd, booted, root, installation, report):
    path = copy_dir(root, "web") / "settings.json"
    path.write_text(json.dumps({"message": "x", "unexpected": True}))
    succeeded(vsd("config", "push", "-i", "web", project=root), "push an invalid configuration")
    failed = deploy(vsd, root, "web", check=False)
    report["failed_check"] = failed.get("error", failed)
    error = failed["error"]
    require(error["code"] == "check_failed", f"a failed Check stops deploy: {failed}")
    require([step["operation"]["kind"] for step in error["steps"]] == ["Prepare", "Check"], "no Promote")
    require(error["operation"]["detail"]["Checked"]["passed"] is False, "the failed Check is in the answer")
    require(fetch(booted, PORT) == "first", "the running version is untouched")
    write_message(root, "web", "second")
    succeeded(vsd("config", "push", "-i", "web", project=root), "push a corrected configuration")
    deploy(vsd, root, "web")
    require(fetch(booted, PORT) == "second", "the corrected configuration runs")


def control_and_reboots(vsd, booted, root, report):
    succeeded(vsd("stop", "-i", "web", project=root), "stop")
    require(fetch(booted, PORT) is None, "nothing answers after stop")
    stopped = runtime_view(vsd, root, "web")["Observed"]
    require(stopped["autostart"] is False, f"stop turns autostart off: {stopped}")
    succeeded(vsd("start", "-i", "web", project=root), "start")
    require(fetch(booted, PORT) == "second", "start brings the version back")
    vm_suite_step3.reboot(booted)
    report["after_reboot_started"] = wait_for(booted, PORT, "second")
    require(report["after_reboot_started"], "a started Installation comes back after a reboot")
    succeeded(vsd("stop", "-i", "web", project=root), "stop before the second reboot")
    vm_suite_step3.reboot(booted)
    time.sleep(30)
    require(fetch(booted, PORT) is None, "a stopped Installation stays down after a reboot")
    succeeded(vsd("start", "-i", "web", project=root), "start after the reboot")


def wait_for(booted, port, expected, timeout=300):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if fetch(booted, port) == expected:
            return True
        time.sleep(5)
    return False


def port_taken(vsd, root, report):
    succeeded(vsd("installation", "create", "web-2", project=root), "create web-2")
    vsd("config", "init", "-i", "web-2", project=root)
    write_settings(root, "web-2", PORT)
    write_message(root, "web-2", "other")
    succeeded(vsd("config", "push", "-i", "web-2", project=root), "push web-2")
    refused = vsd("prepare", "-i", "web-2", project=root, check=False)
    report["port_taken"] = refused.get("error", refused)
    require("already published" in json.dumps(refused), f"the same host port is refused: {refused}")


def volumes(booted, installation):
    """Names of the volumes carrying the Installation's label."""
    result = runtime(
        booted,
        f"podman volume ls --quiet --filter label=io.vsdeploy.installation={installation}",
    )
    return sorted(result.stdout.decode().split())


def web_db(vsd, booted, directory, report):
    root = directory / "web-sqlite"
    vsd("project", "scaffold", root, "--template", "web-sqlite", "--backend", "podman-quadlet")
    vsd("context", "use", "vm-sudo/main", project=root)
    succeeded(vsd("release", "publish", project=root), "publish web-sqlite")
    installation = succeeded(vsd("installation", "create", "db", project=root), "create db")["Installation"]
    vsd("config", "init", "-i", "db", project=root)
    write_settings(root, "db", DB_PORT)
    write_message(root, "db", "stateful")
    succeeded(vsd("config", "push", "-i", "db", project=root), "push db")
    deploy(vsd, root, "db")
    require(fetch(booted, DB_PORT) == "stateful", "the stateful example answers")
    found = volumes(booted, installation)
    report["volumes"] = found
    require(len(found) == 2, f"two labelled volumes: {found}")
    guard(vsd, booted, root, installation, found[0], report)
    removed = vsd("installation", "remove", "db", "--yes", "-t", "vm-sudo/main", project=root)
    succeeded(removed, "remove db")
    require(not volumes(booted, installation), "removal takes the volumes")
    left = runtime(booted, f"ls -d ~/.config/containers/systemd/vsdeploy-*/{installation}")
    require(left.returncode != 0, "removal takes the unit directory")
    containers = runtime(booted, f"podman ps -a -q --filter label=io.vsdeploy.installation={installation}")
    require(not containers.stdout.strip(), "removal takes the containers")
    network = runtime(booted, f"podman network ls -q --filter label=io.vsdeploy.installation={installation}")
    require(not network.stdout.strip(), "removal takes the network")


def guard(vsd, booted, root, installation, volume, report):
    """A volume removed by hand is never recreated empty (invariant 6)."""
    succeeded(vsd("stop", "-i", "db", project=root), "stop db")
    gone = runtime(booted, f"podman volume rm {volume}")
    require(gone.returncode == 0, f"cannot remove {volume}: {gone.stderr.decode()}")
    refused = vsd("start", "-i", "db", project=root, check=False)
    report["start_without_volume"] = refused.get("error", refused)
    require("missing" in json.dumps(refused), f"vsd refuses to start: {refused}")
    units = runtime(booted, f"ls ~/.config/containers/systemd/vsdeploy-*/{installation}/")
    unit = next(name for name in units.stdout.decode().split() if name.endswith(".container"))
    direct = runtime(booted, f"systemctl --user start {unit.removesuffix('.container')}.service", timeout=300)
    report["systemd_start_without_volume"] = direct.returncode
    require(direct.returncode != 0, "a start through systemd fails as well")
    still = runtime(booted, f"podman volume exists {volume}")
    require(still.returncode != 0, "the volume was not recreated empty")


def cases(vsd, booted, directory, report):
    """The cases of steps 3 and 4, then those of step 5; each result is
    recorded as it completes, so a failure keeps what ran before it."""
    vm_suite_step4.cases(vsd, booted, directory, report)
    step5 = report.setdefault("deploy", {})
    root, installation = single(vsd, Path(directory))
    step5["installation"] = installation
    first_deploy(vsd, booted, root, installation, step5)
    refused_check(vsd, booted, root, installation, step5)
    control_and_reboots(vsd, booted, root, step5)
    port_taken(vsd, root, step5)
    web_db(vsd, booted, Path(directory), step5.setdefault("web_db", {}))
