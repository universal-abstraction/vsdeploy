"""Native check of the deploy family, with the single example (one application service with a health
check and a published port):
- settings publish the port; `vsd deploy` prepares, checks and promotes;
  the application answers on the host with its configuration;
- `installation show` observes the running service, its definition and
  autostart; `vsd logs` returns its journal lines;
- a configuration the application's check refuses blocks Promote and leaves
  the running version alone; a corrected one is deployed;
- stop and start, and two reboots: one with the Installation started
  (it comes back by itself), one after stop (it stays down).
"""

import json
import time

from vm_common import (
    copy_dir,
    deploy,
    fetch,
    reboot,
    require,
    runtime,
    runtime_view,
    scaffold,
    succeeded,
    wait_for,
    write_message,
)

PORT = 18080


def single(vsd, directory):
    root = directory / "web"
    scaffold(vsd, root, "single")
    succeeded(vsd("release", "publish", project=root), "publish single")
    created = vsd("installation", "create", "web", "--port", f"app.http={PORT}", project=root)
    installation = succeeded(created, "create web")["Installation"]
    vsd("config", "init", "-i", "web", project=root)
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
    reboot(booted)
    report["after_reboot_started"] = wait_for(booted, PORT, "second")
    require(report["after_reboot_started"], "a started Installation comes back after a reboot")
    succeeded(vsd("stop", "-i", "web", project=root), "stop before the second reboot")
    reboot(booted)
    time.sleep(30)
    require(fetch(booted, PORT) is None, "a stopped Installation stays down after a reboot")
    succeeded(vsd("start", "-i", "web", project=root), "start after the reboot")


def cases(vsd, booted, directory, report):
    root, installation = single(vsd, directory)
    report["installation"] = installation
    first_deploy(vsd, booted, root, installation, report)
    refused_check(vsd, booted, root, installation, report)
    control_and_reboots(vsd, booted, root, report)
