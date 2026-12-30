"""Native feature checks F1-F22 of docs/native-testing.md.

They run in order and share a single-template Project with its first Release;
F2 creates the Installation the later checks use. Text output is read from the
same binary without `--json`; "another machine" is another XDG_STATE_HOME.
Each check records its command lines, exit codes and output in the report and
the run goes on after a failed check; guest evidence is gathered at each
failure. The report is .out/vm-runs/features-*/features-report.json.
"""

import json
import os
import re
import select
import shlex
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path

import formats
import local_vm
import vm_common
from vm_common import TARGET, copy_dir, require, slow, write_message

ID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
SHORT = r"[0-9a-f]{8}"
NAME = "staging"
PORT = 18201
HEALTHCHECK = 'healthcheck = { test = ["python", "/app/app.py", "ready"]'
FAILING = 'healthcheck = { test = ["python", "-c", "raise SystemExit(1)"]'


class Commands:
    def __init__(self, vsd, booted, directory):
        self.vsd = vsd
        self.booted = booted
        self.directory = directory
        self.root = directory / "app"
        self.entries = []
        self.last = None

    def record(self, argv, *, cwd=None, env=None, timeout=1800, expected=0):
        argv = list(map(str, argv))
        entry = dict(
            command=shlex.join(argv),
            cwd=str(cwd or Path.cwd()),
            env={k: v for k, v in (env or {}).items() if k.startswith("XDG_")},
            expected_exit=expected,
        )
        self.entries.append(entry)
        self.last = entry
        start = time.monotonic()
        try:
            result = subprocess.run(
                argv, cwd=cwd, env=env, capture_output=True, stdin=subprocess.DEVNULL, timeout=timeout
            )
        except subprocess.TimeoutExpired as error:
            entry.update(
                exit_code=None,
                stdout=(error.stdout or b"").decode(errors="replace"),
                stderr=(error.stderr or b"").decode(errors="replace"),
                timeout=timeout,
            )
            raise
        finally:
            entry["seconds"] = round(time.monotonic() - start, 3)
        entry.update(
            exit_code=result.returncode,
            stdout=result.stdout.decode(errors="replace"),
            stderr=result.stderr.decode(errors="replace"),
        )
        require(
            expected is None or result.returncode == expected,
            f"expected exit {expected}, got {result.returncode}: {entry['command']}\n"
            f"{entry['stdout']}{entry['stderr']}",
        )
        return entry["stdout"].strip(), entry["stderr"].strip()

    def cli(self, *args, project=True, state=None, expected=0, env=None):
        cwd = self.root if project is True else self.directory if project is False else project
        env = {**self.vsd.env, **(env or {})}
        if state:
            env["XDG_STATE_HOME"] = str(state)
        return self.record([self.vsd.binary, *args], cwd=cwd, env=env, expected=expected)

    def start(self, *args):
        """A `vsd` that goes on, with pipes for its output."""
        argv = [str(self.vsd.binary), *args]
        self.entries.append(dict(command=shlex.join(argv), cwd=str(self.root)))
        return subprocess.Popen(
            argv,
            cwd=self.root,
            env=self.vsd.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )

    def data(self, *args, **kwargs):
        out, _ = self.cli(*args, "--json", **kwargs)
        document = json.loads(out)
        require(document["schema"] == formats.CLI_JSON, f"expected schema {formats.CLI_JSON}: {document}")
        return document["result"]

    def guest(self, command, expected=0, runtime=True):
        host = self.booted.runtime if runtime else self.booted.admin
        if runtime:
            command = "export XDG_RUNTIME_DIR=/run/user/$(id -u); " + command
        return self.record(
            [shutil.which("ssh"), "-F", self.booted.config, "-T", host, command],
            timeout=120,
            expected=expected,
        )

    def installation(self, name, port, project=True):
        created = self.cli(
            "installation", "create", name, "--port", f"app.http={port}", "-q", project=project
        )
        installation = whole(created[0])
        self.cli("config", "pull", "--example", "-i", name, project=project)
        root = self.root if project is True else project
        write_message(root, name, name)
        return installation


def whole(value):
    require(re.fullmatch(ID, value), f"expected whole ID, got {value!r}")
    return value


def result(command, pattern):
    out, err = command
    require(re.fullmatch(pattern, out), f"expected one result line matching {pattern}, got {out!r}")
    return out, err


def matches(text, *parts):
    require(all(part in text for part in parts), f"expected {parts!r} in {text!r}")


def deployed(command, name=NAME):
    out, err = result(command, rf"{name} runs Revision #\d+ · Release \d+ .+")
    steps = [re.search(rf"(?m)^\s*✓\s+{step}\b", err) for step in ("prepare", "check", "promote")]
    require(
        all(steps) and [m.start() for m in steps] == sorted(m.start() for m in steps),
        f"expected ordered deploy step results on stderr: {err!r}",
    )
    return out


def row(out, name):
    return next(line for line in out.splitlines() if line.split() and line.split()[0] == name)


def f1(c):
    """Formats: text, wide, json, id and -q of a list; -q logs refused; --columns; --no-trunc."""
    text, _ = c.cli("release", "ls", "-o", "text")
    matches(text, "RELEASE", "SOURCE", "IN USE", " (")
    wide, _ = c.cli("release", "ls", "-o", "wide")
    matches(wide, "PACKAGE", "CREATED BY", "ARTIFACTS", c.first)
    require(c.first[:8] not in text, "the ID is a column of wide")
    forms = [json.loads(c.cli("release", "ls", *flags)[0]) for flags in (("-o", "json"), ("--json",))]
    require(forms[0] == forms[1] and forms[0]["schema"] == formats.CLI_JSON, "JSON forms should agree")
    for flags in (("-o", "id"), ("-q",)):
        require(c.cli("release", "ls", *flags)[0].splitlines() == [c.first], "one whole ID per row")
    _, err = c.cli("logs", "-i", NAME, "-t", "unconfigured/main", "-q", expected=2)
    matches(err, "'-q'")
    for spelling in ("in-use", "IN USE", "In_Use"):
        out, _ = c.cli("release", "ls", "--columns", f"{spelling},release")
        require(out.splitlines()[0].split() == ["IN", "USE", "RELEASE"], f"wrong column order: {out}")
    matches(c.cli("release", "ls", "--no-trunc", "--columns", "id")[0], c.first)


