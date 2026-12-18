"""Disposable QEMU test VMs: the frozen base and experiments on its clones; never reuse host credentials."""

import argparse
import contextlib
import fcntl
import functools
import hashlib
import http.server
import json
import os
import re
import shlex
import shutil
import socket
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ["podman", "uidmap", "dbus-user-session", "slirp4netns", "fuse-overlayfs", "passt"]


def command(argv, **kwargs):
    return subprocess.run(argv, check=True, **kwargs)


def private(path, text):
    path.write_text(text)
    path.chmod(0o600)


def discard_bootstrap(directory):
    """Discard one-use guest credentials once they are no longer needed."""
    for name in (
        "identity",
        "identity.pub",
        "host_ed25519",
        "host_ed25519.pub",
        "known_hosts",
        "ssh_config",
        "seed",
    ):
        path = directory / name
        if path.is_symlink() or path.is_file():
            path.unlink()
        elif path.is_dir():
            shutil.rmtree(path)


def free_port():
    with socket.socket() as connection:
        connection.bind(("127.0.0.1", 0))
        return connection.getsockname()[1]


def acceleration():
    try:
        descriptor = os.open("/dev/kvm", os.O_RDWR | os.O_CLOEXEC)
        try:
            return "kvm" if fcntl.ioctl(descriptor, 0xAE00) == 12 else "tcg"
        finally:
            os.close(descriptor)
    except OSError:
        return "tcg"


def checksum(path):
    checksum = hashlib.sha512()
    with path.open("rb") as stream:
        while block := stream.read(1024 * 1024):
            checksum.update(block)
    return checksum.hexdigest()


def prepare(directory, image, digest, *, clone=False):
    """Create a new VM directory over `image`. A base installs packages; a clone of
    a frozen base only gets new keys and may log in as the runtime account."""
    if checksum(image) != digest:
        raise ValueError("Base image SHA-512 mismatch")
    directory.mkdir(mode=0o700, parents=True)  # Existing VM directories are refused.
    for name in ("identity", "host_ed25519"):
        command(
            [
                "ssh-keygen",
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "vsdeploy-disposable",
                "-f",
                str(directory / name),
            ]
        )
    seed = directory / "seed"
    seed.mkdir(mode=0o700)
    cloud = dict(
        hostname="vsdeploy-disposable",
        manage_etc_hosts=True,
        ssh_pwauth=False,
        disable_root=True,
        ssh_keys=dict(
            ed25519_private=(directory / "host_ed25519").read_text(),
            ed25519_public=(directory / "host_ed25519.pub").read_text(),
        ),
        users=[
            dict(
                name="vmoperator",
                uid=1100,
                shell="/bin/bash",
                lock_passwd=True,
                ssh_authorized_keys=[(directory / "identity.pub").read_text()],
            ),
            dict(
                name="runtime",
                uid=1101,
                shell="/bin/bash",
                lock_passwd=True,
                # An empty key list fails cloud-init's schema check; omit it on a base.
                **({"ssh_authorized_keys": [(directory / "identity.pub").read_text()]} if clone else {}),
            ),
        ],
        package_update=not clone,
        packages=[] if clone else PACKAGES,
        write_files=[
            dict(
                path="/etc/sudoers.d/vsdeploy-disposable",
                permissions="0440",
                content="vmoperator ALL=(ALL:ALL) NOPASSWD: ALL\n",
            )
        ],
        runcmd=[
            ["loginctl", "enable-linger", "runtime"],
            ["systemctl", "start", "user@1101.service"],
            ["sh", "-ec", "podman --version | grep -E ' 5\\.4\\.'; touch /var/lib/vsdeploy-vm-ready"],
        ],
    )
    private(seed / "user-data", "#cloud-config\n" + json.dumps(cloud))
    private(
        seed / "meta-data",
        json.dumps({"instance-id": uuid.uuid4().hex, "local-hostname": "vsdeploy-disposable"}),
    )
    private(seed / "vendor-data", "#cloud-config\n{}")
    private(
        seed / "network-config",
        json.dumps(dict(version=2, ethernets=dict(ethernet=dict(match=dict(name="en*"), dhcp4=True)))),
    )
    command(
        [
            "qemu-img",
            "create",
            "-f",
            "qcow2",
            "-F",
            "qcow2",
            "-b",
            str(image),
            str(directory / "disk.qcow2"),
            "12G",
        ]
    )


