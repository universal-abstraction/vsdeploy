"""Native check of the scaffold templates and of the guide's workflows: every
example in examples/ is scaffolded, published, configured and deployed in a
disposable VM, then answers on its published port.

Cases beyond the first deploy follow docs/guide/update-and-rollback.md:
- single: a second publish of the same sources reuses the image (D24);
- web-postgres: an update with a new migration that keeps the database
  running and its data (both Releases share the pulled Postgres image), a
  rollback to the first Revision found with `revision list` (`deploy
  --revision` of it is refused as a downgrade; `rollback` deploys a copy of
  it), a restart, `revision prune` and
  `release prune` freeing the update's Release, the Project's operation
  history and a publish's build output, then a third Release and the removal
  of the first one, whose image the database started from, while it runs;
- worker-queue: a job queued through the API is processed by the worker;
- static-site: the prepare step's output is served, the Installation's nginx
  configuration is in effect, and a broken configuration is refused at Check
  while the site keeps answering.
Every Installation is removed at the end. Runs only on a new clone of a frozen
disposable base, through vm_suite_step3.run; the report is written outside the
tree.
"""

import json
import time
from pathlib import Path

import vm_suite_step3
from vm_experiment_a1 import require
from vm_suite_step5 import RUNTIME_ENV, copy_dir, deploy, succeeded

TARGET = "vm-sudo/main"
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


def setup(vsd, booted, directory, report):
    """The server and a Store, as docs/guide/install.md describes."""
    vm_suite_step3.profiles(directory, booted)
    vm_suite_step3.install(vsd, booted)
    store = vsd("store", "init", TARGET)
    vm_suite_step3.profiles(directory, booted, store["id"])
    report["store"] = store["id"]


def first_deploy(vsd, directory, template, name, files, port):
    """scaffold, publish, create, config, push and deploy, as in the guide."""
    root = Path(directory) / template
    vsd("project", "scaffold", root, "--template", template, "--backend", "podman-quadlet")
    vsd("context", "use", TARGET, project=root)
    release = succeeded(vsd("release", "publish", project=root, timeout=3600), f"publish {template}")
    created = vsd("installation", "create", name, "--port", port, project=root)
    succeeded(created, f"create {name}")
    vsd("config", "init", "-i", name, project=root)
    copy = copy_dir(root, name)
    for file, text in files.items():
        (copy / file).write_text(text)
    revision = succeeded(vsd("config", "push", "-i", name, project=root), f"push {name}")["Revision"]
    deploy(vsd, root, name)
    return root, release["Release"], revision


def remove(vsd, root, name):
    succeeded(vsd("installation", "remove", name, "--yes", "-t", TARGET, project=root), f"remove {name}")


def single(vsd, booted, directory, report):
    root, first_release, _ = first_deploy(
        vsd,
        directory,
        "single",
        "web",
        {"settings.json": json.dumps({"message": "single example"})},
        "app.http=18101",
    )
    status, _, body = http(booted, 18101)
    report["single"] = body
    require(status == 200 and body == "single example", f"single answers: {status} {body}")
    # D24: the same sources again reuse the recorded image without a build.
    again = vsd("release", "publish", project=root, timeout=3600)
    second = succeeded(again, "publish unchanged")["Release"]
    log = vsd("operation", "log", again["operation"]["operation"], project=root)["text"]
    report["single_republish"] = log[-2000:]
    require("artifact app: unchanged" in log, f"an unchanged artifact is not built: {log[-1500:]}")
    images = [
        vsd("release", "show", r, project=root)["artifacts"]["app"]["image"] for r in (first_release, second)
    ]
    require(images[0] == images[1], f"both Releases use one image: {images}")
    remove(vsd, root, "web")


def web_sqlite(vsd, booted, directory, report):
    root, _, _ = first_deploy(
        vsd,
        directory,
        "web-sqlite",
        "web",
        {"settings.json": json.dumps({"message": "sqlite example"})},
        "app.http=18102",
    )
    status, _, body = http(booted, 18102)
    report["web_sqlite"] = body
    require(status == 200 and body == "sqlite example", f"web-sqlite answers: {status} {body}")
    remove(vsd, root, "web")


def started_at(booted, installation, service):
    """When the service's container started; the same value means it kept running."""
    labels = (
        f"--filter label=io.vsdeploy.installation={installation} --filter label=io.vsdeploy.service={service}"
    )
    command = f"podman ps --quiet {labels} | xargs -r podman inspect --format '{{{{.State.StartedAt}}}}'"
    result = booted.remote(RUNTIME_ENV + command, runtime=True, timeout=60)
    return result.stdout.decode().strip()


def postgres_image(vsd, root, release):
    """The image `release show` names for the database artifact."""
    artifact = vsd("release", "show", release, project=root)["artifacts"]["postgres"]
    require(artifact["pulled"], f"Postgres is a registry image: {artifact}")
    return artifact["image"]