def f2(c):
    """One result line per command; deploy steps on stderr; --no-wait prints 8 hex digits."""
    result(
        c.cli("installation", "create", NAME, "--port", f"app.http={PORT}"),
        rf"Installation {NAME} created on {TARGET} · {SHORT}",
    )
    c.installation_id = whole(c.cli("installation", "show", NAME, "-q")[0])
    c.cli("config", "pull", "--example", "-i", NAME)
    write_message(c.root, NAME, "first")
    deployed(c.cli("deploy", "-i", NAME, "--publish", "--with-edits"))
    result(c.cli("release", "publish"), rf"Release \d+ .+ published on {TARGET} · {SHORT} · .+")
    c.second = c.data("release", "ls")["releases"][0]["id"]
    write_message(c.root, NAME, "second")
    prepare = ("prepare", "-i", NAME, "--release", c.second)
    _, err = c.cli(*prepare, expected=1)
    matches(err, "Error [unpushed_changes]", "settings.json was edited here")
    result(
        c.cli(*prepare, "--with-edits"), rf"Plan {SHORT} prepared for {NAME} · Revision #2 · Release \d+ .+"
    )
    # The result line, then a line per check that ran (D40).
    result(c.cli("check", "-i", NAME), rf"Check of Plan {SHORT} passed · 1 check\n  ✓ app +\d+\.\ds")
    _, err = c.cli("promote", "-i", NAME, expected=1)
    matches(err, "Error [plan_not_named]", "--plan ID")
    prepared = c.data("installation", "show", NAME)["summary"]["prepared"]["plan"]
    plan = {"promote": ("--plan", prepared)}
    for action in ("promote", "start", "restart"):
        result(c.cli(action, "-i", NAME, *plan.get(action, ())), rf"{NAME} runs Revision #2 · Release \d+ .+")
        if action == "promote":
            result(c.cli("stop", "-i", NAME), rf"{NAME} stopped")
    deployed(c.cli("deploy", "-i", NAME, "--publish"))
    c.installation("removal-demo", 18209)
    result(
        c.cli("installation", "remove", "removal-demo", "--yes", "-t", TARGET),
        r"Installation removal-demo removed · .+",
    )
    local_operation(c)


def local_operation(c):
    """A publish sent from this machine, made once: F2 makes it, and a later
    check makes it itself when F2 stopped before it."""
    if getattr(c, "local_operation", None) is None:
        out, hint = result(c.cli("release", "publish", "--no-wait"), SHORT)
        ids = re.findall(ID, hint)
        c.local_operation = next(value for value in ids if value.startswith(out))
        c.cli("operation", "show", c.local_operation, "--wait")
    return c.local_operation


def f3(c):
    """The 8 digits text shows resolve to the shown object."""
    matches(c.cli("release", "show", c.second[:8])[0], c.second[:8])
    newest = c.data("revision", "ls", "-i", NAME)["revisions"][0]["revision"]["id"]
    require(
        c.cli("revision", "show", "-i", NAME, newest[:8], "-q")[0] == newest,
        "revision prefix should resolve to its whole ID",
    )
    deployed(c.cli("deploy", "-i", NAME, "--revision", newest[:8], "--allow-downgrade"))
    local_operation(c)
    matches(c.cli("operation", "ls")[0], c.local_operation[:8])
    require(
        c.cli("operation", "show", c.local_operation[:8], "-q")[0] == c.local_operation,
        "operation prefix should resolve to its whole ID",
    )
    require(bool(c.cli("operation", "log", c.local_operation[:8])[0]), "publish log should be nonempty")


def f4(c):
    """release ls, revision ls and operation ls as the contract shows them, and paging."""
    rels, _ = c.cli("release", "ls")
    matches(rels.splitlines()[-1], f"{NAME} (revision)")
    revisions, _ = c.cli("revision", "ls", "-i", NAME)
    matches(revisions, "#", "CHANGES", "STATUS", "first", "changed")
    operations, _ = c.cli("operation", "ls")
    matches(operations, "OPERATION", "COMMAND", "WHAT", "RESULT")
    matches(c.cli("operation", "ls", "-o", "wide")[0], "SENT FROM")
    for kind, extra in (("release", []), ("revision", ["-i", NAME])):
        first, hint = c.cli(kind, "ls", *extra, "--limit", "1")
        cursor = re.search(r"More: --after (\S+)", hint)
        require(cursor, f"{kind} should print a pagination cursor: {hint}")
        second, _ = c.cli(kind, "ls", *extra, "--limit", "1", "--after", cursor[1])
        require(
            len(first.splitlines()) == len(second.splitlines()) == 2 and first != second,
            f"{kind} should page to a different row",
        )


def f5(c):
    """One look at the backend: observed STATE and WANTED, autostart, health and start time."""
    installations = {NAME: c.installation_id}
    for name, port in (("second-web", 18202), ("third-web", 18203)):
        installations[name] = c.installation(name, port)
        deployed(c.cli("deploy", "-i", name, "--publish", "--with-edits"), name)
    result(c.cli("restart", "-i", "third-web"), r"third-web runs Revision #1 · Release \d+ .+")
    result(c.cli("stop", "-i", "third-web"), r"third-web stopped")
    operations = c.data("operation", "ls", "-i", "third-web")["operations"]
    stop = next(entry["operation"] for entry in operations if entry["kind"] == "Stop")
    c.cli("operation", "log", stop)
    local_vm.private(c.directory / "f5-stop.log", c.last["stdout"])
    require(bool(c.last["stdout"].strip()), "the Stop operation log should be nonempty")
    listing, _ = c.cli("installation", "ls")
    for name, identifier in installations.items():
        running = name != "third-web"
        actual = row(listing, name)
        expected = r"running\s+started" if running else r"stopped\s+stopped"
        require(re.search(expected, actual), f"wrong STATE and WANTED for {name}: {actual}")
        observed = c.data("installation", "show", name)["runtime"]["Observed"]
        units, _ = c.guest(
            f"systemctl --user list-unit-files 'vsdeploy-{c.store}-{identifier}-*.target' --no-legend"
        )
        targets = [line.split()[0] for line in units.splitlines() if line.startswith("vsdeploy-")]
        require(len(targets) == 1, f"{name}: expected one target, got {targets}")
        enabled, _ = c.guest(f"systemctl --user is-enabled {targets[0]}", expected=None)
        require(
            enabled in ("enabled", "disabled") and observed["autostart"] == (enabled == "enabled"),
            f"{name}: autostart {observed['autostart']} vs systemd {enabled}",
        )
        ps, _ = c.guest(f"podman ps --format json --filter label=io.vsdeploy.installation={identifier}")
        containers = json.loads(ps or "[]")
        app = observed["services"]["app"]
        facts = app["facts"]
        if running:
            require(len(containers) == 1, f"{name}: expected one running container")
            container = containers[0]
            health = re.search(r"\((healthy|unhealthy|starting)\)", container["Status"])
            require(health and facts["health"].lower() == health[1], f"{name}: health differs from podman ps")
            require(
                facts["started_at"] // 1000 == container["StartedAt"],
                f"{name}: start time differs from podman ps",
            )
            # D26: read from podman container inspect and systemd's accounting.
            check = facts["last_check"]
            require(check and check["exit_code"] == 0, f"{name}: the newest health check passed: {facts}")
            require(
                (facts["memory_bytes"] or 0) > 0 and (facts["tasks"] or 0) >= 1, f"{name}: usage: {facts}"
            )
        else:
            require(
                not containers
                and app["state"] == "Stopped"
                and facts["health"] is None
                and facts["started_at"] is None,
                f"{name}: stopped service must match podman ps",
            )