def publish_base(directory, image, digest, remote, qemu):
    """Freeze only a clean OS/runtime/image cache; clones get new keys and stores."""
    print("Preparing rootless image cache for future clean clones", flush=True)
    cache = "cd /home/runtime && exec podman pull --quiet docker.io/library/python:3.13-alpine"
    result = remote(
        shlex.join(
            [
                "sudo",
                "-n",
                "-H",
                "-u",
                "runtime",
                "--",
                "env",
                "XDG_RUNTIME_DIR=/run/user/1101",
                "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1101/bus",
                "sh",
                "-ec",
                cache,
            ]
        ),
        timeout=600,
    )
    if result.returncode:
        raise RuntimeError(
            "Cannot prepare rootless image cache: " + result.stderr.decode(errors="replace")[-2000:]
        )
    versions = remote(
        "uname -r; systemd-run --version | head -1; podman --version; dpkg-query -W podman systemd cloud-init"
    ).stdout.decode()
    cleanup = """import subprocess
from pathlib import Path
assert not Path('/home/runtime/.local/share/vsdeploy/stores').exists()
subprocess.run(['cloud-init','clean','--logs','--machine-id','--seed'],check=True)
Path('/var/lib/vsdeploy-vm-ready').unlink(missing_ok=True)
Path('/home/vmoperator/.ssh/authorized_keys').unlink(missing_ok=True)
for path in Path('/etc/ssh').glob('ssh_host_*'): path.unlink()
subprocess.Popen(['systemctl','poweroff'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
"""
    result = remote(shlex.join(["sudo", "-n", "/usr/bin/python3", "-I", "-c", cleanup]), timeout=30)
    if result.returncode not in {0, 255}:
        raise RuntimeError(
            "Cannot reset disposable base identity: " + result.stderr.decode(errors="replace")[-2000:]
        )
    if qemu.wait(timeout=90) != 0:
        raise RuntimeError("Base guest did not shut down cleanly")
    disk = directory / "disk.qcow2"
    disk.chmod(0o400)
    manifest = dict(
        schema=1,
        kind="vsdeploy-test-vm-base",
        image=str(disk),
        sha512=checksum(disk),
        upstream=dict(image=str(image), sha512=digest),
        versions=versions,
    )
    private(directory / "base.json", json.dumps(manifest, indent=2) + "\n")
    discard_bootstrap(directory)
    print(f"Prepared immutable VM base: {directory / 'base.json'}", flush=True)


def check_paths(*paths):
    if any(character.isspace() or character in ',"' for character in "".join(map(str, paths))):
        raise ValueError("VM paths must not contain whitespace, commas or quotes")
    for tool in ("qemu-img", "qemu-system-x86_64", "ssh-keygen", "ssh"):
        if not shutil.which(tool):
            raise ValueError("Missing required tool: " + tool)


class Guest:
    """A booted disposable guest reached over SSH as the administrator or, on
    clones, directly as the runtime account."""

    def __init__(self, config, admin, runtime, qemu, machine_id):
        self.config, self.admin, self.runtime = config, admin, runtime
        self.qemu, self.machine_id = qemu, machine_id

    def remote(self, text, *, timeout=15, runtime=False, input=None):
        host = self.runtime if runtime else self.admin
        return subprocess.run(
            [shutil.which("ssh"), "-F", str(self.config), "-T", host, text],
            capture_output=True,
            timeout=timeout,
            input=input,
        )


def ssh_config(directory, port):
    admin, runtime = (f"vsdeploy-test-{uuid.uuid4().hex}.invalid" for _ in range(2))
    known = directory / "known_hosts"
    key = (directory / "host_ed25519.pub").read_text()
    private(known, f"{admin} {key}{runtime} {key}")
    entries = []
    for host, user in ((admin, "vmoperator"), (runtime, "runtime")):
        entries.append(
            f"Host {host}\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n  HostKeyAlias {host}\n"
            f"  IdentityFile {directory}/identity\n  IdentitiesOnly yes\n  IdentityAgent none\n"
            f"  UserKnownHostsFile {known}\n  GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n"
            "  BatchMode yes\n  ConnectTimeout 5\n  LogLevel ERROR\n"
        )
    config = directory / "ssh_config"
    private(config, "".join(entries))
    return config, admin, runtime


def qemu_command(directory, accel, port, seed_port):
    return [
        "qemu-system-x86_64",
        "-accel",
        accel,
        "-cpu",
        "host" if accel == "kvm" else "max",
        "-smp",
        "2",
        "-m",
        "3072",
        "-drive",
        f"file={directory}/disk.qcow2,if=virtio,format=qcow2",
        "-nic",
        f"user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:{port}-:22",
        "-smbios",
        f"type=1,serial=ds=nocloud;s=http://10.0.2.2:{seed_port}/",
        "-display",
        "none",
        "-serial",
        f"file:{directory}/serial.log",
        "-monitor",
        "none",
    ]


