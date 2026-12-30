"""What the native suites share: the client under test, the guest's Remote
profiles, installing the server, reading what the guest runs, and running a
suite's cases on a new clone of the frozen base. A suite (vm_suite_*.py) has
only its cases; docs/native-testing.md says what each covers.
"""

import json
import os
import socket
import subprocess
import time
import uuid
from pathlib import Path

import local_vm

TARGET = "vm-sudo/main"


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


class Vsd:
    """The client on the host with its own Remote profiles and tickets."""

    def __init__(self, binary, directory):
        self.binary = binary
        self.store = None  # the ID of the Store, once `setup` made it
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


def setup(vsd, booted, directory, report):
    """The server and a Store, as docs/guide/install.md describes."""
    profiles(directory, booted)
    report["install"] = install(vsd, booted)
    report["store"] = vsd("store", "init", TARGET)
    vsd.store = report["store"]["id"]
    profiles(directory, booted, vsd.store)


RUNTIME_ENV = "export XDG_RUNTIME_DIR=/run/user/$(id -u); "


def runtime(booted, command, timeout=120):
    """A command of the runtime account with its user manager reachable."""
    return booted.remote(RUNTIME_ENV + command, runtime=True, timeout=timeout)


HTTP = """
import json, sys, urllib.request
request = urllib.request.Request(sys.argv[1], method=sys.argv[2])
try:
    with urllib.request.urlopen(request, timeout=5) as response:
        print(json.dumps([response.status, dict(response.headers), response.read().decode()]))
except Exception as error:
    print(json.dumps([0, {}, str(error)]))
"""


def http(booted, port, path="/", method="GET"):
    """Status, headers and body of a request on the guest's loopback."""
    url = f"http://127.0.0.1:{port}{path}"
    result = booted.remote(f"python3 -c '{HTTP}' {url} {method}", timeout=60)
    require(result.returncode == 0, f"request {url}: {result.stderr.decode()[-300:]}")
    return json.loads(result.stdout)


def fetch(booted, port):
    """The application's answer on the guest's loopback, or None."""
    status, _, body = http(booted, port)
    return body.strip() if status == 200 else None


def wait_for(booted, port, expected, timeout=300):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if fetch(booted, port) == expected:
            return True
        time.sleep(5)
    return False


SLOW_BUILD = "RUN sleep 120\n"


def slow(root, enabled):
    """Make the image build last long enough to interrupt it."""
    containerfile = root / "deploy/Containerfile"
    text = containerfile.read_text().replace(SLOW_BUILD, "")
    if enabled:
        text = text.replace("CMD ", SLOW_BUILD + "CMD ", 1)
    containerfile.write_text(text)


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


def succeeded(document, what):
    state = document["operation"]["state"]
    require(isinstance(state, dict) and "Succeeded" in state, f"{what}: {document}")
    return state["Succeeded"]["result"]


def failed(document, code, text):
    """The error of a refused command: its code and a part of its message."""
    error = document.get("error", {})
    message = json.dumps(error)
    require(error.get("code") == code and text in message, f"expected {code} with {text!r}: {document}")
    return error


def copy_dir(root, name):
    """The configuration copy of an Installation, named after it."""
    return root / ".vsd/config/vm-sudo/main" / name


def write_message(root, name, message):
    path = copy_dir(root, name) / "settings.json"
    path.write_text(json.dumps({"message": message}))


def runtime_view(vsd, root, name):
    return vsd("installation", "show", name, project=root)["runtime"]


def deploy(vsd, root, name, *options, check=True):
    """A deploy of the code here, or of a named version, with the files edited here."""
    code = () if {"--release", "--revision"} & set(options) else ("--publish",)
    command = ("deploy", "-i", name, *code, "--with-edits", *options)
    return vsd(*command, project=root, check=check, timeout=1800)


def made(view, what):
    """The Revision a chain made."""
    steps = [step for step in view["steps"] if step["operation"]["kind"] == "RevisionCreate"]
    require(len(steps) == 1, f"{what} makes one Revision: {view}")
    return succeeded(steps[0], what)["Revision"]


def scaffold(vsd, root, template):
    """A new Project from `template` that works on the suite's Target."""
    vsd("project", "scaffold", root, "--template", template, "--backend", "podman-quadlet")
    vsd("context", "use", TARGET, project=root)


def first_deploy(vsd, directory, template, name, files, port):
    """scaffold, publish, create, config and deploy, as in the guide."""
    root = Path(directory) / template
    scaffold(vsd, root, template)
    release = succeeded(vsd("release", "publish", project=root, timeout=3600), f"publish {template}")
    created = vsd("installation", "create", name, "--port", port, project=root)
    succeeded(created, f"create {name}")
    vsd("config", "pull", "--example", "-i", name, project=root)
    copy = copy_dir(root, name)
    for file, text in files.items():
        (copy / file).write_text(text)
    revision = made(deploy(vsd, root, name), f"deploy {name}")
    return root, release["Release"], revision


def remove(vsd, root, name):
    succeeded(vsd("installation", "remove", name, "--yes", "-t", TARGET, project=root), f"remove {name}")


def started_at(booted, installation, service):
    """When the service's container started; the same value means it kept running."""
    labels = (
        f"--filter label=io.vsdeploy.installation={installation} --filter label=io.vsdeploy.service={service}"
    )
    command = f"podman ps --quiet {labels} | xargs -r podman inspect --format '{{{{.State.StartedAt}}}}'"
    result = booted.remote(RUNTIME_ENV + command, runtime=True, timeout=60)
    return result.stdout.decode().strip()


def volumes(booted, installation):
    """Names of the volumes carrying the Installation's label."""
    result = runtime(
        booted,
        f"podman volume ls --quiet --filter label=io.vsdeploy.installation={installation}",
    )
    return sorted(result.stdout.decode().split())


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


def run_parts(vsd, booted, directory, parts, report):
    """Set the server up, then run each part, a name and its cases, with a
    section of the report. A result is recorded as it completes, so a failure
    keeps what ran before it."""
    setup(vsd, booted, directory, report.setdefault("setup", {}))
    for name, cases in parts:
        cases(vsd, booted, directory, report.setdefault(name, {}))


def run(args, suite, parts):
    """Run the `parts` of `suite` on a new clone of the frozen base."""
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
            run_parts(vsd, booted, directory, parts, report["cases"])
        except (RuntimeError, subprocess.SubprocessError, json.JSONDecodeError, KeyError) as error:
            report.update(passed=False, error=str(error), diagnostics=diagnostics(booted))
    report["base"] = manifest.get("versions")
    path = directory / f"{suite}-report.json"
    local_vm.private(path, json.dumps(report, indent=2, default=str) + "\n")
    print(("PASSED" if report["passed"] else "FAILED: " + report["error"]) + f"; report: {path}", flush=True)
    return 0 if report["passed"] else 1