def f6(c):
    """A service stopped outside vsd: degraded 1/2 while WANTED stays started."""
    root = c.directory / "postgres"
    c.cli(
        "project",
        "scaffold",
        root,
        "--template",
        "web-postgres",
        "--backend",
        "podman-quadlet",
        project=False,
    )
    c.cli("context", "use", TARGET, project=root)
    c.cli("release", "publish", project=root)
    created = c.cli("installation", "create", "postgres", "--port", "api.http=18204", "-q", project=root)
    identifier = whole(created[0])
    c.cli("config", "pull", "--example", "-i", "postgres", project=root)
    copy = copy_dir(root, "postgres")
    (copy / "db-password").write_text("vm-feature-password-1\n")
    (copy / "app.env").write_text("GREETING=VM feature check\n")
    c.cli("deploy", "-i", "postgres", "--publish", "--with-edits", project=root)
    units, _ = c.guest(
        f"systemctl --user list-units 'vsdeploy-{c.store}-{identifier}-*-api.service' --plain --no-legend"
    )
    found = [line.split()[0] for line in units.splitlines() if line.startswith("vsdeploy-")]
    require(len(found) == 1, f"expected one api service, got {found}")
    c.guest(f"systemctl --user stop {found[0]}")
    listing, _ = c.cli("installation", "ls", project=root)
    show, _ = c.cli("installation", "show", "postgres", project=root)
    actual = row(listing, "postgres")
    require(re.search(r"degraded 1/2\s+started", actual), f"wrong STATE and WANTED: {actual}")
    matches(show.lower(), "state", "api", "stopped")
    observed = c.data("installation", "show", "postgres", project=root)["runtime"]["Observed"]
    require(
        observed["services"]["api"]["state"] == "Stopped"
        and observed["services"]["db"]["state"] == "Running",
        f"api should be stopped and db running: {observed}",
    )


def remote_operations(c):
    state = c.directory / "other-state"
    operation = whole(c.cli("release", "publish", "--no-wait", "-q", state=state)[0])
    c.cli("operation", "show", operation, "--wait", state=state)
    show, _ = c.cli("operation", "show", operation[:8])
    require(re.search(r"sent from\s+elsewhere", show), f"expected provenance: {show}")
    listing, _ = c.cli("operation", "ls", "-o", "wide")
    matches(listing, "SENT FROM")
    matches(row(listing, operation), "elsewhere")
    slow(c.root, True)
    try:
        pending = whole(c.cli("release", "publish", "--no-wait", "-q", state=state)[0])
        cancelled, _ = c.cli("operation", "cancel", pending[:8])
        require(
            re.search(rf"Cancel recorded for (?:release )?publish {pending[:8]};", cancelled),
            f"expected a recorded cancellation for {pending}: {cancelled}",
        )
        c.cli("operation", "show", pending, "--wait", expected=1)
    finally:
        slow(c.root, False)


def subchecks(*checks):
    failures = []
    for label, check in checks:
        try:
            check()
        except Exception as error:
            failures.append(f"{label}: {type(error).__name__}: {error}")
    require(not failures, "\n".join(failures))


def f7(c):
    """Operations from the server and from another machine; a ticket outside the Project."""

    def local_ticket():
        known = whole(c.cli("release", "publish", "--no-wait", "-q")[0])
        c.cli("operation", "show", known, "--wait")
        subchecks(
            ("whole ticket ID", lambda: c.cli("operation", "show", known, project=False)),
            ("ticket prefix", lambda: c.cli("operation", "show", known[:8], project=False)),
        )

    subchecks(
        ("server history and cancel", lambda: remote_operations(c)),
        ("local ticket outside Project", local_ticket),
    )


def f8(c):
    """A file that is not a ticket is named and skipped."""
    known = whole(c.cli("release", "publish", "--no-wait", "-q")[0])
    c.cli("operation", "show", known, "--wait")
    ticket = Path(c.vsd.env["XDG_STATE_HOME"]) / "vsdeploy/tickets/00000000-0000-4000-8000-000000000001.json"
    ticket.write_text("this is not a ticket\n")
    try:
        for extra in ((), ("--local",)):
            out, err = c.cli("operation", "ls", *extra)
            matches(out, known[:8])
            matches(err, ticket.name)
    finally:
        ticket.unlink()


def f9(c):
    """Unpushed changes refuse a deploy; --allow-unpushed and --revision deploy.
    A new port needs no push."""
    write_message(c.root, NAME, "unpushed change")
    _, err = c.cli("deploy", "-i", NAME, expected=1)
    matches(err, "Error [code_not_named]", "deploy --publish --yes -i ", "--release N")
    _, err = c.cli("deploy", "-i", NAME, "--publish", expected=1)
    matches(err, "Error [unpushed_changes]", "settings.json")
    deployed(c.cli("deploy", "-i", NAME, "--publish", "--allow-unpushed"))
    newest = c.data("revision", "ls", "-i", NAME)["revisions"][0]["revision"]["id"]
    deployed(c.cli("deploy", "-i", NAME, "--revision", newest, "--allow-downgrade"))
    _, err = changed = c.cli("installation", "set", NAME, "--port", "app.http=18205")
    deployed(changed)
    require(
        re.search(rf"Port app.http +127.0.0.1:{PORT} +127.0.0.1:18205", err),
        f"expected the port before and after: {err!r}",
    )
    require(
        (copy_dir(c.root, NAME) / "settings.json").read_text() == '{"message": "unpushed change"}',
        "the change leaves the copy alone",
    )
    write_message(c.root, NAME, "second")