@contextlib.contextmanager
def guest(directory, accel, boot_timeout):
    """Boot the disk prepared in `directory` and wait for cloud-init; stop QEMU on exit."""
    port = free_port()
    config, admin, runtime = ssh_config(directory, port)
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(directory / "seed"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    selected = acceleration() if accel == "auto" else accel
    print(f"Starting disposable VM with {selected}; logs: {directory}", flush=True)
    qemu = None
    try:
        with (directory / "qemu.log").open("wb") as output:
            qemu = subprocess.Popen(
                qemu_command(directory, selected, port, server.server_port),
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=output,
            )
        booted = Guest(config, admin, runtime, qemu, None)
        deadline = time.monotonic() + boot_timeout
        while time.monotonic() < deadline:
            if qemu.poll() is not None:
                raise RuntimeError("QEMU exited; inspect qemu.log and serial.log")
            result = booted.remote("test -f /var/lib/vsdeploy-vm-ready && cat /etc/machine-id")
            if result.returncode == 0:
                booted.machine_id = result.stdout.decode().strip()
                break
            time.sleep(2)
        if not booted.machine_id or not re.fullmatch(r"[0-9a-f]{32}", booted.machine_id):
            raise RuntimeError("VM bootstrap did not complete; inspect serial.log/cloud-init logs")
        yield booted
    finally:
        if qemu is not None and qemu.poll() is None:
            qemu.terminate()
            try:
                qemu.wait(timeout=15)
            except subprocess.TimeoutExpired:
                qemu.kill()
                qemu.wait(timeout=5)
        server.shutdown()
        server.server_close()
        print(f"VM stopped; private files: {directory}", flush=True)


def prepare_base(args):
    directory = (args.directory or ROOT / ".out/vm-bases/debian13").resolve()
    image = args.image.resolve()
    check_paths(directory, image)
    if not re.fullmatch(r"[0-9a-f]{128}", args.sha512):
        raise ValueError("Expected a full SHA-512 from the official image manifest")
    prepare(directory, image, args.sha512)
    # The base guest keeps running until publish_base shuts it down.
    with guest(directory, args.accel, args.boot_timeout) as booted:
        publish_base(directory, image, args.sha512, booted.remote, booted.qemu)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable", action="store_true", required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--prepare-base",
        action="store_true",
        help="Prepare and freeze an OS/runtime base; the native suite returns with the new server",
    )
    mode.add_argument(
        "--suite",
        choices=("step3", "step4", "step5", "examples", "features", "compatibility"),
        help="Run a native suite on a new clone of --base with the built vsd (--vsd)",
    )
    mode.add_argument(
        "--experiment",
        choices=("a1", "a1b"),
        help="Run an architecture experiment on a new clone of --base (docs/architecture.md)",
    )
    parser.add_argument("--image", type=Path, help="Verified official Debian 13 genericcloud qcow2")
    parser.add_argument("--sha512", help="Expected digest from Debian's SHA512SUMS over HTTPS")
    parser.add_argument("--base", type=Path, help="Frozen base directory with base.json (experiments)")
    parser.add_argument(
        "--directory",
        type=Path,
        help="New private directory (default: .out/vm-bases/debian13 or .out/vm-runs/NAME-UUID)",
    )
    parser.add_argument("--vsd", type=Path, help="Built vsd; vsd-server must be next to it (suites)")
    parser.add_argument("--accel", choices=("auto", "kvm", "tcg"), default="auto")
    parser.add_argument("--boot-timeout", type=int, default=1800)
    args = parser.parse_args()
    try:
        if args.prepare_base:
            if not args.image or not args.sha512:
                parser.error("--prepare-base needs --image and --sha512")
            return prepare_base(args)
        if not args.base:
            parser.error("--experiment and --suite need --base")
        if args.suite:
            if not args.vsd:
                parser.error("--suite needs --vsd")
            import vm_suite_compatibility
            import vm_suite_examples
            import vm_suite_features
            import vm_suite_step3
            import vm_suite_step4
            import vm_suite_step5

            suites = {
                "step3": vm_suite_step3.cases,
                "step4": vm_suite_step4.cases,
                "step5": vm_suite_step5.cases,
                "examples": vm_suite_examples.cases,
                "features": vm_suite_features.cases,
                "compatibility": vm_suite_compatibility.cases,
            }
            return vm_suite_step3.run(args, args.suite, suites[args.suite])
        import vm_experiment_a1
        import vm_experiment_a1b

        experiments = {"a1": vm_experiment_a1.run, "a1b": vm_experiment_a1b.run}
        return experiments[args.experiment](args)
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
        print(f"VM run failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
