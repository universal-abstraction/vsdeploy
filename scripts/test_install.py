"""Tests for install.sh. Run: python3 -m unittest discover -s scripts

They run the script as a release archive holds it and as a checkout does, with
shell scripts in place of the two binaries and of cargo.
"""

import contextlib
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


# Prints its version, or a script for a shell that is good enough to see
# whether the shell has loaded it.
VSD = """#!/bin/sh
name=$(basename "$0")
function=$(echo "$name" | tr - _)
case "$1 $2" in
"__completions bash") echo "_${function}_names() { :; }; complete -W installed $name" ;;
"__completions zsh") echo "#compdef $name" ;;
"__completions fish") echo "complete -c $name" ;;
*) echo vsd VERSION ;;
esac
"""

# The bash of a new terminal without the configuration of this machine
# (/etc/bash.bashrc), which on some systems loads completion scripts by itself:
# only what the test wrote decides. Any other call is the real bash.
BASH = """#!/bin/sh
if [ "$1" = -ic ]; then
    exec /bin/bash --norc -ic 'if [[ -e ~/.bashrc ]]; then . ~/.bashrc; fi; SYSTEM
eval "$1"' bash "$2"
fi
exec /bin/bash "$@"
"""

SCRIPTS = {
    "bash": "share/bash-completion/completions/vsd",
    "fish": "share/fish/vendor_completions.d/vsd.fish",
    "zsh": "share/zsh/site-functions/_vsd",
}

