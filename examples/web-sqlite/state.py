"""Example contract coordinating two SQLite stores; not a generic SQL migrator."""

import hashlib
import json
import sqlite3
import sys
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def invoke(action, context):
    resources = context["resources"]
    desired = int(context["target"]["version"].split(".")[0])
    if desired not in (1, 2):
        return dict(schema=1, status="unsupported")
    observed = []
    for resource in resources:
        path = Path(resource["path"]) / "data.sqlite"
        version = ""
        if path.exists():
            with sqlite3.connect(f"file:{path}?mode=ro", uri=True) as db:
                version = str(db.execute("pragma user_version").fetchone()[0])
        observed.append(
            dict(
                name=resource["name"], exists=path.exists(), version=version, identity=resource["resource_id"]
            )
        )
    if action == "inspect":
        return dict(schema=1, status="ok", resources=observed)
    versions = {int(item["version"] or 0) for item in observed}
    if not versions <= {0, 1, 2}:
        return dict(schema=1, status="unsupported")
    if action == "plan":
        return dict(
            schema=1,
            status="ok",
            plan=dict(
                status="compatible" if versions == {desired} else "migrate",
                lossy=any(value > desired for value in versions),
                requires_backup=any(value > 0 and value != desired for value in versions),
                reasons=[],
            ),
        )
    checkpoint = Path("/checkpoint")
    if action == "backup":
        files = {}
        for resource in resources:
            original = Path(resource["path"]) / "data.sqlite"
            if original.exists():
                target = checkpoint / (resource["name"] + ".sqlite")
                with (
                    sqlite3.connect(f"file:{original}?mode=ro", uri=True) as source,
                    sqlite3.connect(target) as backup,
                ):
                    source.backup(backup)
                files[target.name] = digest(target)
        (checkpoint / "manifest.json").write_text(json.dumps(files, sort_keys=True))
        return dict(
            schema=1,
            status="ok",
            verified=all(digest(checkpoint / key) == value for key, value in files.items()),
        )
    if action == "restore":
        files = json.loads((checkpoint / "manifest.json").read_text())
        if not all(digest(checkpoint / key) == value for key, value in files.items()):
            raise ValueError("Checkpoint content changed")
        for resource in resources:
            key = resource["name"] + ".sqlite"
            target = Path(resource["path"]) / "data.sqlite"
            if key in files:
                with (
                    sqlite3.connect(f"file:{checkpoint / key}?mode=ro", uri=True) as source,
                    sqlite3.connect(target) as destination,
                ):
                    source.backup(destination)
            else:
                for suffix in ("", "-wal", "-shm"):
                    target.with_name(target.name + suffix).unlink(missing_ok=True)
        return dict(schema=1, status="ok")
    if action == "migrate":
        for resource in resources:
            with sqlite3.connect(Path(resource["path"]) / "data.sqlite") as db:
                version = db.execute("pragma user_version").fetchone()[0]
                if version == 0:
                    db.execute("create table entries (id integer primary key, message text not null)")
                    version = 1
                if version == 1 and desired == 2:
                    db.execute("alter table entries add column extra text")
                elif version == 2 and desired == 1:
                    db.execute("alter table entries drop column extra")
                db.execute(f"pragma user_version={desired}")
        return dict(schema=1, status="ok")
    raise ValueError("Unknown action")


if __name__ == "__main__":
    print(json.dumps(invoke(sys.argv[1], json.load(sys.stdin)), sort_keys=True))
