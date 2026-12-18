"""Experiment A1 (docs/architecture.md, "Server process model"): does a process
started over SSH survive the end of that SSH session, and can it still use
rootless Podman and the runtime account's user manager?

Matrix: access mode (sudo through the administrator, direct to the runtime
account) x logind KillUserProcesses (no, yes) x detaching (setsid, a transient
unit of the runtime account's user manager) x how the session ends (the SSH
command returns, or `loginctl terminate-session`). Runs only on a new clone of a
frozen disposable base; the guest is checked before anything runs.
"""

import json
import re
import shlex
import socket
import time
import uuid
from pathlib import Path

import local_vm

PROBE = "/usr/local/bin/vsdeploy-a1-probe"
STATE = "/var/tmp/vsdeploy-a1"
SUDOERS = "/etc/sudoers.d/vsdeploy-a1"
LOGIND = "/etc/systemd/logind.conf.d/vsdeploy-a1.conf"
IMAGE = "docker.io/library/python:3.13-alpine"
# The probe runs this long; the late checks run after the launching session ended.
RUN_SECONDS = 90
LATE_CHECK = 45
OBSERVE_AFTER = 60

PROBE_SCRIPT = f"""#!/bin/sh
# vsdeploy experiment A1 probe; installed only in disposable test VMs.
set -u
case_name=$2
state={STATE}/$case_name
uid=$(id -u)
export XDG_RUNTIME_DIR=/run/user/$uid DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus
check() {{
    if podman run --rm --network none {IMAGE} true >"$state/podman-$1.log" 2>&1
    then echo ok; else echo failed; fi >"$state/podman-$1"
    if systemd-run --user --quiet --collect --unit "vsdeploy-a1-$case_name-$1" sleep 1 \\
        >"$state/manager-$1.log" 2>&1
    then echo ok; else echo failed; fi >"$state/manager-$1"
}}
case $1 in
start-setsid)
    cat /proc/self/cgroup >"$state/launcher-cgroup"
    setsid -f "$0" run "$case_name" </dev/null >"$state/run.log" 2>&1
    ;;
start-unit)
    cat /proc/self/cgroup >"$state/launcher-cgroup"
    systemd-run --user --quiet --collect --unit "vsdeploy-a1-$case_name" "$0" run "$case_name"
    ;;
run)
    echo $$ >"$state/pid"
    cat /proc/self/cgroup >"$state/cgroup"
    ps -o sid= -p $$ >"$state/sid"
    check early
    i=0
    while [ $i -lt {RUN_SECONDS} ]; do
        date +%s >"$state/heartbeat"
        i=$((i + 1))
        [ $i -eq {LATE_CHECK} ] && check late
        sleep 1
    done
    echo finished >"$state/finished"
    ;;
esac
"""


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def sudo(guest, text, *, timeout=30, input=None):
    result = guest.remote("sudo -n " + text, timeout=timeout, input=input)
    require(
        result.returncode == 0,
        f"guest command failed: {text}: " + result.stderr.decode(errors="replace")[-500:],
    )
    return result.stdout.decode()


def require_disposable(guest):
    """Refuse anything but the fresh clone this run created (CONTRIBUTING.md, Safety)."""
    host = Path("/etc/machine-id").read_text().strip() if Path("/etc/machine-id").exists() else ""
    require(guest.machine_id != host, "guest machine ID equals the host's; refusing")
    name = guest.remote("hostname").stdout.decode().strip()
    require(name == "vsdeploy-disposable", f"unexpected guest hostname {name!r}; refusing")
    require(socket.gethostname() != name, "the host itself is named like the guest; refusing")


def install(guest):
    sudo(guest, f"tee {PROBE} >/dev/null", input=PROBE_SCRIPT.encode())
    sudo(guest, f"chmod 0755 {PROBE}")
    # The narrow D18 rule: the administrator may run exactly the probe as runtime.
    rule = f"vmoperator ALL=(runtime) NOPASSWD: {PROBE}\n"
    sudo(guest, f"tee {SUDOERS} >/dev/null", input=rule.encode())
    sudo(guest, f"chmod 0440 {SUDOERS}")
    sudo(guest, f"visudo -cf {SUDOERS}")
    sudo(guest, f"install -d -o runtime -g runtime -m 0700 {STATE}")


def set_kill_user_processes(guest, value):
    sudo(guest, "install -d /etc/systemd/logind.conf.d")
    sudo(guest, f"tee {LOGIND} >/dev/null", input=f"[Login]\nKillUserProcesses={value}\n".encode())
    sudo(guest, "systemctl restart systemd-logind")
    time.sleep(2)
    actual = sudo(
        guest,
        "busctl get-property org.freedesktop.login1 /org/freedesktop/login1 "
        "org.freedesktop.login1.Manager KillUserProcesses",
    ).strip()
    require(actual == f"b {'true' if value == 'yes' else 'false'}", f"KillUserProcesses is {actual}")