DEVELOPMENT = [
    "bin/vsd-dev",
    "libexec/vsdeploy-dev/vsd-server",
    "libexec/vsdeploy-dev/vsd-server.sha256",
    "share/bash-completion/completions/vsd-dev",
    "share/fish/vendor_completions.d/vsd-dev.fish",
    "share/zsh/site-functions/_vsd-dev",
]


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
        self.bash()

    def bash(self, system: str = "") -> None:
        """New terminals run bash on a machine whose own configuration is `system`."""
        script(self.bin / "bash", BASH.replace("SYSTEM", system))

    def archive(self, version: str) -> None:
        """The source is an unpacked release archive of `version`."""
        script(self.source / "bin/vsd", VSD.replace("VERSION", version))
        script(self.source / "bin/vsd-server", f"#!/bin/sh\necho vsd-server {version}\n")
        digest = hashlib.sha256((self.source / "bin/vsd-server").read_bytes()).hexdigest()
        (self.source / "bin/vsd-server.sha256").write_text(f"{digest}  vsd-server\n")

    def checkout(self) -> None:
        """The source is a checkout, and cargo is on PATH."""
        (self.source / "scripts").mkdir()
        shutil.copy2(PROJECT / "scripts/build_release.sh", self.source / "scripts")
        script(self.bin / "cargo", CARGO)

    def completion(self, shell: str) -> str:
        """What the vsd of the archive prints for `shell`."""
        vsd = self.source / "bin/vsd"
        return subprocess.check_output([vsd, "__completions", shell], text=True)

    def install_at_a_terminal(self, answer: str, *args: str) -> str:
        """Run install.sh for bash with a terminal, and answer its question."""
        environment = {
            "PATH": f"{self.bin}:{os.defpath}",
            "HOME": str(self.home),
            "SHELL": "/bin/bash",
        }
        master, terminal = os.openpty()
        with subprocess.Popen(
            [str(self.source / "install.sh"), *args],
            cwd=self.home,
            env=environment,
            stdin=terminal,
            stdout=terminal,
            stderr=terminal,
            start_new_session=True,
        ) as running:
            os.close(terminal)
            os.write(master, answer.encode())
            shown = b""
            # Linux ends the output of a terminal nobody holds with an error.
            with contextlib.suppress(OSError):
                while part := os.read(master, 4096):
                    shown += part
            os.close(master)
        self.assertEqual(running.returncode, 0, shown)
        return shown.decode()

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
                    *SCRIPTS.values(),
                ],
            )
            for shell, path in SCRIPTS.items():
                self.assertEqual(files[path], self.completion(shell))
            server = files["libexec/vsdeploy/vsd-server"]
            self.assertIn(version, server)
            digest = hashlib.sha256(server.encode()).hexdigest()
            self.assertEqual(files["libexec/vsdeploy/vsd-server.sha256"], f"{digest}  vsd-server\n")

    def test_a_development_version_stands_beside_the_released_one(self):
        self.archive("1.0.0")
        self.assertEqual(self.install(str(self.prefix)).returncode, 0)
        released = self.files()
        self.archive("1.1.0-dev")
        done = self.install(str(self.prefix))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("Installed vsd-dev in", done.stdout)
        self.assertIn(f"{self.home}/.config/vsdeploy-dev/remotes", done.stdout)
        self.assertNotIn("development version too", done.stdout)
        files = self.files()
        self.assertEqual({path: files.pop(path) for path in released}, released)
        self.assertEqual(sorted(files), sorted(DEVELOPMENT))
        self.assertIn("complete -W installed vsd-dev", files[DEVELOPMENT[3]])
        self.assertIn("1.1.0-dev", files["libexec/vsdeploy-dev/vsd-server"])
        # And the next release changes nothing of the development version.
        self.archive("1.1.0")
        self.assertEqual(self.install(str(self.prefix)).returncode, 0)
        after = self.files()
        self.assertEqual({path: after[path] for path in files}, files)
        self.assertIn("vsd 1.1.0\n", self.install(str(self.prefix)).stdout)

    def test_a_development_version_installed_as_vsd_is_named(self):
        script(self.prefix / "bin/vsd", VSD.replace("VERSION", "0.10.0-dev"))
        self.archive("0.10.0-dev")
        done = self.install(str(self.prefix))
        self.assertIn(f"{self.prefix}/bin/vsd is a development version too (0.10.0-dev)", done.stdout)

    def test_a_development_version_gets_a_line_of_its_own(self):
        for version, name in (("1.0.0", "vsd"), ("1.1.0-dev", "vsd-dev")):
            self.archive(version)
            shown = self.install_at_a_terminal("\n")
            self.assertIn(f"Added. TAB completes {name} in a new terminal", shown)
            self.assertIn(f"TAB completes {name} in a new terminal", self.install_at_a_terminal(""))
        text = (self.home / ".bashrc").read_text()
        for name in ("vsd", "vsd-dev"):
            line = f"source {self.home}/.local/share/bash-completion/completions/{name}\n"
            self.assertEqual(text.count(line), 1)

    def test_the_default_prefix_is_local_in_the_home(self):
        self.archive("1.0.0")
        self.assertEqual(self.install().returncode, 0)
        self.assertTrue((self.home / ".local/bin/vsd").exists())

    def test_the_missing_line_is_added_only_when_the_person_agrees(self):
        self.archive("1.0.0")
        rc = self.home / ".bashrc"
        rc.write_text("# mine\n")
        line = f"source {self.home}/.local/{SCRIPTS['bash']}\n"
        done = self.install(SHELL="/bin/bash")
        self.assertIn(line, done.stdout)
        self.assertIn("If TAB does not complete vsd", done.stdout)
        self.assertIn("Nothing was changed", self.install_at_a_terminal("n\n"))
        self.assertEqual(rc.read_text(), "# mine\n")
        self.assertIn("Added.", self.install_at_a_terminal("\n"))
        text = rc.read_text()
        self.assertEqual(text, f"# mine\n\n# TAB completion of vsd\n{line}")
        # Now a new terminal completes vsd, and nothing is asked again.
        shown = self.install_at_a_terminal("")
        self.assertIn("TAB completes vsd in a new terminal", shown)
        self.assertNotIn("Add it now?", shown)
        self.assertEqual(rc.read_text(), text)

    def test_a_system_that_loads_the_script_itself_needs_no_line(self):
        self.archive("1.0.0")
        self.bash(f". ~/.local/{SCRIPTS['bash']}")
        shown = self.install_at_a_terminal("")
        self.assertIn("TAB completes vsd in a new terminal", shown)
        self.assertNotIn("Add it now?", shown)
        self.assertFalse((self.home / ".bashrc").exists())

    def test_an_input_that_ends_is_not_a_yes(self):
        self.archive("1.0.0")
        self.assertIn("Nothing was changed", self.install_at_a_terminal("\x04"))
        self.assertFalse((self.home / ".bashrc").exists())

    def test_a_relative_prefix_is_written_whole(self):
        self.archive("1.0.0")
        self.install_at_a_terminal("\n", "tools")
        line = f"source {self.home}/tools/{SCRIPTS['bash']}\n"
        self.assertIn(line, (self.home / ".bashrc").read_text())

    def test_a_configuration_that_does_not_end_is_not_waited_for(self):
        self.archive("1.0.0")
        text = "trap '' TERM\nwhile :; do sleep 1; done\n"
        (self.home / ".bashrc").write_text(text)
        self.assertIn("Nothing was changed", self.install_at_a_terminal("n\n"))

    def test_the_default_scripts_go_where_the_shells_look_for_them(self):
        self.archive("1.0.0")
        done = self.install(XDG_DATA_HOME=str(self.prefix / "share"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(sorted(self.files()), sorted(SCRIPTS.values()))

    def test_scripts_of_an_earlier_version_are_named(self):
        self.archive("1.0.0")
        script(self.home / ".config/fish/completions/vsd.fish", "")
        (self.home / ".bashrc").write_text("source <(vsd completions bash)\n")
        done = self.install()
        self.assertIn(".config/fish/completions/vsd.fish is a completion script", done.stdout)
        self.assertIn('.bashrc runs "vsd completions"', done.stdout)

    def test_a_vsd_that_does_not_run_replaces_nothing(self):
        self.archive("1.0.0")
        self.assertEqual(self.install(str(self.prefix)).returncode, 0)
        before = self.files()
        script(self.source / "bin/vsd", "#!/bin/sh\nexit 1\n")
        done = self.install(str(self.prefix))
        self.assertEqual(done.returncode, 1)
        self.assertIn("does not run on this machine", done.stderr)
        self.assertEqual(self.files(), before)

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
