"""Tests for install.sh. Run: python3 -m unittest discover -s scripts

They run the script as a release archive holds it and as a checkout does, with
shell scripts in place of the two binaries and of cargo.
"""

import hashlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

PROJECT = Path(__file__).resolve().parent.parent

# Builds as cargo does: into the directory of the target when one is set, and
# names the files on standard output when asked to.
CARGO = """#!/bin/sh
out=$CARGO_TARGET_DIR/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release
mkdir -p "$out"
for name in vsd vsd-server; do
    printf '#!/bin/sh\\necho %s built\\n' "$name" > "$out/$name"
    chmod 755 "$out/$name"
done
case "$*" in
*--message-format=json*)
    echo '{"reason":"compiler-artifact","target":{"name":"serde"},"executable":null}'
    for name in vsd vsd-server; do
        echo '{"reason":"compiler-artifact","target":{"name":"'$name'"},"executable":"'$out/$name'"}'
    done
    echo '{"reason":"build-finished","success":true}'
    ;;
esac
"""


def script(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


class Install(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.source = root / "vsd source"
        self.prefix = root / "a prefix"
        self.home = root / "home"
        self.bin = root / "bin"
        for path in (self.source, self.home, self.bin):
            path.mkdir()
        shutil.copy2(PROJECT / "install.sh", self.source)

    def archive(self, version: str) -> None:
        """The source is an unpacked release archive of `version`."""
        for name in ("vsd", "vsd-server"):
            script(self.source / "bin" / name, f"#!/bin/sh\necho {name} {version}\n")
        digest = hashlib.sha256((self.source / "bin/vsd-server").read_bytes()).hexdigest()
        (self.source / "bin/vsd-server.sha256").write_text(f"{digest}  vsd-server\n")

    def checkout(self) -> None:
        """The source is a checkout, and cargo is on PATH."""
        (self.source / "scripts").mkdir()
        shutil.copy2(PROJECT / "scripts/build_release.sh", self.source / "scripts")
        script(self.bin / "cargo", CARGO)

    def install(self, *args: str, **variables: str) -> subprocess.CompletedProcess:
        environment = {
            "PATH": f"{self.bin}:{os.defpath}",
            "HOME": str(self.home),
            **variables,
        }
        return subprocess.run(
            [str(self.source / "install.sh"), *args],
            cwd=self.home,
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def files(self) -> dict[str, str]:
        """What is under the prefix, each file with its text."""
        return {
            str(path.relative_to(self.prefix)): path.read_text()
            for path in sorted(self.prefix.rglob("*"))
            if path.is_file()
        }

    def test_an_archive_is_installed_and_installed_again(self):
        for version in ("1.0.0", "1.1.0"):
            self.archive(version)
            done = self.install(str(self.prefix))
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn(f"vsd {version}\n", done.stdout)
            files = self.files()
            self.assertEqual(
                list(files),
                [
                    "bin/vsd",
                    "libexec/vsdeploy/vsd-server",
                    "libexec/vsdeploy/vsd-server.sha256",
                ],
            )
            server = files["libexec/vsdeploy/vsd-server"]
            self.assertIn(version, server)
            digest = hashlib.sha256(server.encode()).hexdigest()
            self.assertEqual(files["libexec/vsdeploy/vsd-server.sha256"], f"{digest}  vsd-server\n")

    def test_the_default_prefix_is_local_in_the_home(self):
        self.archive("1.0.0")
        self.assertEqual(self.install().returncode, 0)
        self.assertTrue((self.home / ".local/bin/vsd").exists())

    def test_a_damaged_or_incomplete_archive_installs_nothing(self):
        self.archive("1.0.0")
        with (self.source / "bin/vsd-server").open("a") as server:
            server.write("damage")
        done = self.install(str(self.prefix))
        self.assertEqual(done.returncode, 1)
        self.assertIn("is damaged", done.stderr)
        (self.source / "bin/vsd-server.sha256").unlink()
        done = self.install(str(self.prefix))
        self.assertEqual(done.returncode, 1)
        self.assertIn("the archive is incomplete", done.stderr)
        self.assertFalse(self.prefix.exists())

    def test_an_option_is_never_taken_for_the_prefix(self):
        self.archive("1.0.0")
        for args in (["--prefix"], ["--prefix=/x"], ["-p"], ["/a", "/b"]):
            done = self.install(*args)
            self.assertEqual(done.returncode, 2, args)
            self.assertIn("Usage:", done.stderr)
        for args in (["--help"], ["-h"]):
            done = self.install(*args)
            self.assertEqual(done.returncode, 0, args)
            self.assertIn("Usage:", done.stdout)
        self.assertEqual(list(self.home.iterdir()), [])

    def test_a_checkout_installs_what_cargo_just_built(self):
        self.checkout()
        for name in ("vsd", "vsd-server"):
            script(self.source / "target/release" / name, "#!/bin/sh\necho stale\n")
        done = self.install(str(self.prefix), CARGO_BUILD_TARGET="other-target")
        self.assertEqual(done.returncode, 0, done.stderr)
        files = self.files()
        self.assertIn("vsd built", files["bin/vsd"])
        self.assertIn("vsd-server built", files["libexec/vsdeploy/vsd-server"])

    def test_a_failed_build_installs_nothing(self):
        self.checkout()
        script(self.bin / "cargo", "#!/bin/sh\nexit 101\n")
        self.assertNotEqual(self.install(str(self.prefix)).returncode, 0)
        script(self.bin / "cargo", "#!/bin/sh\nexit 0\n")
        done = self.install(str(self.prefix))
        self.assertEqual(done.returncode, 1)
        self.assertIn("cargo did not name", done.stderr)
        self.assertFalse(self.prefix.exists())


if __name__ == "__main__":
    unittest.main()