def remove_first_release(vsd, booted, root, installation, first_release, case):
    """D22: a third Release, then the first one goes while the database runs."""
    db_started = started_at(booted, installation, "db")
    # The rollback's copy is the newest Revision: continue from what runs,
    # before the publish moves the copy to the new Release (D31).
    vsd("config", "pull", "-i", "staging", project=root)
    third = succeeded(vsd("release", "publish", project=root, timeout=3600), "publish third")["Release"]
    require(postgres_image(vsd, root, third) == case["postgres_image"], "the third Release shares the image")
    # Its sources are the ones the rollback left: back only when asked for.
    refused = vsd("config", "push", "-i", "staging", project=root, check=False)
    case["rolled_back_refused"] = refused.get("error", refused)
    require("--allow-rolled-back" in json.dumps(refused), f"code a rollback left stays away: {refused}")
    pushed = vsd("config", "push", "-i", "staging", "--allow-rolled-back", project=root)
    succeeded(pushed, "push third")
    require(pushed["release"] == third, f"the copy followed the third Release: {pushed}")
    deploy(vsd, root, "staging")
    require(started_at(booted, installation, "db") == db_started, "the database kept running")
    # Visits so far: 2 first, 1 update, 1 rollback, 1 restart, 1 after the prune.
    third_body = http(booted, 18103)[2]
    case["third_release"] = third_body
    require(
        third_body == "Hello from staging (visit 7)\n", f"the third Release runs on the data: {third_body!r}"
    )
    vsd("revision", "prune", "-i", "staging", "--keep", "0", "--yes", "-t", TARGET, project=root)
    freed = vsd("release", "prune", "--keep", "0", "--yes", "-t", TARGET, project=root)
    case["first_release_prune"] = freed
    require(freed["removed"] == [first_release], f"the first Release goes: {freed}")
    require(started_at(booted, installation, "db") == db_started, "removing it left the database running")
    require(http(booted, 18103)[0] == 200, "the API keeps answering")
    require(postgres_image(vsd, root, third) == case["postgres_image"], "the shared image stays")


def web_postgres(vsd, booted, directory, report):
    case = report.setdefault("web_postgres", {})
    root, first_release, first_revision = first_deploy(
        vsd,
        directory,
        "web-postgres",
        "staging",
        {"db-password": "vm-example-password-1\n", "app.env": "GREETING=Hello from staging\n"},
        "api.http=18103",
    )
    first = [http(booted, 18103)[2] for _ in range(2)]
    case["first"] = first
    require(first == ["Hello from staging (visit 1)\n", "Hello from staging (visit 2)\n"], f"visits: {first}")
    installation = vsd("installation", "show", "staging", project=root)["summary"]["id"]
    db_started = started_at(booted, installation, "db")
    require(db_started, "the database runs")
    # Update the code: a new migration and a new Release; the publish moves
    # the copy of the context's Installation to it (the update path, D31).
    app = root / "app.py"
    migration = '    (2, "ALTER TABLE visits ADD COLUMN note text"),\n'
    app.write_text(app.read_text().replace("]\nLOCK", migration + "]\nLOCK", 1))
    release = succeeded(vsd("release", "publish", project=root, timeout=3600), "publish update")["Release"]
    case["postgres_image"] = postgres_image(vsd, root, first_release)
    require(postgres_image(vsd, root, release) == case["postgres_image"], "both Releases share one image")
    refused = vsd("deploy", "-i", "staging", project=root, check=False, timeout=1800)
    case["unpushed_release"] = refused.get("error", refused)
    require(refused["error"]["code"] == "unpushed_changes", f"a deploy before the push is refused: {refused}")
    pushed = vsd("config", "push", "-i", "staging", project=root)
    require(pushed["release"] == release, f"the push sends the new Release: {pushed}")
    update = succeeded(pushed, "push update")["Revision"]
    deploy(vsd, root, "staging")
    after = http(booted, 18103)[2]
    case["after_update"] = after
    require(after == "Hello from staging (visit 3)\n", f"the data survives the update: {after}")
    require(started_at(booted, installation, "db") == db_started, "the database kept running")
    logs = vsd("logs", "-i", "staging", "--service", "api", "--lines", "200", project=root)["text"]
    require("applied migration 2" in logs, "the new Release migrated the database")
    # Roll back as the guide does: find the first Revision, go back to it.
    listed = vsd("revision", "list", "-i", "staging", project=root)["revisions"]
    case["revisions"] = [[entry["revision"]["id"], entry["active"], entry["latest"]] for entry in listed]
    require(listed[-1]["revision"]["id"] == first_revision, f"the first Revision is listed last: {listed}")
    require(listed[0]["active"] and listed[0]["latest"], f"the newest Revision runs: {listed[0]}")
    refused = vsd(
        "deploy", "-i", "staging", "--revision", first_revision, project=root, check=False, timeout=1800
    )
    case["downgrade_refused"] = refused.get("error", refused)
    require(
        "the Installation's baseline" in json.dumps(refused), f"an older Release is a downgrade: {refused}"
    )
    rolled = vsd("rollback", "-i", "staging", first_revision, project=root, timeout=1800)
    kinds = [step["operation"]["kind"] for step in rolled["steps"]]
    require(kinds == ["RevisionCopy", "Prepare", "Check", "Promote"], f"a rollback deploys a copy: {kinds}")
    require("Succeeded" in rolled["steps"][-1]["operation"]["state"], f"rollback: {rolled}")
    listed = vsd("revision", "list", "-i", "staging", project=root)["revisions"]
    copied = listed[0]["revision"]
    require(listed[0]["active"] and listed[0]["latest"], f"the copy runs and is the newest: {listed[0]}")
    require(copied["copied_from"]["revision"] == first_revision, f"it names its source: {copied}")
    back = http(booted, 18103)[2]
    case["after_rollback"] = back
    require(back == "Hello from staging (visit 4)\n", f"the old code runs on the kept data: {back}")
    succeeded(vsd("restart", "-i", "staging", project=root), "restart")
    require(http(booted, 18103)[2] == "Hello from staging (visit 5)\n", "restart keeps the data")
    # Prune: the first Revision and the rolled-back update go (the copy runs),
    # then the update's Release, which nothing uses now.
    pruned = vsd("revision", "prune", "-i", "staging", "--keep", "0", "--yes", "-t", TARGET, project=root)
    case["revision_prune"] = pruned
    require(pruned["removed"] == [first_revision, update], f"all but the active copy go: {pruned}")
    freed = vsd("release", "prune", "--keep", "0", "--yes", "-t", TARGET, project=root)
    case["release_prune"] = freed
    require(freed["removed"] == [release], f"the update's Release goes: {freed}")
    require(http(booted, 18103)[0] == 200, "the active version keeps answering")
    # The history and the build output, as any client sees them.
    operations = vsd("operation", "list", project=root, check=True)["operations"]
    kinds = [operation["kind"] for operation in operations]
    case["operation_kinds"] = kinds
    require(
        kinds[:4] == ["ReleaseRemove", "RevisionRemove", "RevisionRemove", "Restart"]
        and "ReleasePublish" in kinds,
        f"the Project's history, newest first: {kinds}",
    )
    publish = next(operation for operation in operations if operation["kind"] == "ReleasePublish")
    log = vsd("operation", "log", publish["operation"], project=root)["text"]
    require("resolved to" in log, f"the build output is readable: {log[-500:]}")
    remove_first_release(vsd, booted, root, installation, first_release, case)
    remove(vsd, root, "staging")


