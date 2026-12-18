"""Experiment A1b (docs/architecture.md, "Server process model"): follow-ups to
A1 for choosing how an operation outlives its SSH session.

Groups, each case observed 60 s after launch:
- sudo with the working directory changed to the runtime home (D18), setsid;
- linger off: setsid and a transient user unit, in both access modes;
- KillUserProcesses=yes with KillExcludeUsers= for the administrator or the
  runtime account, setsid;
- StopIdleSessionSec: setsid and a unit, and whether a long non-interactive SSH
  session (as `logs --follow` would hold) is closed as idle;
- an `at` job (atd runs outside every login session; installed in the clone);
- a restart of the runtime account's user manager while a unit runs.
Runs only on a new clone of a frozen disposable base, checked before anything runs.
"""

import json
import shlex
import shutil
import subprocess
import time
import uuid
from pathlib import Path

import local_vm
import vm_experiment_a1 as a1

LOGIND = a1.LOGIND
PROBE, STATE = a1.PROBE, a1.STATE
OBSERVE_AFTER = a1.OBSERVE_AFTER
RUNTIME_ENV = "XDG_RUNTIME_DIR=/run/user/1101 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1101/bus"

# The A1 probe plus two ways to start it: setsid from the runtime account's home,
# and an `at` job.
PROBE_SCRIPT = a1.PROBE_SCRIPT.replace(
    "start-unit)",
    """start-setsid-home)
    cat /proc/self/cgroup >"$state/launcher-cgroup"
    cd "$(getent passwd "$(id -un)" | cut -d: -f6)" || exit 1
    setsid -f "$0" run "$case_name" </dev/null >"$state/run.log" 2>&1
    ;;
start-at)
    cat /proc/self/cgroup >"$state/launcher-cgroup"
    # at keeps the submitting working directory; under sudo that is the administrator's.
    cd "$(getent passwd "$(id -un)" | cut -d: -f6)" || exit 1
    echo "$0 run $case_name" | at now >"$state/at.log" 2>&1
    ;;
start-unit)""",
)


def install(guest):
    a1.sudo(guest, f"tee {PROBE} >/dev/null", input=PROBE_SCRIPT.encode())
    a1.sudo(guest, f"chmod 0755 {PROBE}")
    rule = f"vmoperator ALL=(runtime) NOPASSWD: {PROBE}\n"
    a1.sudo(guest, f"tee {a1.SUDOERS} >/dev/null", input=rule.encode())
    a1.sudo(guest, f"chmod 0440 {a1.SUDOERS}")
    a1.sudo(guest, f"visudo -cf {a1.SUDOERS}")
    a1.sudo(guest, f"install -d -o runtime -g runtime -m 0700 {STATE}")


def install_at(guest):
    """`at` is not in the base; a failed install skips the `at` cases."""
    result = guest.remote(
        "sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y -q at "
        "&& sudo -n systemctl enable --now atd",
        timeout=600,
    )
    return result.returncode == 0, result.stderr.decode(errors="replace")[-500:]


def logind(guest, settings):
    """Replace the experiment's logind drop-in and restart logind."""
    text = "[Login]\n" + "".join(f"{key}={value}\n" for key, value in settings.items())
    a1.sudo(guest, "install -d /etc/systemd/logind.conf.d")
    a1.sudo(guest, f"tee {LOGIND} >/dev/null", input=text.encode())
    a1.sudo(guest, "systemctl restart systemd-logind")
    time.sleep(2)


def linger(guest, enabled):
    a1.sudo(guest, f"loginctl {'enable' if enabled else 'disable'}-linger runtime")
    if enabled:
        a1.sudo(guest, "systemctl start user@1101.service")
    time.sleep(3)


def cleanup(guest):
    a1.cleanup(guest)
    guest.remote("sudo -n -u runtime sh -c 'for job in $(atq | cut -f1); do atrm $job; done'")


def observe(guest, case, started, result):
    time.sleep(max(0, OBSERVE_AFTER - (time.monotonic() - started)))
    heartbeat = a1.read(guest, case, "heartbeat")
    now = int(guest.remote("date +%s").stdout.decode().strip() or 0)
    result.update(
        alive=heartbeat is not None and now - int(heartbeat) <= 3,
        heartbeat_age=None if heartbeat is None else now - int(heartbeat),
        probe_cgroup=a1.read(guest, case, "cgroup"),
        podman_early=a1.read(guest, case, "podman-early"),
        podman_late=a1.read(guest, case, "podman-late"),
        manager_early=a1.read(guest, case, "manager-early"),
        manager_late=a1.read(guest, case, "manager-late"),
    )
    for name in ("podman-early", "podman-late", "manager-early", "manager-late", "at"):
        log = a1.read(guest, case, name + ".log")
        if log and a1.read(guest, case, name) != "ok":
            result[name + "_log"] = log[-500:]
    cleanup(guest)
    return result


