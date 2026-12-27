"""Native check of the Installation and configuration family.

Cases: a web-sqlite Project (two volumes) published; Installation create, a
refused second name, list and show through both access modes; `config init`;
`config edit --push` with a scripted editor; the files on the server (mode
0600, one directory per Installation, the same bytes); a stale push from a
second working copy refused and then sent with `--allow-stale`; `config pull`
refusing unpushed changes and replacing the copy with `--discard-local`; a
Release in use refused by
`release remove`; Installation removal (configuration gone, the name free, the
Release removable).
"""

import hashlib
import os
import shutil
import stat

from vm_common import failed, require, scaffold, succeeded

STORE = "~/.local/share/vsdeploy/stores/main"
EDITOR = """#!/usr/bin/env python3
import json, os, sys
path = sys.argv[1]
with open(path) as file:
    data = json.load(file)
data["mark"] = os.environ["EDIT_MARK"]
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
    require(shown["resources"] == {}, f"resources are reserved by the first push: {shown}")
    return installation


def edit(vsd, root, directory, mark, *, push=True):
    editor = directory / "editor.py"
    editor.write_text(EDITOR)
    editor.chmod(0o700)
    env = dict(VISUAL=f"{editor}", EDIT_MARK=mark)
    args = ["config", "edit", "settings.json", "-i", "staging"] + (["--push"] if push else [])
    return vsd(*args, project=root, env=env)


def local_file(root, name, target="vm-sudo/main"):
    """A config of the copy, which is named after its Installation."""
    return root / ".vsd/config" / target / name / "settings.json"


def configuration(vsd, booted, root, directory, installation, report):
    init = vsd("config", "init", "-i", "staging", project=root)
    require(init["written"] == ["settings.json"], f"init: {init}")
    path = local_file(root, "staging")
    require(mode(path) == 0o600 and mode(path.parent) == 0o700, "the local copy is private")
    first = edit(vsd, root, directory, "first")
    # The copy is compared with what was pushed after the push: they agree.
    require(first["push"] and not first["differs_from_pushed"], f"edit --push: {first}")
    files = remote_files(booted, installation)
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    require(files == [("600", digest)], f"server files {files}, local {digest}")
    report["edit"] = first
    resources = vsd("installation", "show", "staging", project=root)["resources"]
    reserved = {name: resource["state"] for name, resource in resources.items()}
    require(reserved == {"audit": "Reserved", "primary": "Reserved"}, f"resources: {resources}")

    second = directory / "db-second"
    shutil.copytree(root, second, symlinks=True)
    edit(vsd, root, directory, "second")
    stale = vsd("config", "push", "-i", "staging", project=second, check=False)
    report["stale_push"] = failed(
        stale,
        "operation_failed",
        "started from Revision #1, but Revision #2 of the Installation was pushed since",
    )
    allowed = vsd("config", "push", "-i", "staging", "--allow-stale", project=second)
    require("Succeeded" in allowed["operation"]["state"], f"push of a stale copy: {allowed}")

    path.write_text('{"unpushed": true}')
    refused = vsd("config", "pull", "-i", "staging", project=root, check=False)
    report["unpushed_pull"] = failed(refused, "unpushed_changes", "never pushed")
    pulled = vsd("config", "pull", "-i", "staging", "--discard-local", project=root)
    require(path.read_bytes() == local_file(second, "staging").read_bytes(), f"pull: {pulled}")
    direct = vsd("config", "pull", "-i", "staging", "-t", "vm-direct/main", project=root)
    copy = local_file(root, "staging", "vm-direct/main")
    require(copy.read_bytes() == path.read_bytes(), f"pull over direct access: {direct}")
    return pulled


def removal(vsd, booted, root, release, installation, report):
    used = vsd("release", "remove", release, "-t", "vm-sudo/main", project=root, check=False)
    report["release_in_use"] = failed(used, "operation_failed", "is used by")
    removed = vsd("installation", "remove", "staging", "-t", "vm-sudo/main", project=root)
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
