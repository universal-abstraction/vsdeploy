//! `vsd-dev`, a development build installed beside a released `vsd` (D64):
//! the same program under the other name.
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A person's home with the program installed under both names, as
    /// `install.sh` lays them out.
    struct Machine(tempfile::TempDir);
    impl Machine {
        fn new() -> Self {
            let machine = Self(tempfile::tempdir().unwrap());
            std::fs::create_dir(machine.at("bin")).unwrap();
            for name in ["vsd", "vsd-dev"] {
                let program = machine.at("bin").join(name);
                std::fs::copy(env!("CARGO_BIN_EXE_vsd"), program).unwrap();
            }
            machine
        }
        fn at(&self, path: &str) -> PathBuf {
            self.0.path().join(path)
        }
        fn write(&self, path: &str, text: &str) {
            let path = self.at(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        /// Whether it succeeded, and what it printed.
        fn run(&self, name: &str, directory: &Path, args: &[&str]) -> (bool, String, String) {
            let output = Command::new(self.at("bin").join(name))
                .args(args)
                .current_dir(directory)
                .env_clear()
                .env("HOME", self.0.path())
                .env("PATH", std::env::var_os("PATH").unwrap())
                .output()
                .unwrap();
            (
                output.status.success(),
                String::from_utf8(output.stdout).unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            )
        }
        fn both(&self, args: &[&str]) -> [(bool, String, String); 2] {
            ["vsd", "vsd-dev"].map(|name| self.run(name, self.0.path(), args))
        }
    }

    fn profile(host: &str) -> String {
        format!(
            "schema = 2\n[connection]\nhost = \"{host}\"\nuser = \"vsd\"\n[access]\nmode = \"direct\"\n\
             [server]\nbinary = \"/usr/local/bin/vsd-server\"\n\
             [stores.main]\nid = \"4b1e3c1a-4c71-4d2e-8a10-55c3e0f1b2a7\"\n"
        )
    }

    #[test]
    fn each_has_remotes_of_its_own() {
        let machine = Machine::new();
        machine.write(".config/vsdeploy/remotes/shop.toml", &profile("shop"));
        machine.write(".config/vsdeploy-dev/remotes/lab.toml", &profile("lab"));
        let [released, development] = machine.both(&["remote", "list"]);
        assert!(released.1.contains("shop") && !released.1.contains("lab"));
        assert!(development.1.contains("lab") && !development.1.contains("shop"));
        // A Remote of the other one is none at all, so nothing can be sent there.
        let [_, development] = machine.both(&["server", "upgrade", "shop"]);
        assert!(!development.0);
        assert!(
            development.2.contains("vsd-dev remote list"),
            "{development:?}"
        );
        // What a profile says is shown as it is.
        let [_, development] = machine.both(&["remote", "show", "lab"]);
        assert!(development.1.contains("/usr/local/bin/vsd-server"));
        assert!(!development.1.contains("/usr/local/bin/vsd-server-dev"));
    }

    #[test]
    fn each_keeps_its_context_in_the_project() {
        let machine = Machine::new();
        machine.write(".config/vsdeploy/remotes/shop.toml", &profile("shop"));
        machine.write(".config/vsdeploy-dev/remotes/lab.toml", &profile("lab"));
        let app = machine.at("app");
        std::fs::create_dir(&app).unwrap();
        let init = machine.run("vsd", &app, &["project", "init"]);
        assert!(init.0, "{init:?}");
        for (name, target) in [("vsd", "shop/main"), ("vsd-dev", "lab/main")] {
            let used = machine.run(name, &app, &["context", "use", target]);
            assert!(used.0, "{used:?}");
        }
        for (name, target, file) in [
            ("vsd", "shop/main", ".vsd/context.toml"),
            ("vsd-dev", "lab/main", ".vsd/dev/context.toml"),
        ] {
            let shown = machine.run(name, &app, &["context", "show"]);
            assert!(shown.1.contains(target), "{shown:?}");
            assert!(
                std::fs::read_to_string(app.join(file))
                    .unwrap()
                    .contains(target)
            );
        }
    }

    #[test]
    fn a_hint_names_the_command_that_gave_it() {
        let machine = Machine::new();
        for (args, line) in [
            (&["remote", "list"][..], "`vsd remote example`"),
            (&["remote", "list", "-h"], "Usage: vsd remote list"),
            (&["ps"], "vsd has no command 'ps'"),
            (&["ps"], "what runs and what is pending: vsd status"),
            (&["--version"], "vsd 0."),
            (&["help"], "`vsd help context`"),
            (&["status"], "vsd remote example"),
        ] {
            let [released, development] = machine.both(args);
            let released = released.1 + &released.2;
            let development = development.1 + &development.2;
            assert!(released.contains(line), "{released}");
            assert!(!released.contains("vsd-dev"), "{released}");
            let line = line.replace("vsd", "vsd-dev");
            assert!(development.contains(&line), "{line}: {development}");
        }
    }

    #[test]
    fn the_example_profile_stands_beside_the_released_server() {
        let machine = Machine::new();
        let [released, development] = machine.both(&["remote", "example"]);
        assert!(released.1.contains("runtime_user = \"vsd\""));
        assert!(!released.1.contains("-dev"));
        assert!(development.1.contains("runtime_user = \"vsd-dev\""));
        assert!(
            development
                .1
                .contains("binary = \"/usr/local/bin/vsd-server-dev\"")
        );
        assert!(
            development
                .1
                .contains("~/.config/vsdeploy-dev/remotes/NAME.toml")
        );
        assert!(development.1.contains("`sudo -n -u vsd-dev`"));
    }

    #[test]
    fn each_carries_its_own_server() {
        let machine = Machine::new();
        for (name, directory) in [("vsd", "vsdeploy"), ("vsd-dev", "vsdeploy-dev")] {
            let remote = format!(".config/{directory}/remotes/box.toml");
            machine.write(&remote, &profile("box"));
            let (_, _, error) = machine.run(name, machine.0.path(), &["server", "install", "box"]);
            let server = machine.at("libexec").join(directory).join("vsd-server");
            assert!(
                error.contains(&format!("looked for {} ", server.display())),
                "{error}"
            );
        }
    }

    /// One shell holds the scripts of both, and each asks its own command.
    #[test]
    fn a_shell_completes_both() {
        let machine = Machine::new();
        let mut scripts = String::new();
        for (name, directory, remote) in [
            ("vsd", "vsdeploy", "shop"),
            ("vsd-dev", "vsdeploy-dev", "lab"),
        ] {
            machine.write(
                &format!(".config/{directory}/remotes/{remote}.toml"),
                &profile(remote),
            );
            let (done, script, _) = machine.run(name, machine.0.path(), &["__completions", "bash"]);
            assert!(done);
            scripts.push_str(&script);
        }
        scripts.push_str(
            "PATH=\"$HOME/bin:$PATH\"\n\
             ask() {\n\
                 COMP_LINE=\"$*\" COMP_POINT=${#COMP_LINE} COMP_WORDS=(\"$@\") COMP_CWORD=$(($# - 1))\n\
                 local function=$(complete -p \"$1\"); function=${function#*-F }\n\
                 COMPREPLY=(); ${function%% *} \"$1\" \"${@: -1}\" \"${@: -2:1}\"\n\
                 echo \"$1: ${COMPREPLY[*]}\"\n\
             }\n\
             for vsd in vsd vsd-dev; do ask $vsd roll; ask $vsd doctor -t ''; done\n",
        );
        machine.write("ask.bash", &scripts);
        let output = Command::new("bash")
            .args(["--norc", "ask.bash"])
            .current_dir(machine.0.path())
            .env("HOME", machine.0.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "vsd: rollback\nvsd: shop/main\nvsd-dev: rollback\nvsd-dev: lab/main\n",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