def port_error(c):
    port = c.data("installation", "show", NAME)["runtime"]["Observed"]["services"]["app"]["ports"][0][
        "binding"
    ].rsplit(":", 1)[-1]
    _, err = c.cli("installation", "create", "same-port", "--port", f"app.http={port}", expected=1)
    matches(
        err,
        f"Error [operation_failed]: installation create on {TARGET} failed: "
        f"127.0.0.1:{port} is already published by Installation {NAME} of Project ",
    )
    operation = re.search(rf"(?m)^\s+log\s+vsd operation log ({ID})$", err)
    require(operation, f"expected full operation ID: {err}")
    require("Failed" in c.data("operation", "show", operation[1])["operation"]["state"], "the server has it")
    # The refusal came before any work: the headline names no phase.
    require(" failed while " not in err, f"headline without a phase: {err}")


def manifest_errors(c):
    manifest = c.root / "deploy/project.toml"
    original = manifest.read_text()

    def version():
        manifest.write_text(re.sub(r"(?m)^version\s*=.*\n", "", original, count=1))
        out, err = c.cli("project", "check", expected=1)
        require(re.search(r"missing\s+project\.version", out + err), f"missing field: {out}{err}")

    def name():
        manifest.write_text(re.sub(r"(?m)^name\s*=.*$", "name = 1", original, count=1))
        out, err = c.cli("project", "check", expected=1)
        require(
            re.search(r"deploy/project\.toml:\d+:\d+: project\.name:", out + err),
            f"manifest location and field: {out}{err}",
        )

    try:
        subchecks(("missing version", version), ("numeric name", name))
    finally:
        manifest.write_text(original)


def source_policy_error(c):
    sensitive = c.root / "deploy/token.pem"
    sensitive.write_text("disposable feature fixture, no key material\n")
    try:
        out, err = c.cli("project", "check", expected=1)
        matches(out + err, "deploy/token.pem")
        require(
            re.search(r"(?i)private file|secret|sensitive|blocked|forbidden|denied", out + err),
            "selected file should name the rule",
        )
    finally:
        sensitive.unlink()


def f10(c):
    """Errors say what and where, then every detail."""
    subchecks(
        ("taken port", lambda: port_error(c)),
        ("manifest diagnostics", lambda: manifest_errors(c)),
        ("selected private path", lambda: source_policy_error(c)),
    )


def f11(c):
    """Durations are strings; a number is refused at its position, naming the form."""
    manifest = c.root / "deploy/project.toml"
    original = manifest.read_text()
    changed = original.replace("[artifacts.app.build]", '[artifacts.app.build]\ntimeout = "1m30s"')
    changed += """\n[prepare]\ncommand = ["/bin/sh", "-c", 'printf public > "$VSDEPLOY_OUTPUT/generated.txt"']\noutputs = ["generated.txt"]\ntimeout = "1m"\n"""
    try:
        manifest.write_text(changed)
        c.cli("release", "publish")
        manifest.write_text(changed.replace('timeout = "1m30s"', "timeout = 900"))
        out, err = c.cli("release", "publish", expected=1)
        require(re.search(r"deploy/project\.toml:\d+:\d+:", out + err), f"manifest position: {out}{err}")
        matches(out + err, 'expected a duration such as "30s", "2m", "1h" or "1m30s"')
    finally:
        manifest.write_text(original)


def f12(c):
    """Prune lists entries in a dry run and refuses without a terminal or --yes."""
    before, _ = c.cli("release", "ls", "-q")
    preview, _ = c.cli("release", "prune", "--keep", "1", "--dry-run")
    items = [line for line in preview.splitlines() if re.match(r"  \d+ \(", line)]
    require(preview.startswith("Would remove") and items, f"expected a dry-run list: {preview}")
    _, err = c.cli("release", "prune", "--keep", "1", expected=1)
    matches(err, "Error [not_confirmed]")
    require(c.cli("release", "ls", "-q")[0] == before, "no Release should have been removed")


def f13(c):
    """The CI recipe of the guide, twice, on a checkout without .vsd/ and Git:
    the scope comes from the environment, and no command creates a journal."""
    previous_revision = None
    scope = {"VSD_TARGET": TARGET, "VSD_INSTALLATION": NAME}
    for attempt in (1, 2):
        root = c.directory / f"ci-{attempt}"
        shutil.copytree(c.root, root, ignore=shutil.ignore_patterns(".vsd"))
        require(not (root / ".vsd").exists(), "CI copy must start without .vsd")
        c.cli("installation", "export", NAME, project=root, env=scope)
        c.cli("project", "check", project=root, env=scope)
        release = whole(c.cli("release", "publish", "-q", project=root, env=scope)[0])
        file = f"deploy/installations/{NAME}.toml"
        send = ("deploy", "--release", release, "--settings", file, "--yes")
        deployed(c.cli(*send, project=root, env=scope))
        c.cli("revision", "prune", "--keep", "5", "--yes", project=root, env=scope)
        c.cli("release", "prune", "--keep", "3", "--yes", project=root, env=scope)
        require(not (root / ".vsd/context.toml").exists(), "a CI job must not create a context journal")
        active = c.data("installation", "show", project=root, env=scope)["summary"]["active"]
        revision = active["selection"]["revision"]
        require(
            active["release"] == release and revision != previous_revision,
            "CI should activate a new Revision with the Release it just published",
        )
        previous_revision = revision


def f14(c):
    """A health check that never passes fails Promote and sets the attention;
    a deploy of a Release with a working one clears it."""
    root = c.directory / "health"
    shutil.copytree(c.root, root, ignore=shutil.ignore_patterns(".vsd"))
    c.cli("context", "use", TARGET, project=root)
    manifest = root / "deploy/project.toml"
    original = manifest.read_text()
    require(HEALTHCHECK in original, "the single template's health check changed")
    manifest.write_text(original.replace(HEALTHCHECK, FAILING))
    c.cli("release", "publish", project=root)
    c.installation("unhealthy", 18206, project=root)
    _, err = c.cli("deploy", "-i", "unhealthy", "--publish", "--with-edits", project=root, expected=1)
    require(
        re.search(
            r"Error \[operation_failed\]: unhealthy is not ready: app of Release \d+ \(.+\) did not become healthy\n",
            err,
        ),
        f"the failed Promote should name the service: {err}",
    )
    matches(err, "\n  the health check of app exited with ")
    matches(c.cli("installation", "show", "unhealthy", project=root)[0], "wanted     started")
    require(
        c.data("installation", "show", "unhealthy", project=root)["summary"]["attention"] is not None,
        "a failed Promote should set the attention",
    )
    matches(row(c.cli("installation", "ls", project=root)[0], "unhealthy"), "not ready")
    manifest.write_text(original)
    healthy = whole(c.cli("release", "publish", "-q", project=root)[0])
    deployed(c.cli("deploy", "-i", "unhealthy", "--release", healthy, project=root), "unhealthy")
    summary = c.data("installation", "show", "unhealthy", project=root)["summary"]
    require(summary["attention"] is None, f"a successful deploy should clear the attention: {summary}")
    c.cli("installation", "remove", "unhealthy", "--yes", "-t", TARGET, project=root)