def read(guest, case, name):
    path = shlex.quote(f"{STATE}/{case}/{name}")
    result = guest.remote(f"sudo -n cat {path}")
    return result.stdout.decode().strip() if result.returncode == 0 else None


def session_of(cgroup):
    match = re.search(r"/session-([0-9A-Za-z]+)\.scope", cgroup or "")
    return match.group(1) if match else None


def launch(guest, case, mode, detach):
    command = f"{PROBE} start-{detach} {case}"
    sudo(guest, f"install -d -o runtime -g runtime -m 0700 {STATE}/{case}")
    if mode == "sudo":
        result = guest.remote(f"sudo -n -u runtime -- {command}", timeout=60)
    else:
        result = guest.remote(command, timeout=60, runtime=True)
    return result.returncode, result.stderr.decode(errors="replace")[-500:]


def cleanup(guest):
    guest.remote("sudo -n pkill -KILL -u runtime -f vsdeploy-a1-probe")
    guest.remote(
        "sudo -n -u runtime env XDG_RUNTIME_DIR=/run/user/1101 "
        "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1101/bus "
        "systemctl --user stop 'vsdeploy-a1-*'"
    )
    time.sleep(2)


def run_case(guest, mode, kill, detach, ending):
    case = f"{mode}-kill{kill}-{detach}-{ending}"
    print(f"case {case}", flush=True)
    started = time.monotonic()
    code, error = launch(guest, case, mode, detach)
    result = dict(case=case, mode=mode, kill_user_processes=kill, detach=detach, ending=ending)
    result.update(launch_exit=code, launch_stderr=error)
    time.sleep(5)
    launcher = session_of(read(guest, case, "launcher-cgroup"))
    result["launcher_session"] = launcher
    if ending == "terminate" and launcher:
        terminated = guest.remote(f"sudo -n loginctl terminate-session {shlex.quote(launcher)}")
        result["terminate_exit"] = terminated.returncode
    time.sleep(max(0, OBSERVE_AFTER - (time.monotonic() - started)))
    heartbeat = read(guest, case, "heartbeat")
    now = int(guest.remote("date +%s").stdout.decode().strip() or 0)
    result.update(
        alive_after_seconds=OBSERVE_AFTER,
        alive=heartbeat is not None and now - int(heartbeat) <= 3,
        heartbeat_age=None if heartbeat is None else now - int(heartbeat),
        probe_cgroup=read(guest, case, "cgroup"),
        probe_sid=read(guest, case, "sid"),
        podman_early=read(guest, case, "podman-early"),
        podman_late=read(guest, case, "podman-late"),
        manager_early=read(guest, case, "manager-early"),
        manager_late=read(guest, case, "manager-late"),
    )
    for name in ("podman-late", "manager-late"):
        if read(guest, case, name) == "failed":
            result[name + "_log"] = (read(guest, case, name + ".log") or "")[-500:]
    cleanup(guest)
    return result


def environment(guest):
    commands = {
        "kernel": "uname -r",
        "systemd": "systemctl --version | head -1",
        "podman": "podman --version",
        "linger": "loginctl show-user runtime -p Linger",
        "runtime_shell": "getent passwd runtime | cut -d: -f7",
    }
    return {key: guest.remote(text).stdout.decode().strip() for key, text in commands.items()}


def summary(results):
    lines = [
        "| case | launch | alive at 60 s | podman early/late | manager early/late | probe cgroup |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for r in results:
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
    require(manifest.get("kind") == "vsdeploy-test-vm-base", "not a vsdeploy test VM base")
    disk = Path(manifest["image"])
    directory = (args.directory or local_vm.ROOT / f".out/vm-runs/a1-{uuid.uuid4().hex}").resolve()
    local_vm.check_paths(directory, disk)
    local_vm.prepare(directory, disk, manifest["sha512"], clone=True)
    results = []
    with local_vm.guest(directory, args.accel, args.boot_timeout) as booted:
        require_disposable(booted)
        install(booted)
        info = environment(booted)
        for kill in ("no", "yes"):
            set_kill_user_processes(booted, kill)
            for mode in ("sudo", "direct"):
                for detach in ("setsid", "unit"):
                    for ending in ("return", "terminate"):
                        results.append(run_case(booted, mode, kill, detach, ending))
    report = dict(experiment="A1", base=manifest.get("versions"), environment=info, results=results)
    local_vm.private(directory / "a1-report.json", json.dumps(report, indent=2) + "\n")
    print(summary(results))
    print(f"Full report: {directory / 'a1-report.json'}", flush=True)
    return 0
