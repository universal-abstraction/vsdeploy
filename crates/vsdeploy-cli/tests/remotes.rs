//! `vsd remote` reads the Remote profiles of this machine and nothing else.
#[cfg(test)]
mod tests {
    use std::process::Command;

    /// A person's directory with Remote profiles, and no program on `PATH`: a
    /// command that would start `ssh` fails.
    struct Profiles(tempfile::TempDir);
    impl Profiles {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }
        fn remotes(&self) -> std::path::PathBuf {
            self.0.path().join(".config/vsdeploy/remotes")
        }
        fn write(&self, file: &str, text: &str) {
            std::fs::create_dir_all(self.remotes()).unwrap();
            std::fs::write(self.remotes().join(file), text).unwrap();
        }
        fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
            let output = Command::new(env!("CARGO_BIN_EXE_vsd"))
                .args(args)
                .current_dir(self.0.path())
                .env_clear()
                .env("HOME", self.0.path())
                .env("PATH", self.0.path().join("empty"))
                .output()
                .unwrap();
            (
                output.status.code(),
                String::from_utf8(output.stdout).unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            )
        }
    }

    const DIRECT: &str = r#"schema = 2
[connection]
host = "h"
user = "vsd"
port = 2222
[access]
mode = "direct"
[server]
binary = "/opt/vsd-server"
[stores.main]
id = "4b1e3c1a-4c71-4d2e-8a10-55c3e0f1b2a7"
protected = true
"#;

    #[derive(serde::Deserialize)]
    struct RemoteDocument {
        result: RemoteResult,
    }
    #[derive(serde::Deserialize)]
    struct RemoteResult {
        remotes: Vec<RemoteRow>,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct RemoteRow {
        name: String,
        profile: Option<RemoteProfile>,
        problem: Option<RemoteProblem>,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct RemoteProfile {
        host: String,
        access: RemoteAccess,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct RemoteAccess {
        mode: String,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct RemoteProblem {
        code: String,
    }

    /// `remote list` reads the files alone, and a broken profile is a row that
    /// hides no other. What `remote example` prints is a profile as it stands.
    #[test]
    fn the_remotes_are_listed_with_the_broken_ones() {
        let profiles = Profiles::new();
        let (code, stdout, _) = profiles.run(&["remote", "list"]);
        assert_eq!(code, Some(0));
        assert_eq!(
            stdout,
            format!(
                "No Remote profile in {}: `vsd remote example` prints one to start from\n",
                profiles.remotes().display()
            )
        );
        let (code, example, stderr) = profiles.run(&["remote", "example"]);
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        profiles.write("box.toml", &example);
        profiles.write("prod.toml", DIRECT);
        profiles.write("old.toml", "schema = 1\n");
        profiles.write("my box.toml", DIRECT);
        profiles.write("prod.toml.bak", "no profile");
        let (code, stdout, stderr) = profiles.run(&["remote", "ls"]);
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        assert_eq!(
        stdout,
        "\
REMOTE  HOST             USER  ACCESS       STORES  PROBLEM
box     example.invalid  -     sudo as vsd  -       -
my box  -                -     -            -       invalid Remote name \"my box\": expected 1–64 ASCII letters, digits, '_' or '-'
old     -                -     -            -       Remote profile schema 1 is not supported; this vsd reads schema 2 profiles
prod    h                vsd   direct       main    -
"
    );
        let (_, stdout, _) = profiles.run(&["remote", "list", "--json"]);
        let answer: RemoteDocument = serde_json::from_str(&stdout).unwrap();
        let row = |name: &str, usable: Option<(&str, &str)>| RemoteRow {
            name: name.to_owned(),
            profile: usable.map(|(host, mode)| RemoteProfile {
                host: host.to_owned(),
                access: RemoteAccess {
                    mode: mode.to_owned(),
                },
            }),
            problem: usable.is_none().then(|| RemoteProblem {
                code: "remote_invalid".to_owned(),
            }),
        };
        let expected = [
            row("box", Some(("example.invalid", "sudo"))),
            row("my box", None),
            row("old", None),
            row("prod", Some(("h", "direct"))),
        ];
        assert_eq!(answer.result.remotes, expected);
    }

    #[test]
    fn a_remote_is_shown_with_its_stores_or_why_not() {
        let profiles = Profiles::new();
        profiles.write("prod.toml", DIRECT);
        profiles.write("old.toml", "schema = 1\n");
        let (_, stdout, _) = profiles.run(&["remote", "show", "prod"]);
        assert_eq!(
            stdout,
            format!(
                "\
Remote prod
  file           {}
  host           h
  user           vsd
  port           2222
  identity file  from the OpenSSH configuration
  ssh config     the default
  access         direct
  server binary  /opt/vsd-server

STORE  ID                                    PROTECTED
main   4b1e3c1a-4c71-4d2e-8a10-55c3e0f1b2a7  yes
",
                profiles.remotes().join("prod.toml").display()
            )
        );
        let (code, _, stderr) = profiles.run(&["remote", "show", "old"]);
        assert_eq!(code, Some(1));
        assert!(stderr.starts_with("Error [remote_invalid]:"), "{stderr}");
        let (code, _, stderr) = profiles.run(&["remote", "show", "absent"]);
        assert_eq!(code, Some(1));
        assert!(stderr.starts_with("Error [remote_missing]:"), "{stderr}");
        assert!(stderr.contains("  try        vsd remote list"), "{stderr}");
    }
}