OPTIONAL = {
    'configs = { "settings.json" = "/config/settings.json" }': (
        'configs = { "settings.json" = "/config/settings.json", "extra.env" = "/config/extra.env" }\n'
        'env_file = ["extra.env"]'
    ),
    'include = ["app.py", "config/settings.json.example", "deploy/**"]': (
        'include = ["app.py", "config/settings.json.example", "config/extra.env.example", "deploy/**"]'
    ),
    "[services.app]": '[configs."extra.env"]\nexample = "config/extra.env.example"\nrequired = false\n\n[services.app]',
}


def f15(c):
    """An optional config the Installation leaves out: the service starts
    without the file and its variables; sent later, it is seen."""
    root = c.directory / "optional"
    shutil.copytree(c.root, root, ignore=shutil.ignore_patterns(".vsd"))
    c.cli("context", "use", TARGET, project=root)
    manifest = root / "deploy/project.toml"
    text = manifest.read_text()
    for anchor, replacement in OPTIONAL.items():
        require(anchor in text, f"the single template's manifest changed: {anchor}")
        text = text.replace(anchor, replacement)
    manifest.write_text(text)
    (root / "config/extra.env.example").write_text("EXTRA=1\n")
    c.cli("project", "check", project=root)
    c.cli("release", "publish", project=root)
    identifier = c.installation("optional", 18207, project=root)
    (copy_dir(root, "optional") / "extra.env").unlink()
    deployed(c.cli("deploy", "-i", "optional", "--publish", "--with-edits", project=root), "optional")

    def seen():
        ps, _ = c.guest(f"podman ps --format json --filter label=io.vsdeploy.installation={identifier}")
        containers = json.loads(ps or "[]")
        require(len(containers) == 1, f"expected one running container: {containers}")
        container = containers[0]["Id"]
        out, _ = c.guest(
            f"podman exec {container} sh -c 'test -e /config/extra.env && echo file; echo EXTRA=$EXTRA'"
        )
        return out

    require(seen() == "EXTRA=", "a config left out should be neither mounted nor read")
    (copy_dir(root, "optional") / "extra.env").write_text("EXTRA=2\n")
    deployed(c.cli("deploy", "-i", "optional", "--publish", "--with-edits", project=root), "optional")
    require(seen() == "file\nEXTRA=2", "a config sent later should be mounted and read")
    c.cli("installation", "remove", "optional", "--yes", "-t", TARGET, project=root)