def worker_queue(vsd, booted, directory, report):
    root, _, _ = first_deploy(
        vsd,
        directory,
        "worker-queue",
        "jobs",
        {"queue.env": "JOB_SECONDS=1\nSCHEDULE_SECONDS=3600\n"},
        "api.http=18104",
    )
    status, _, body = http(booted, 18104, "/jobs", "POST")
    require(status == 202, f"a job is queued: {status} {body}")
    job = json.loads(body)["queued"]
    done = 0
    logs = ""
    deadline = time.monotonic() + 60  # the original 30 polls at 2 s
    for _ in range(30):
        if time.monotonic() >= deadline:
            break
        counters = json.loads(http(booted, 18104)[2])
        done = counters["done"]
        logs = vsd("logs", "-i", "jobs", "--service", "worker", project=root)["text"]
        # The scheduler queues immediately at startup, so its completed job
        # alone does not prove that the API's job was processed.
        if done >= 1 and f"done {job}" in logs:
            break
        time.sleep(min(2, max(0, deadline - time.monotonic())))
    report["worker_queue"] = {**counters, "job": job, "worker_log": logs}
    require(done >= 1, f"the worker processed the job: {counters}")
    require(f"done {job}" in logs, f"the worker logs the submitted job {job}: {logs}")
    remove(vsd, root, "jobs")


def static_site(vsd, booted, directory, report):
    case = report.setdefault("static_site", {})
    conf = (Path(__file__).resolve().parents[1] / "examples/static-site/config/site.conf.example").read_text()
    conf = conf.replace('X-Installation "example"', 'X-Installation "vm"')
    root, _, _ = first_deploy(vsd, directory, "static-site", "www", {"site.conf": conf}, "web.http=18105")
    status, headers, body = http(booted, 18105)
    require(status == 200 and "Hello from static-site" in body, f"the site answers: {status} {body[:200]}")
    require(headers.get("X-Installation") == "vm", f"the Installation's nginx configuration: {headers}")
    built = http(booted, 18105, "/build.txt")[2]
    case["build"] = built
    require(built.startswith("built "), f"the prepare step's output is served: {built}")
    copy = copy_dir(root, "www")
    (copy / "site.conf").write_text(conf.replace("location / {", "location / "))
    succeeded(vsd("config", "push", "-i", "www", project=root), "push a broken configuration")
    failed = deploy(vsd, root, "www", check=False)
    case["broken_config"] = failed.get("error", failed)
    require(failed["error"]["code"] == "check_failed", f"nginx -t refuses it: {failed}")
    require(http(booted, 18105)[0] == 200, "the site keeps answering")
    remove(vsd, root, "www")


def cases(vsd, booted, directory, report):
    """Every example in turn; each result is recorded as it completes."""
    setup(vsd, booted, directory, report)
    for case in (single, web_sqlite, web_postgres, worker_queue, static_site):
        case(vsd, booted, directory, report)
        report.setdefault("passed_cases", []).append(case.__name__)