def run_case(guest, group, mode, detach, ending="return"):
    """Launch the probe, end the session as `ending` says, observe at 60 s."""
    case = f"{group}-{mode}-{detach}-{ending}"
    print(f"case {case}", flush=True)
    started = time.monotonic()
    code, error = a1.launch(guest, case, mode, detach)
    result = dict(case=case, group=group, mode=mode, detach=detach, ending=ending)
    result.update(launch_exit=code, launch_stderr=error)
    time.sleep(5)
    launcher = a1.session_of(a1.read(guest, case, "launcher-cgroup"))
    result["launcher_session"] = launcher
    if ending == "terminate" and launcher:
        terminated = guest.remote(f"sudo -n loginctl terminate-session {shlex.quote(launcher)}")
        result["terminate_exit"] = terminated.returncode
        result["terminate_stderr"] = terminated.stderr.decode(errors="replace")[-300:]
    if ending == "restart-manager":
        restarted = guest.remote("sudo -n systemctl restart user@1101.service", timeout=60)
        result["restart_exit"] = restarted.returncode
    return observe(guest, case, started, result)


def long_session(guest, mode):
    """Does logind close a non-interactive SSH session that only waits?"""
    case = f"idle-{mode}-long-session"
    print(f"case {case}", flush=True)
    host = guest.runtime if mode == "direct" else guest.admin
    held = subprocess.Popen(
        [shutil.which("ssh"), "-F", str(guest.config), "-T", host, "exec sleep 100"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    time.sleep(OBSERVE_AFTER)
    connected = held.poll() is None
    sessions = guest.remote("loginctl list-sessions --no-legend").stdout.decode().strip()
    if connected:
        held.terminate()
    held.wait(timeout=15)
    stderr = held.stderr.read().decode(errors="replace")[-300:] if held.stderr else ""
    return dict(
        case=case, group="idle", mode=mode, still_connected=connected, sessions=sessions, ssh_stderr=stderr
    )


def groups(guest):
    """Every case of A1b, in order; logind and linger are reset between groups."""
    results = []
    logind(guest, {"KillUserProcesses": "no"})
    results.append(run_case(guest, "cwd", "sudo", "setsid-home"))

    logind(guest, {"KillUserProcesses": "no"})
    linger(guest, False)
    for mode in ("sudo", "direct"):
        for detach in ("setsid-home", "unit"):
            results.append(run_case(guest, "nolinger", mode, detach))
    linger(guest, True)

    for excluded in ("vmoperator", "runtime"):
        logind(guest, {"KillUserProcesses": "yes", "KillExcludeUsers": f"root {excluded}"})
        for mode in ("sudo", "direct"):
            results.append(run_case(guest, f"exclude-{excluded}", mode, "setsid-home"))

    logind(guest, {"KillUserProcesses": "no", "StopIdleSessionSec": "30"})
    for mode in ("sudo", "direct"):
        for detach in ("setsid-home", "unit"):
            results.append(run_case(guest, "idle", mode, detach))
        results.append(long_session(guest, mode))

    logind(guest, {"KillUserProcesses": "yes"})
    installed, error = install_at(guest)
    for mode in ("sudo", "direct"):
        if installed:
            results.append(run_case(guest, "atd", mode, "at"))
        else:
            results.append(dict(case=f"atd-{mode}-at", group="atd", skipped=error))

    logind(guest, {"KillUserProcesses": "no"})
    results.append(run_case(guest, "manager", "direct", "unit", "restart-manager"))
    return results


def summary(results):
    lines = [
        "| case | launch | alive at 60 s | podman early/late | manager early/late | probe cgroup / note |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for r in results:
        if "skipped" in r:
            lines.append(f"| {r['case']} | - | skipped | - | - | {r['skipped'][:80]} |")
        elif "still_connected" in r:
            state = "connected" if r["still_connected"] else "CLOSED"
            lines.append(f"| {r['case']} | - | {state} | - | - | ssh session held 60 s |")
        else:
            cgroup = (r["probe_cgroup"] or "").splitlines()[-1:] or ["-"]
            lines.append(
                f"| {r['case']} | {r['launch_exit']} | {'yes' if r['alive'] else 'NO'} "
                f"| {r['podman_early']}/{r['podman_late']} | {r['manager_early']}/{r['manager_late']} "
                f"| `{cgroup[0]}` |"
            )
    return "\n".join(lines)


def run(args):
    base = args.base.resolve()
    manifest = json.loads((base / "base.json").read_text())
    a1.require(manifest.get("kind") == "vsdeploy-test-vm-base", "not a vsdeploy test VM base")
    disk = Path(manifest["image"])
    directory = (args.directory or local_vm.ROOT / f".out/vm-runs/a1b-{uuid.uuid4().hex}").resolve()
    local_vm.check_paths(directory, disk)
    local_vm.prepare(directory, disk, manifest["sha512"], clone=True)
    with local_vm.guest(directory, args.accel, args.boot_timeout) as booted:
        a1.require_disposable(booted)
        install(booted)
        info = a1.environment(booted)
        results = groups(booted)
    report = dict(experiment="A1b", base=manifest.get("versions"), environment=info, results=results)
    local_vm.private(directory / "a1b-report.json", json.dumps(report, indent=2) + "\n")
    print(summary(results))
    print(f"Full report: {directory / 'a1b-report.json'}", flush=True)
    return 0