def f16(c):
    """logs --follow prints a line the application writes after it started,
    while it follows, and stops on SIGINT."""
    shown = c.data("installation", "show", NAME)
    port = shown["runtime"]["Observed"]["services"]["app"]["ports"][0]["binding"].rsplit(":", 1)[-1]
    marker = f"/f16-{int(time.time())}"
    argv = [str(c.vsd.binary), "logs", "-i", NAME, "--follow"]
    entry = dict(command=shlex.join(argv), cwd=str(c.root), expected_exit="SIGINT")
    c.entries.append(entry)
    follow = subprocess.Popen(argv, cwd=c.root, env=c.vsd.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    # Both streams are read while the follower runs, so a line is seen when
    # it is printed and a full pipe never stalls it.
    streams = {"stdout": bytearray(), "stderr": bytearray()}
    lock = threading.Lock()

    def drain(name, pipe):
        for chunk in iter(lambda: pipe.read1(4096), b""):
            with lock:
                streams[name].extend(chunk)

    readers = [
        threading.Thread(target=drain, args=(name, getattr(follow, name)), daemon=True) for name in streams
    ]
    for reader in readers:
        reader.start()

    def printed():
        with lock:
            return marker in streams["stdout"].decode(errors="replace")

    seen_live = timed_out = False
    try:
        time.sleep(5)
        script = f"import urllib.request; urllib.request.urlopen('http://127.0.0.1:{port}{marker}', timeout=5).read()"
        c.guest(f'python3 -c "{script}"', runtime=False)
        deadline = time.monotonic() + 5
        while not (seen_live := printed()) and follow.poll() is None and time.monotonic() < deadline:
            time.sleep(0.2)
    finally:
        follow.send_signal(signal.SIGINT)
        try:
            follow.wait(timeout=30)
        except subprocess.TimeoutExpired:
            timed_out = True
            follow.kill()
            follow.wait()
        for reader in readers:
            reader.join(timeout=5)
        with lock:
            entry.update(
                exit_code=follow.returncode,
                stdout=streams["stdout"].decode(errors="replace"),
                stderr=streams["stderr"].decode(errors="replace"),
            )
    require(
        seen_live,
        f"logs --follow should print the request to {marker} while it follows: {entry['stdout'][-2000:]}",
    )
    require(not timed_out, f"logs --follow should stop on SIGINT within 30 s: {entry['stderr'][-2000:]}")


def f17(c):
    """doctor finds the suite's host in order and names a Store that does not exist."""
    out, _ = c.cli("doctor", "-t", TARGET, project=False)
    require("problem" not in out, f"doctor should find nothing wrong: {out}")
    facts = ("server", "linger", "user manager", "podman", "quadlet", "network", "journal")
    for fact in (*facts, "store", "free space"):
        require(re.search(rf"(?m)^\s+ok\s+{fact}\b", out), f"doctor should report {fact}: {out}")
    report = c.data("doctor", "-t", TARGET, project=False)
    require(all(finding["ok"] for finding in report["findings"]), f"every finding ok: {report}")
    out, err = c.cli("doctor", "-t", "vm-sudo/absent", project=False, expected=1)
    require(re.search(r"(?m)^\s+problem\s+store\s+Store absent does not exist", out), f"missing Store: {out}")
    matches(err, "Error [host_problems]")


SINGLE_CHECK = '[[checks]]\nservice = "app"\ncommand = ["python", "/app/app.py", "check"]\n'
THREE_CHECKS = """[[checks]]
name = "config"
service = "app"
command = ["python", "-c", "print('config: ok')"]

[[checks]]
name = "files"
service = "app"
command = ["python", "-c", 'print("\\x1b[1mcredential-master\\x1b[0m: missing"); print("create it"); raise SystemExit(2)']

[[checks]]
name = "token"
service = "app"
command = ["python", "-c", "print('token: ok')"]
"""


def f18(c):
    """Three named checks, the second fails: each check's line under the step,
    the third not run, the failed check's cleaned output after the error."""
    root = c.directory / "checks"
    shutil.copytree(c.root, root, ignore=shutil.ignore_patterns(".vsd"))
    c.cli("context", "use", TARGET, project=root)
    manifest = root / "deploy/project.toml"
    original = manifest.read_text()
    require(SINGLE_CHECK in original, "the single template's check changed")
    manifest.write_text(original.replace(SINGLE_CHECK, THREE_CHECKS))
    c.cli("release", "publish", project=root)
    c.installation("checked", 18207, project=root)
    _, err = c.cli("deploy", "-i", "checked", "--publish", "--with-edits", project=root, expected=3)
    matches(
        err,
        "  · check ",
        " runs 3 checks\n",
        "├ ✓ config ",
        "├ ✗ files  exited with 2 ",
        "└ ○ token  not run\n",
        "  ✗ check ",
        " files failed · 2 of 3 ran ",
        'Error [check_failed]: checked was not deployed: check "files" failed (exited with 2)',
        "\n  credential-master: missing\n  create it\n",
        "stays prepared, and nothing runs differently",
        "vsd prepare --drop -i ",
    )
    require("\x1b" not in err, f"the check's output is cleaned: {err!r}")
    operations = c.data("operation", "ls", "-i", "checked", project=root)["operations"]
    failed = next(entry["operation"] for entry in operations if entry["kind"] == "Check")
    checked = c.data("operation", "show", failed, project=root)["operation"]["detail"]["Checked"]
    require(checked["declared"] == ["config", "files", "token"], f"declared checks: {checked}")
    require(
        [(run["name"], run["outcome"]) for run in checked["runs"]]
        == [("config", "Passed"), ("files", {"Exited": {"code": 2}})],
        f"recorded runs: {checked['runs']}",
    )
    # What was refused waits: its Check runs again, and it can be dropped.
    status, _ = c.cli("status", "-i", "checked", project=root)
    matches(status, "  prepared ", "its check failed", "vsd check ", "vsd prepare --drop ")
    c.cli("check", "-i", "checked", project=root, expected=3)
    c.cli("prepare", "--drop", "--yes", "-t", TARGET, "-i", "checked", project=root)
    left = c.data("revision", "ls", "-i", "checked", project=root)["revisions"]
    require(left == [], f"the dropped version leaves no Revision: {left}")
    c.cli("installation", "remove", "checked", "--yes", "-t", TARGET, project=root)


def joining(networks):
    """The options that join these networks, each named after the one of the
    server, and leave the others the Project declares."""
    options = []
    for network in ("edge", "mon"):
        options += ["--network", f"{network}={network if network in networks else 'false'}"]
        if network in networks:
            options += ["--alias", f"app.{network}={networks[network]}"]
    return options


def f19(c):
    """Services of different Installations meet on networks of the Store and
    nowhere else."""

    def container(name):
        label = f"io.vsdeploy.installation={installations[name]}"
        out, _ = c.guest(f"podman ps -q --no-trunc --filter label={label}")
        require(re.fullmatch(r"[0-9a-f]{64}", out), f"one running container of {name}: {out!r}")
        return out

    def python(name, code, expected=0):
        return c.guest(f"podman exec {container(name)} python -c {shlex.quote(code)}", expected=expected)

    def opens(name, address, expected=0):
        code = f"import urllib.request; urllib.request.urlopen('http://{address}:8080/', timeout=5)"
        return python(name, code, expected=expected)

    def member(name, networks):
        created = c.cli("installation", "create", name, *joining(networks), "-q")
        installations[name] = whole(created[0])
        c.cli("config", "pull", "--example", "-i", name)
        write_message(c.root, name, name)
        return c.cli("deploy", "-i", name, "--release", release, "--with-edits")[1]

    installations = {}
    manifest = c.root / "deploy/project.toml"
    before = manifest.read_text()
    head = "[services.app]\n"
    manifest.write_text(before.replace(head, head + 'networks = { edge = ["app"], mon = ["app"] }\n'))
    try:
        release = whole(c.cli("release", "publish", "-q")[0])
    finally:
        manifest.write_text(before)
    c.cli("network", "create", "mon")
    _, err = c.cli("installation", "create", "shop", *joining({"edge": "shop"}), expected=1)
    matches(err, "network edge does not exist", "vsd network create edge")
    c.cli("network", "create", "edge")
    # An application on each of two networks, and a caller on both.
    member("shop", {"edge": "shop"})
    member("blog", {"mon": "blog"})
    err = member("caller", {"edge": "caller", "mon": "caller"})
    matches(err, "joined as caller", "On edge already: app of ", "On mon already: app of ")
    member("outsider", {})
    opens("caller", "shop")
    opens("caller", "blog")
    python("caller", "import socket; socket.create_connection(('docker.io', 443), 10)")

    # Closed: other names, and every address for whoever is not on the network.
    opens("blog", "shop", expected=1)
    opens("outsider", "shop", expected=1)
    template = "{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}"
    addresses = c.guest(f"podman inspect {container('shop')} --format {shlex.quote(template)}")[0].split()
    require(len(addresses) == 2, f"shop has a private and a shared address: {addresses}")
    for address in addresses:
        opens("shop", address)
        opens("outsider", address, expected=1)

    # One name means one service; the refusal changes nothing that runs.
    _, err = c.cli("installation", "set", "blog", *joining({"mon": "blog", "edge": "shop"}), expected=1)
    matches(err, "the name shop is taken", "on network edge")
    opens("caller", "blog")

    # A new version of an application leaves the caller running.
    before = container("caller")
    write_message(c.root, "shop", "second")
    c.cli("deploy", "-i", "shop", "--release", release, "--with-edits")
    require(container("caller") == before, "a deploy of shop must not restart the caller")
    opens("caller", "shop")

    # In use it stays, until nobody joins it.
    _, err = c.cli("network", "remove", "edge", "--yes", "-t", TARGET, expected=1)
    matches(err, "network edge is used by")
    shown = c.data("network", "show", "edge")["members"]
    require(
        sorted((entry["installation_name"], entry["aliases"]) for entry in shown)
        == [("caller", ["caller"]), ("shop", ["shop"])],
        f"members of edge: {shown}",
    )
    _, err = c.cli("installation", "set", "shop", "--network", "edge=false")
    require(re.search(r"Network edge \(app\) +joined as shop +not joined", err), f"it says who leaves: {err}")
    opens("caller", "shop", expected=1)

    # Removing a member, also the last one of a network, removes no network.
    c.cli("installation", "remove", "caller", "--yes", "-t", TARGET)
    c.guest("podman network ls --format '{{.Name}}' | grep -c -- -net- | grep -qx 2")
    for name in ("shop", "blog", "outsider"):
        c.cli("installation", "remove", name, "--yes", "-t", TARGET)
    for network in ("edge", "mon"):
        c.cli("network", "remove", network, "--yes", "-t", TARGET)
    c.guest("podman network ls --format '{{.Name}}' | grep -- -net-", expected=1)


def f20(c):
    """A service with `internet = false` reaches its neighbours and nothing
    outside, and still answers on its published port."""
    manifest = c.root / "deploy/project.toml"
    before = manifest.read_text()
    app = before[before.index("[services.app]") :]
    app = app[: app.index("\n[", 1) + 1] if "\n[" in app else app + "\n"
    head = "[services.app]\n"

    def container(service):
        label = f"io.vsdeploy.installation={installation}"
        out, _ = c.guest(
            f"podman ps -q --no-trunc --filter label={label} --filter label=io.vsdeploy.service={service}"
        )
        require(re.fullmatch(r"[0-9a-f]{64}", out), f"one running container of {service}: {out!r}")
        return out

    def python(service, code, expected=0):
        return c.guest(f"podman exec {container(service)} python -c {shlex.quote(code)}", expected=expected)

    def opens(service, address, expected=0):
        code = f"import urllib.request; urllib.request.urlopen('http://{address}:8080/', timeout=5)"
        return python(service, code, expected=expected)

    def connect(host):
        return f"import socket; socket.create_connection(({host!r}, 443), 10)"

    try:
        manifest.write_text(before + "\n" + app.replace(head, "[services.inner]\ninternet = false\n"))
        c.cli("release", "publish", "-q")
        created = c.cli("installation", "create", "closed", "--port", "inner.http=18090", "-q")
        installation = whole(created[0])
        c.cli("config", "pull", "--example", "-i", "closed")
        write_message(c.root, "closed", "closed")
        c.cli("deploy", "-i", "closed", "--publish", "--with-edits")
        for _ in range(2):
            opens("app", "inner")
            opens("inner", "app")
            python("app", connect("docker.io"))
            python("inner", connect("docker.io"), expected=1)
            # Nor by address: a missing name is not all that keeps it in.
            address, _ = python("app", "import socket; print(socket.gethostbyname('docker.io'))")
            python("inner", connect(address), expected=1)
            c.guest("curl -fsS --max-time 5 http://127.0.0.1:18090/")
            # The same after a stop of everything, networks included.
            c.cli("restart", "-i", "closed")

        # Without the mark the way out is back.
        manifest.write_text(manifest.read_text().replace("internet = false\n", ""))
        opened = whole(c.cli("release", "publish", "-q")[0])
        c.cli("deploy", "-i", "closed", "--release", opened)
        python("inner", connect("docker.io"))
        opens("app", "inner")
        c.cli("installation", "remove", "closed", "--yes", "-t", TARGET)
        c.guest(f"podman network ls --format '{{{{.Name}}}}' | grep -- {installation}", expected=1)
    finally:
        manifest.write_text(before)


def with_volume(c, name):
    """An Installation of a Release whose service has a volume at /data."""
    manifest = c.root / "deploy/project.toml"
    before = manifest.read_text()
    head = "[services.app]\n"
    changed = before.replace(head, head + 'volumes = { data = "/data" }\n')
    try:
        manifest.write_text(changed + '\n[resources.data]\nstorage = { type = "volume" }\n')
        c.cli("release", "publish", "-q")
        installation = whole(c.cli("installation", "create", name, "--port", "app.http=18091", "-q")[0])
        c.cli("config", "pull", "--example", "-i", name)
        write_message(c.root, name, name)
        c.cli("deploy", "-i", name, "--publish", "--with-edits")
    finally:
        manifest.write_text(before)
    return installation


def processes(c, word, count):
    """Wait until so many processes of the runtime account have `word`."""
    # The brackets keep the search from finding itself.
    pattern = f"[{word[0]}]{word[1:]}"
    deadline = time.monotonic() + 30
    while True:
        out, _ = c.guest(f"ps -eo args | grep -c -- {shlex.quote(pattern)}", expected=None)
        if (out != "0") == bool(count):
            return
        require(time.monotonic() < deadline, f"processes of {word}: {out}, not {count}")
        time.sleep(0.5)


def ready(child, says="ready"):
    """Wait until the command of `child` says that it runs."""
    deadline = time.monotonic() + 60
    line = b""
    while not line.endswith(b"\n"):
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([child.stdout], [], [], left)[0]:
            break
        byte = os.read(child.stdout.fileno(), 1)
        if not byte:
            break
        line += byte
    if line != f"{says}\n".encode():
        child.kill()
        _, err = child.communicate(timeout=60)
        require(False, f"the command did not start: {line!r} {err!r}")


def f21(c):
    """`vsd exec` carries streams and exit codes of a command in a running
    service, and leaves nothing behind when the client or the service goes."""
    with_volume(c, "inside")
    on = ("exec", "-i", "inside", "app")
    code = "import os, sys; print(os.getuid(), os.getcwd()); print('no', file=sys.stderr); sys.exit(7)"
    out, err = c.cli(*on, "python", "-c", code, expected=7)
    require(out.startswith("1000 ") and err == "no", f"the service's own user: {out!r} {err!r}")
    c.cli(*on, "no-such-program", expected=127)
    c.cli(*on, "sh", "-c", "exit 125", expected=125)

    # Bytes in both directions, more than any buffer holds.
    sent = bytes(range(256)) * 40_000
    child = c.start(*on, "sh", "-c", "cat; exit 3")
    received, _ = child.communicate(sent, timeout=120)
    require(received == sent and child.returncode == 3, f"{len(received)} of {len(sent)} bytes")

    # Whoever kills the client ends the command, also a stubborn one.
    stubborn = "trap '' HUP TERM PIPE; echo ready; while :; do sleep 0.2; done; : outlives"
    child = c.start(*on, "sh", "-c", stubborn)
    ready(child)
    processes(c, "outlives", 1)
    child.kill()
    child.wait()
    processes(c, "outlives", 0)

    # A restart of the service ends the command, and that is no exit code.
    child = c.start(*on, "sh", "-c", stubborn)
    ready(child)
    c.cli("restart", "-i", "inside")
    _, err = child.communicate(timeout=60)
    require(child.returncode == 125, f"exit {child.returncode}: {err!r}")
    matches(err.decode(), "[command_ended]", "service app stopped or was replaced")

    # The record has the end of each command and no word of it.
    history = c.data("exec", "-i", "inside", "--history")["execs"]
    ends = [entry["ended"]["how"] for entry in history]
    require(
        ends == ["ServiceStopped", "ClientGone", *({"Exited": code} for code in (3, 125, 127, 7))],
        f"ends: {ends}",
    )
    require(all(entry["caller"]["login"] == "vmoperator" for entry in history), f"callers: {history}")
    require("outlives" not in json.dumps(history), f"the command is recorded: {history}")

    # Nothing to enter in a stopped service, and what does it instead.
    c.cli("stop", "-i", "inside")
    _, err = c.cli(*on, "true", expected=125)
    matches(err, "service app does not run", "vsd start", "vsd run")


def f22(c):
    """`vsd run` gives a command a container of its own with what the service
    has, also while the application is stopped, and leaves none behind."""
    on = ("run", "-i", "inside")
    code = "import os, sys; print(os.getuid(), open('/config/settings.json').read()); open('/data/a', 'w').write('kept')"
    out, err = c.cli(*on, "app", "python", "-c", code)
    require(out.startswith("1000 ") and '"inside"' in out and not err, f"{out!r} {err!r}")
    _, err = c.cli(*on, "app", "sh", "-c", "exit 9", expected=9)
    matches(err, "exited with 9", "vsd operation log ")
    c.cli("start", "-i", "inside")
    # The service sees what the command wrote, and the command the service.
    require(c.cli("exec", "-i", "inside", "app", "cat", "/data/a")[0] == "kept", "the volume is shared")
    out, _ = c.cli(
        *on, "app", "python", "-c", "import urllib.request as r; print(r.urlopen('http://app:8080/').read())"
    )
    matches(out, "inside")
    # The name of the service means the service alone while a command runs.
    addresses = "import socket; print(len({a[4][0] for a in socket.getaddrinfo('app', 80, socket.AF_INET)}))"
    require(c.cli(*on, "app", "python", "-c", addresses)[0] == "1", "the command has the service's name")
    c.cli(*on, "app", "no-such-program", expected=127)

    # A command that ignores the signal ends at its limit.
    stubborn = "trap '' TERM; echo begun; while :; do sleep 0.2; done; : stubborn"
    out, err = c.cli(*on, "--timeout", "2s", "app", "sh", "-c", stubborn, expected=124)
    require(out == "begun", f"what it printed before: {out!r}")
    matches(err, "was ended at its time limit")
    processes(c, "stubborn", 0)

    # Without the client it goes on, the Installation is busy, a cancel ends it.
    child = c.start(*on, "app", "sh", "-c", stubborn)
    ready(child, "begun")
    child.kill()
    child.wait()
    processes(c, "stubborn", 1)
    _, err = c.cli("restart", "-i", "inside", expected=1)
    matches(err, "[busy]")
    operation = c.data("operation", "list", "-i", "inside", "--limit", "1")["operations"][0]
    operation = operation["operation"]
    c.cli("operation", "cancel", operation, "--yes")
    c.cli("operation", "show", operation, "--wait", expected=1)
    processes(c, "stubborn", 0)
    c.guest("podman ps -aq --filter label=io.vsdeploy.check | grep .", expected=1)
    c.cli("installation", "remove", "inside", "--yes", "-t", TARGET)


def diagnostics(c):
    # Collecting evidence must not stop the failure report from being written.
    try:
        evidence = vm_common.diagnostics(c.booted)
    except (OSError, subprocess.SubprocessError) as error:
        evidence = {"diagnostics_error": repr(error)}
    for command in (
        "journalctl --user -u 'vsdeploy-*' -n 100 --no-pager",
        "systemctl --user status 'vsdeploy-*' --no-pager",
        "podman ps -a",
        "for f in $(ls -1tr ~/.local/share/vsdeploy/stores/*/logs/*.log | tail -n 6); do "
        'echo "== $f"; cat "$f"; done',
    ):
        try:
            c.guest(command, expected=None)
        except (OSError, subprocess.SubprocessError):
            pass
    return evidence


def setup(vsd, booted, directory, report):
    """A single-template Project with its first Release, which the checks share."""
    c = Commands(vsd, booted, directory)
    report["project_commands"] = c.entries
    c.store = vsd.store
    c.cli("project", "scaffold", c.root, "--template", "single", "--backend", "podman-quadlet", project=False)
    c.cli("context", "use", TARGET)
    c.first = whole(c.cli("release", "publish", "-q")[0])
    return c


def cases(vsd, booted, directory, report):
    c = setup(vsd, booted, directory, report)
    failures = []
    for check in (
        f1,
        f2,
        f3,
        f4,
        f5,
        f6,
        f7,
        f8,
        f9,
        f10,
        f11,
        f12,
        f13,
        f14,
        f15,
        f16,
        f17,
        f18,
        f19,
        f20,
        f21,
        f22,
    ):
        name = check.__name__.upper()
        c.entries = []
        entry = report[name] = dict(commands=c.entries)
        start = time.monotonic()
        try:
            check(c)
            entry["passed"] = True
        except Exception as error:
            entry.update(passed=False, error=f"{type(error).__name__}: {error}")
            failures.append(name)
        entry["seconds"] = round(time.monotonic() - start, 3)
        print(f"{name}: {'PASSED' if entry['passed'] else 'FAILED'} ({entry['seconds']:.3f}s)", flush=True)
        if not entry["passed"]:
            entry["diagnostics"] = diagnostics(c)
    require(not failures, "failed checks: " + ", ".join(failures))
