"""Native check of the scaffold templates and of the guide's workflows: every
example in examples/ is scaffolded, published, configured and deployed in a
disposable VM, then answers on its published port.

Cases beyond the first deploy follow docs/guide/update-and-rollback.md:
- single: a second publish of the same sources reuses the image (D24);
- web-sqlite: its two volumes carry vsd's labels; after one is removed by hand
  `vsd start` refuses and a start through systemd fails without making it
  anew; the removal leaves nothing of the Installation on the host;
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
Every Installation is removed at the end.
"""

import json
import time
from pathlib import Path

from vm_common import (
    TARGET,
    copy_dir,
    deploy,
    first_deploy,
    http,
    remove,
    require,
    runtime,
    started_at,
    succeeded,
    volumes,
)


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


def guard(vsd, booted, root, installation, volume, report):
    """A volume removed by hand is never recreated empty (invariant 6)."""
    succeeded(vsd("stop", "-i", "web", project=root), "stop web")
    gone = runtime(booted, f"podman volume rm {volume}")
    require(gone.returncode == 0, f"cannot remove {volume}: {gone.stderr.decode()}")
    refused = vsd("start", "-i", "web", project=root, check=False)
    report["start_without_volume"] = refused.get("error", refused)
    require("missing" in json.dumps(refused), f"vsd refuses to start: {refused}")
    units = runtime(booted, f"ls ~/.config/containers/systemd/vsdeploy-*/{installation}/")
    unit = next(name for name in units.stdout.decode().split() if name.endswith(".container"))
    direct = runtime(booted, f"systemctl --user start {unit.removesuffix('.container')}.service", timeout=300)
    report["systemd_start_without_volume"] = direct.returncode
    require(direct.returncode != 0, "a start through systemd fails as well")
    still = runtime(booted, f"podman volume exists {volume}")
    require(still.returncode != 0, "the volume was not recreated empty")


def nothing_left(booted, installation):
    """A removal takes everything of the Installation from the host."""
    require(not volumes(booted, installation), "removal takes the volumes")
    left = runtime(booted, f"ls -d ~/.config/containers/systemd/vsdeploy-*/{installation}")
    require(left.returncode != 0, "removal takes the unit directory")
    for what, command in (("containers", "ps -a -q"), ("network", "network ls -q")):
        found = runtime(booted, f"podman {command} --filter label=io.vsdeploy.installation={installation}")
        require(not found.stdout.strip(), f"removal takes the {what}")


def web_sqlite(vsd, booted, directory, report):
    root, _, _ = first_deploy(
        vsd,
        directory,
        "web-sqlite",
        "web",
        {"settings.json": json.dumps({"message": "sqlite example"})},
        "app.http=18102",
    )
    case = report.setdefault("web_sqlite", {})
    status, _, body = http(booted, 18102)
    require(status == 200 and body == "sqlite example", f"web-sqlite answers: {status} {body}")
    installation = vsd("installation", "show", "web", project=root)["summary"]["id"]
    found = volumes(booted, installation)
    case["volumes"] = found
    require(len(found) == 2, f"two labelled volumes: {found}")
    guard(vsd, booted, root, installation, found[0], case)
    remove(vsd, root, "web")
    nothing_left(booted, installation)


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
    require("PushForRelease" in json.dumps(refused), f"code a rollback left stays away: {refused}")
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
    operations = vsd("operation", "list", "--steps", project=root, check=True)["operations"]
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
    for case in (single, web_sqlite, web_postgres, worker_queue, static_site):
        case(vsd, booted, directory, report)
        report.setdefault("passed_cases", []).append(case.__name__)
