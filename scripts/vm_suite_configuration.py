"""Native check of the Installation and configuration family.

Cases: a web-sqlite Project (two volumes) published; Installation create, a
refused second name, list and show through both access modes; `config pull
--example`; `config edit` with a scripted editor and `config edit --apply`; the
files on the server (mode 0600, one directory per Installation, the same
bytes); a file edited in a second working copy after the first one changed it
refused, and kept beside the server's one by `config pull --discard-local`;
`config pull` refusing to replace an edit; a
Release in use refused by
`release remove`; Installation removal (configuration gone, the name free, the
Release removable).
"""

import hashlib
import os
import shutil
import stat
from pathlib import Path

from vm_common import failed, require, scaffold, succeeded

STORE = "~/.local/share/vsdeploy/stores/main"
EDITOR = """#!/usr/bin/env python3
import json, os, sys
path = sys.argv[1]
with open(path) as file:
    data = json.load(file)
data["message"] = os.environ["EDIT_MARK"]
with open(path, "w") as file:
    json.dump(data, file)
"""


def mode(path):
    return stat.S_IMODE(os.stat(path).st_mode)


def remote_files(booted, installation):
    """Mode and SHA-256 of each configuration payload of an Installation."""
    directory = f"{STORE}/payloads/configs/{installation}"
    result = booted.remote(
        f"cd {directory} && for f in *; do echo $(stat -c %a $f) $(sha256sum < $f | cut -c1-64); done",
        runtime=True,
        timeout=60,
    )
    lines = result.stdout.decode().split("\n") if result.returncode == 0 else []
    return sorted(tuple(line.split()) for line in lines if line.strip())


def remote_exists(booted, path):
    return booted.remote(f"test -e {path}", runtime=True, timeout=30).returncode == 0


def project(vsd, directory):
    root = directory / "db"
    scaffold(vsd, root, "web-sqlite")
    return root, succeeded(vsd("release", "publish", project=root), "publish")["Release"]


def installations(vsd, root, report):
    created = vsd("installation", "create", "staging", project=root)
    installation = created["operation"]["state"]["Succeeded"]["result"]["Installation"]
    again = vsd("installation", "create", "staging", project=root, check=False)
    report["name_taken"] = failed(again, "operation_failed", "exists already")
    listed = vsd("installation", "list", "-t", "vm-direct/main", project=root)
    require([i["summary"]["id"] for i in listed["installations"]] == [installation], f"list: {listed}")
    shown = vsd("installation", "show", "staging", "-t", "vm-direct/main", project=root)
    require(shown["summary"]["id"] == installation, f"show by name: {shown}")
    require(shown["resources"] == {}, f"resources are reserved by the first Revision: {shown}")
    return installation


def edit(vsd, root, directory, mark, *options):
    editor = directory / "editor.py"
    editor.write_text(EDITOR)
    editor.chmod(0o700)
    env = dict(VISUAL=f"{editor}", EDIT_MARK=mark)
    return vsd("config", "edit", "settings.json", "-i", "staging", *options, project=root, env=env)


def local_file(root, name, target="vm-sudo/main"):
    """A config of the copy, which is named after its Installation."""
    return root / ".vsd/config" / target / name / "settings.json"


def configuration(vsd, booted, root, directory, installation, report):
    examples = vsd("config", "pull", "--example", "-i", "staging", project=root)
    require(examples["files"] == ["settings.json"], f"examples: {examples}")
    path = local_file(root, "staging")
    require(mode(path) == 0o600 and mode(path.parent) == 0o700, "the local copy is private")
    first = edit(vsd, root, directory, "first")
    require(first["edited"] and first["started"] is None, f"edit: {first}")
    vsd("prepare", "-i", "staging", "--publish", "--with-edits", project=root)
    files = remote_files(booted, installation)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    require(files == [("600", digest)], f"server files {files}, local {digest}")
    report["edit"] = first
    resources = vsd("installation", "show", "staging", project=root)["resources"]
    created = {name: "Created" in resource["state"] for name, resource in resources.items()}
    require(created == {"audit": True, "primary": True}, f"the Prepare made the volumes: {resources}")

    vsd("deploy", "-i", "staging", "--publish", "--with-edits", project=root, timeout=1800)
    second = directory / "db-second"
    shutil.copytree(root, second, symlinks=True)
    applied = edit(vsd, root, directory, "second", "--apply")
    # Compared after it was applied: the file here is the installed one.
    require(applied["apply"] and not applied["edited"], f"edit --apply: {applied}")
    theirs = local_file(second, "staging")
    theirs.write_text('{"theirs": true}')
    refused = vsd("config", "apply", "-i", "staging", project=second, check=False)
    report["changed_at_both_ends"] = failed(refused, "changed_on_server", "settings.json")
    taken = vsd("config", "pull", "settings.json", "-i", "staging", "--discard-local", project=second)
    require(theirs.read_bytes() == path.read_bytes(), f"the server's file: {taken}")
    (kept,) = taken["kept"]
    require(Path(kept).read_text() == '{"theirs": true}' and mode(kept) == 0o600, f"kept: {taken}")

    path.write_text('{"edited": true}')
    refused = vsd("config", "pull", "-i", "staging", project=root, check=False)
    report["pull_over_an_edit"] = failed(refused, "unpushed_changes", "settings.json")
    pulled = vsd("config", "pull", "-i", "staging", "--discard-local", project=root)
    require(path.read_bytes() == local_file(second, "staging").read_bytes(), f"pull: {pulled}")
    direct = vsd("config", "pull", "-i", "staging", "-t", "vm-direct/main", project=root)
    copy = local_file(root, "staging", "vm-direct/main")
    require(copy.read_bytes() == path.read_bytes(), f"pull over direct access: {direct}")
    return pulled


def removal(vsd, booted, root, release, installation, report):
    used = vsd("release", "remove", release, "-t", "vm-sudo/main", project=root, check=False)
    report["release_in_use"] = failed(used, "operation_failed", "is used by")
    removed = vsd("installation", "remove", "staging", "--yes", "-t", "vm-sudo/main", project=root)
    require("Succeeded" in removed["operation"]["state"], f"remove: {removed}")
    gone = f"{STORE}/payloads/configs/{installation}"
    require(not remote_exists(booted, gone), "the configuration is removed with the Installation")
    shown = vsd("installation", "show", installation, project=root)
    require("Removed" in shown["summary"]["lifecycle"], f"show removed: {shown}")
    vsd("installation", "create", "staging", project=root)
    freed = vsd("release", "remove", release, "-t", "vm-sudo/main", project=root)
    require("Succeeded" in freed["operation"]["state"], f"release remove: {freed}")


def cases(vsd, booted, directory, report):
    root, release = project(vsd, directory)
    report["release"] = release
    installation = installations(vsd, root, report)
    report["installation"] = installation
    report["pull"] = configuration(vsd, booted, root, directory, installation, report)
    removal(vsd, booted, root, release, installation, report)
