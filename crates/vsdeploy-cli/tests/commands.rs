//! The binary end to end against a server core in the test's own process:
//! every command opens its session through a stand-in for `ssh` that runs
//! this test binary as the server of one session, on a Store in a temporary
//! directory, with a backend that builds nothing. It covers what no unit
//! test sees: the scope options, the context journal moving with the
//! commands, the confirmations and the texts, without a VM.

#[cfg(test)]
#[path = "../../vsdeploy-workspace/tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::support;
    use std::{
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::{Command, Output, Stdio},
    };
    use vsdeploy_domain::operation::OperationKind;
    use vsdeploy_workspace::ticket::{Ticket, TicketState};

    /// The stand-in for `ssh` runs this: one server session on standard
    /// input, answering on the descriptor the script kept for it. A real
    /// worker outlives its session; these are threads, so the process
    /// waits for them.
    #[test]
    fn server_child() {
        let Some(home) = std::env::var_os("VSD_TEST_SERVER_HOME") else {
            return;
        };
        let started = support::Started::default();
        let output = std::fs::OpenOptions::new()
            .write(true)
            .open("/proc/self/fd/3")
            .unwrap();
        support::serve(Path::new(&home), &started, std::io::stdin(), output);
        let workers: Vec<_> = started.lock().unwrap().drain(..).collect();
        for (_, worker) in workers {
            worker.join().unwrap();
        }
    }

    /// A machine with a server and a person's directories on it.
    struct Bench {
        directory: tempfile::TempDir,
    }

    impl Bench {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let id = support::create_store(&root.join("server"));
            let profile = include_str!("../../../profiles/remote.example.toml")
                .replace("# [stores.main]", "[stores.main]")
                .replace("# id = \"RETURNED_STORE_UUID\"", &format!("id = \"{id}\""));
            let remotes = root.join("config/vsdeploy/remotes");
            std::fs::create_dir_all(&remotes).unwrap();
            std::fs::write(remotes.join("box.toml"), profile).unwrap();
            let bin = root.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let script = "#!/bin/sh\n\
                          exec \"$VSD_TEST_SERVER\" --exact tests::server_child --nocapture \
                          3>&1 1>/dev/null\n";
            std::fs::write(bin.join("ssh"), script).unwrap();
            let executable = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(bin.join("ssh"), executable).unwrap();
            Self { directory }
        }

        fn root(&self) -> &Path {
            self.directory.path()
        }

        fn app(&self) -> PathBuf {
            self.root().join("app")
        }

        /// Run `vsd` without a terminal, outside the Project directory.
        fn run(&self, args: &[&str], variables: &[(&str, &str)]) -> Output {
            let root = self.root();
            let path = format!(
                "{}:{}",
                root.join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            );
            Command::new(env!("CARGO_BIN_EXE_vsd"))
                .args(args)
                .current_dir(root)
                .env("PATH", path)
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("XDG_STATE_HOME", root.join("state"))
                .env("VSD_TEST_SERVER", std::env::current_exe().unwrap())
                .env("VSD_TEST_SERVER_HOME", root.join("server"))
                .env_remove("VSD_TARGET")
                .env_remove("VSD_INSTALLATION")
                .envs(variables.iter().copied())
                .stdin(Stdio::null())
                .output()
                .unwrap()
        }

        /// A command in the Project (`-C app`) that must succeed: its
        /// standard output and standard error.
        fn ok(&self, args: &[&str]) -> (String, String) {
            self.ok_with(args, &[])
        }

        fn ok_with(&self, args: &[&str], variables: &[(&str, &str)]) -> (String, String) {
            let output = self.run(&[&["-C", "app"], args].concat(), variables);
            let (stdout, stderr) = texts(&output);
            assert!(output.status.success(), "{args:?}\n{stdout}\n{stderr}");
            (stdout, stderr)
        }

        /// A command in the Project that must fail with exit code 1: its
        /// standard error.
        fn refused(&self, args: &[&str]) -> String {
            let output = self.run(&[&["-C", "app"], args].concat(), &[]);
            let (stdout, stderr) = texts(&output);
            assert_eq!(
                output.status.code(),
                Some(1),
                "{args:?}\n{stdout}\n{stderr}"
            );
            stderr
        }
    }

    impl Bench {
        /// Whether the server's backend prepares and runs anything; its checks
        /// pass then. Until this says so, no version can be made.
        fn deploys(&self, any: bool) {
            let home = self.root().join("server");
            if any {
                support::deploy_with(&home, support::CheckMode::Pass);
            } else {
                support::deploys_nothing(&home);
            }
        }

        /// The one config of the scaffold, as this directory has it.
        fn settings(&self) -> PathBuf {
            let files = self.app().join(".vsd/config/box/main/web");
            files.join("settings.json")
        }

        /// The Revisions of the context's Installation, newest first, as the
        /// list names them.
        fn revisions(&self) -> Vec<String> {
            let (list, _) = self.ok(&["revision", "list"]);
            let rows = list.lines().skip(1);
            rows.filter_map(|row| row.split_whitespace().next().map(str::to_owned))
                .collect()
        }

        /// A command outside the Project that must fail with exit code 1: its
        /// standard error.
        fn refused_outside(&self, args: &[&str]) -> String {
            let output = self.run(args, &[]);
            let (stdout, stderr) = texts(&output);
            assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
            stderr
        }
    }

    fn texts(output: &Output) -> (String, String) {
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// A Project scaffolded in `app`, with the Target chosen.
    fn scaffolded() -> Bench {
        let bench = Bench::new();
        let scaffold = [
            "project",
            "scaffold",
            "app",
            "--template",
            "single",
            "--backend",
            "podman-quadlet",
        ];
        let output = bench.run(&scaffold, &[]);
        assert!(output.status.success(), "{:?}", texts(&output));
        // A new Project has a journal; nothing is chosen yet.
        assert!(bench.app().join(".vsd/context.toml").exists());
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.starts_with("No context yet"), "{stdout}");
        let stderr = bench.refused(&["release", "list"]);
        assert!(
            stderr.starts_with("Error [target_not_selected]: no Target: pass -t"),
            "{stderr}"
        );
        let (stdout, _) = bench.ok(&["context", "use", "box/main"]);
        assert!(stdout.starts_with("Context @1  box/main"), "{stdout}");
        bench
    }

    /// A server of a later build is asked for its version only, and the
    /// person is sent to the older side: putting this client's server over it
    /// would leave Stores nothing here can open.
    #[test]
    fn a_newer_server_is_left_alone_and_the_client_is_the_side_to_upgrade() {
        let bench = Bench::new();
        let asked = bench.root().join("asked");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *--version*) echo '9.0.0 protocol 9999';; \
             *) touch '{}'; exit 1;; esac\n",
            asked.display()
        );
        std::fs::write(bench.root().join("bin/ssh"), script).unwrap();
        let remedy = "upgrade vsd on this machine to 9.0.0";
        for args in [
            ["store", "init", "box/main"],
            ["store", "show", "-tbox/main"],
        ] {
            let output = bench.run(&args, &[]);
            let (_, stderr) = texts(&output);
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert!(stderr.starts_with("Error [version_mismatch]"), "{stderr}");
            assert!(stderr.contains(remedy), "{stderr}");
        }
        for command in ["version", "doctor"] {
            let (stdout, _) = texts(&bench.run(&[command, "-tbox/main"], &[]));
            assert!(stdout.contains(remedy), "{stdout}");
        }
        assert!(!asked.exists());
    }

    /// A server that ends with an error of its own was reached: the person
    /// reads that error, and not advice about `ssh`.
    #[test]
    fn an_error_of_the_server_is_shown_and_an_existing_store_says_how_to_list_it() {
        let bench = Bench::new();
        let build = format!(
            "{} protocol {}",
            env!("CARGO_PKG_VERSION"),
            vsdeploy_protocol::PROTOCOL
        );
        let server = |show: &str| {
            let script = format!(
                "#!/bin/sh\ncase \"$*\" in *--version*) echo '{build}';;\n\
                 *show*) {show};;\n\
                 *) echo 'vsd-server: Store main already exists' >&2; exit 1;; esac\n"
            );
            std::fs::write(bench.root().join("bin/ssh"), script).unwrap();
        };
        let there = format!(
            "echo '{{\"name\":\"main\",\"id\":\"{}\",\"backend\":\"PodmanQuadlet\",\"schema\":1}}'",
            vsdeploy_domain::StoreId::generate()
        );
        server(&there);
        let stderr = bench.refused_outside(&["store", "init", "box/main"]);
        assert!(
            stderr.contains(
                "Store box/main exists already; `vsd store show -t box/main` prints its entry"
            ),
            "{stderr}"
        );
        server("echo 'vsd-server: Store main does not exist' >&2; exit 1");
        for command in ["show", "init"] {
            let args: &[&str] = match command {
                "show" => &["store", "show", "-tbox/main"],
                _ => &["store", "init", "box/main"],
            };
            let stderr = bench.refused_outside(args);
            assert!(stderr.contains(" says: Store main "), "{stderr}");
            assert!(!stderr.contains("cannot reach"), "{stderr}");
            assert!(!stderr.contains("BatchMode"), "{stderr}");
        }
    }

    /// Publish, create `web`, start its config in the editor and prepare a
    /// first version: each step takes its scope from the one before.
    fn first_revision(bench: &Bench) {
        let (stdout, stderr) = bench.ok(&["release", "publish"]);
        assert!(
            stderr.starts_with("release publish on box/main (context)\n"),
            "{stderr}"
        );
        assert!(
            stdout.starts_with("Release 1 (1.0.0) published on box/main"),
            "{stdout}"
        );
        let (stdout, stderr) = bench.ok(&["installation", "create", "web"]);
        assert!(
            stderr.starts_with("installation create on box/main (context) · web\n"),
            "{stderr}"
        );
        assert!(
            stdout.starts_with("Installation web created on box/main"),
            "{stdout}"
        );
        // An editor that changes nothing: the example is a file of its own.
        let editor = [("EDITOR", "true")];
        let (stdout, stderr) = bench.ok_with(&["config", "edit"], &editor);
        let file = bench.settings();
        assert_eq!(
            stdout,
            format!("Edited {}\nNext: vsd deploy\n", file.display())
        );
        assert_eq!(stderr, "settings.json starts from its example\n");
        bench.deploys(true);
        let (stdout, stderr) = bench.ok(&["prepare", "--publish", "--with-edits", "--yes"]);
        assert!(
            stderr.starts_with(
                "prepare of box/main/example-service/web (context)\n\
                 Takes the code here: Release 1 (1.0.0), not in Git\n\
                 Takes the files edited here: settings.json\n"
            ),
            "{stderr}"
        );
        assert!(stderr.contains("✓ config apply  Revision #1"), "{stderr}");
        assert!(stdout.contains("Revision #1"), "{stdout}");
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("installation  web\n"), "{stdout}");
        assert!(stdout.contains("revision      Revision #1\n"), "{stdout}");
        let (stdout, _) = bench.ok(&["revision", "show"]);
        assert!(stdout.starts_with("Revision #1  "), "{stdout}");
    }

    /// D31: a chain of commands needs no IDs. Each accepted mutation moves
    /// the context, and the update path is publish and deploy, by the line
    /// the publish prints.
    #[test]
    fn a_working_copy_goes_from_scaffold_to_an_update_by_its_context() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let (stdout, stderr) = bench.ok(&["release", "publish"]);
        assert!(
            stdout.starts_with("Release 2 (1.0.0) published"),
            "{stdout}"
        );
        assert!(
            stderr.ends_with("Next: vsd deploy --release 2\n"),
            "{stderr}"
        );
        // The chain starts with what it acts on; a backend that deploys
        // nothing is where it stops, and it leaves nothing.
        let deploy = ["deploy", "--release", "2", "--yes"];
        bench.deploys(false);
        let stderr = bench.refused(&deploy);
        assert!(
            stderr.starts_with(
                "deploy of box/main/example-service/web (context) · Release 2 (1.0.0)\n"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains("Error [operation_failed]: nothing changed on web: "),
            "{stderr}"
        );
        assert_eq!(bench.revisions(), ["#1"]);
        bench.deploys(true);
        let (stdout, stderr) = bench.ok(&deploy);
        assert!(stderr.contains("Revision #1 → #3"), "{stderr}");
        assert!(
            stdout.starts_with("web runs Revision #3 · Release 2 (1.0.0)"),
            "{stdout}"
        );
        // The Revision a pull names is the context's.
        let (stdout, _) = bench.ok(&["config", "pull", "--revision", "1"]);
        assert!(stdout.starts_with("Files of Revision "), "{stdout}");
        let (stdout, _) = bench.ok(&["context"]);
        assert!(
            stdout.contains("release       Release 1 (1.0.0)\n"),
            "{stdout}"
        );
        assert!(stdout.contains("revision      Revision #1\n"), "{stdout}");
        bench.deploys(false);
        a_rollback_starts_with_a_copy(&bench);
        a_deploy_publishes_what_no_release_has(&bench);
        // With a variable set, the context alone does not say where a bare
        // command would act.
        let variables = [("VSD_TARGET", "box/main")];
        let (_, stderr) = bench.ok_with(&["release", "publish"], &variables);
        assert!(
            stderr.ends_with("Next: vsd deploy --release 4 -t box/main -i web\n"),
            "{stderr}"
        );
    }

    /// An `ssh` that loses its connection once the file it answers exists.
    fn losing_ssh(bench: &Bench) -> PathBuf {
        let lost = bench.root().join("lost");
        let script = format!(
            "#!/bin/sh\n\
             exec 4<&0\n\
             \"$VSD_TEST_SERVER\" --exact tests::server_child --nocapture \
             3>&1 1>/dev/null <&4 &\n\
             server=$!\n\
             while kill -0 $server 2>/dev/null; do\n\
             if [ -e '{}' ]; then kill -9 $server; \
             echo 'Connection to box closed by remote host.' >&2; exit 255; fi\n\
             sleep 0.05\n\
             done\n\
             wait $server\n",
            lost.display()
        );
        std::fs::write(bench.root().join("bin/ssh"), script).unwrap();
        lost
    }

    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Lost {
        error: LostWait,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct LostWait {
        code: String,
        message: String,
        target: String,
        operation: LostOperation,
    }
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct LostOperation {
        kind: String,
    }

    /// How many Prepares this machine was told were accepted.
    fn accepted_prepares(bench: &Bench) -> usize {
        let tickets = std::fs::read_dir(bench.root().join("state/vsdeploy/tickets")).unwrap();
        let accepted = tickets.flatten().filter(|ticket| {
            let ticket = std::fs::read(ticket.path()).unwrap_or_default();
            serde_json::from_slice::<Ticket>(&ticket).is_ok_and(|it| {
                it.kind == OperationKind::Prepare && it.state == TicketState::Accepted
            })
        });
        accepted.count()
    }

    /// D56: a deploy whose connection is lost ends at that step. It says
    /// which operation goes on, that the Promote was not started, and what to
    /// run next; the same facts are in its JSON document.
    #[test]
    fn a_deploy_that_loses_its_connection_says_where_it_stands() {
        let bench = scaffolded();
        first_revision(&bench);
        let home = bench.root().join("server");
        let lost = losing_ssh(&bench);
        let before = accepted_prepares(&bench);
        let _held = support::hold_workers(&home);
        let deploy = ["-C", "app", "deploy", "--publish", "--yes", "-o", "json"];
        let output = std::thread::scope(|scope| {
            let deploy = scope.spawn(|| bench.run(&deploy, &[]));
            // The Prepare is held at the server, and the deploy knows that it
            // was accepted: before that answer it would not know.
            while accepted_prepares(&bench) == before {
                assert!(!deploy.is_finished(), "the deploy ended before its Prepare");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::fs::write(&lost, b"").unwrap();
            deploy.join().unwrap()
        });
        assert_eq!(output.status.code(), Some(1), "{:?}", texts(&output));
        let lost: Lost = serde_json::from_slice(&output.stdout).unwrap();
        let expected = Lost {
            error: LostWait {
                code: "wait_lost".into(),
                message: "deploy stopped: the wait for prepare of box/main/example-service/web was cut off: \
                          the SSH connection was lost"
                    .into(),
                target: "box/main".into(),
                operation: LostOperation {
                    kind: "Prepare".into(),
                },
            },
        };
        assert_eq!(lost, expected);
        // Every later connection is lost too: the text form of a command
        // that never got one.
        let stderr = bench.refused(&["operation", "list"]);
        assert!(stderr.starts_with("Error [transport]:"), "{stderr}");
        assert!(
            stderr.contains("  try        ssh -o BatchMode=yes"),
            "{stderr}"
        );
    }

    /// D68: `--publish` publishes the code of the directory when no Release
    /// has it, and what a publish leaves out does not count. A Release that
    /// was made for a deploy which failed is there for the next one.
    fn a_deploy_publishes_what_no_release_has(bench: &Bench) {
        let deploy = ["deploy", "--publish", "--yes"];
        std::fs::write(bench.app().join(".vsd/note"), "private").unwrap();
        let stderr = bench.refused(&deploy);
        assert!(
            stderr.contains("Takes the code here: Release 1 (1.0.0), not in Git\n")
                || stderr.contains("Takes the code here: Release 2 (1.0.0), not in Git\n"),
            "{stderr}"
        );
        assert!(!stderr.contains("release publish"), "{stderr}");
        let manifest = bench.app().join("deploy/project.toml");
        let before = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("{before}\n# changed\n")).unwrap();
        let stderr = bench.refused(&deploy);
        let said = "Takes the code here: a new Release, not in Git\n";
        assert!(stderr.contains(said), "{stderr}");
        let step = "✓ release publish  Release 3 (1.0.0) ";
        assert!(stderr.contains(step), "{stderr}");
        assert!(
            stderr.contains("Error [operation_failed]: nothing changed on web: "),
            "{stderr}"
        );
        let stderr = bench.refused(&deploy);
        let said = "Takes the code here: Release 3 (1.0.0), not in Git\n";
        assert!(stderr.contains(said), "{stderr}");
        std::fs::write(&manifest, before).unwrap();
    }

    /// D36: a rollback copies the Revision it goes back to as the newest and
    /// deploys the copy; as this server's backend deploys nothing, the copy
    /// is removed again and the context stays where it was.
    fn a_rollback_starts_with_a_copy(bench: &Bench) {
        let stderr = bench.refused(&["rollback", "1", "--yes"]);
        assert!(
            stderr.starts_with(
                "rollback of box/main/example-service/web (context) · to Revision #1 · Release 1 (1.0.0)\n"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains("✓ revision copy  Revision #4, a copy of #1"),
            "{stderr}"
        );
        assert!(
            stderr.contains("Error [operation_failed]: nothing changed on web: "),
            "{stderr}"
        );
        assert!(
            stderr.contains("✓ revision remove  Revision #4 "),
            "{stderr}"
        );
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("revision      Revision #1\n"), "{stdout}");
    }

    /// Another version runs: the installed one with other config files.
    fn another_version(bench: &Bench) {
        write_settings(bench, "{\"another\": true}\n");
        bench.ok(&["config", "apply", "--yes"]);
    }

    /// D31: a command that changes what runs or removes asks when a value
    /// came from the context, and never without a terminal; `--yes` on a
    /// removal takes nothing from the journal.
    #[test]
    fn commands_ask_by_where_their_values_came_from() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        // What runs cannot be removed: another version takes its place.
        another_version(&bench);

        let stderr = bench.refused(&["stop"]);
        assert!(
            stderr.contains(
                "Error [not_confirmed]: `stop of box/main/example-service/web (context)` asks before \
                 it goes on, and no terminal can answer; pass --yes"
            ),
            "{stderr}"
        );
        // Everything written: the command goes on.
        let (_, stderr) = bench.ok(&["stop", "-t", "box/main", "-i", "web"]);
        assert_eq!(stderr, "stop of box/main/example-service/web\n");
        let stderr = bench.refused(&["revision", "rm", "1"]);
        assert!(stderr.contains("Error [not_confirmed]:"), "{stderr}");
        let stderr = bench.refused(&["revision", "rm", "1", "--yes"]);
        assert!(
            stderr.starts_with("Error [target_not_selected]: no Target: with --yes a removing"),
            "{stderr}"
        );
        let scope = [("VSD_TARGET", "box/main"), ("VSD_INSTALLATION", "web")];
        let (stdout, stderr) = bench.ok_with(&["revision", "rm", "1", "--yes"], &scope);
        assert!(
            stderr.starts_with(
                "revision remove of box/main/example-service/web (Store: VSD_TARGET, Installation: VSD_INSTALLATION) · Revision #1"
            ),
            "{stderr}"
        );
        assert!(stdout.contains(" of web removed"), "{stdout}");
        // A value of the environment the server does not know is named.
        let gone = [("VSD_INSTALLATION", "gone")];
        let output = bench.run(&["-C", "app", "revision", "list"], &gone);
        let (_, stderr) = texts(&output);
        assert!(stderr.starts_with("Error [not_found]:"), "{stderr}");
        assert!(
            stderr.contains("  taken      the Installation from VSD_INSTALLATION\n"),
            "{stderr}"
        );
        a_chain_does_not_start_without_a_terminal(&bench);
        a_protected_target_asks(&bench);
        // The removal of the Installation clears it from every entry.
        let removal = ["installation", "rm", "web", "--yes", "-t", "box/main"];
        let (stdout, _) = bench.ok(&removal);
        assert!(stdout.starts_with("Installation web removed"), "{stdout}");
        let (stdout, _) = bench.ok(&["context", "list"]);
        assert!(!stdout.contains("web"), "{stdout}");
    }

    /// `deploy` and `rollback` ask after their first steps (Prepare and
    /// Check; a rollback's copy before them). A chain that would ask and
    /// has no terminal must fail before it does any of them.
    fn a_chain_does_not_start_without_a_terminal(bench: &Bench) {
        // Revision 1 was removed above; Revision 2 is the newest.
        let revisions = bench.revisions();
        let (before, _) = bench.ok(&["operation", "list"]);
        for (chain, code) in [
            (&["deploy"][..], "code_not_named"),
            (&["deploy", "--publish"], "not_confirmed"),
            (&["rollback", "2"], "not_confirmed"),
        ] {
            let stderr = bench.refused(chain);
            assert!(stderr.contains(&format!("Error [{code}]:")), "{stderr}");
            assert!(!stderr.contains('✓') && !stderr.contains('✗'), "{stderr}");
        }
        assert_eq!(bench.revisions(), revisions, "no copy was made");
        let (stdout, _) = bench.ok(&["operation", "list"]);
        assert_eq!(stdout, before, "no step ran");
    }

    /// A Store marked protected in its Remote profile asks before every
    /// mutation, whatever the command line says; `--yes` answers.
    fn a_protected_target_asks(bench: &Bench) {
        let profile = bench.root().join("config/vsdeploy/remotes/box.toml");
        let open = std::fs::read_to_string(&profile).unwrap();
        let protected = open.replace("[stores.main]\n", "[stores.main]\nprotected = true\n");
        assert_ne!(open, protected);
        std::fs::write(&profile, protected).unwrap();
        let create = ["installation", "create", "api", "-t", "box/main"];
        let stderr = bench.refused(&create);
        assert!(stderr.contains("Error [not_confirmed]:"), "{stderr}");
        bench.ok(&[&create[..], &["--yes"]].concat());
        std::fs::write(&profile, open).unwrap();
    }

    /// D31, D33, D34: an operation that was not waited for is the context's
    /// last one, and the command that learns its outcome records it; lists
    /// continue with `--after`; the journal's entries are returned to.
    #[test]
    fn an_outcome_learned_later_moves_the_context_and_lists_continue() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        write_settings(&bench, "{\"another\": true}\n");
        let prepare = ["prepare", "--publish", "--with-edits", "--yes", "--no-wait"];
        let (stdout, stderr) = bench.ok(&prepare);
        assert!(
            stderr.starts_with("prepare of box/main/example-service/web (context)\n"),
            "{stderr}"
        );
        assert!(
            stderr.contains("Follow with `vsd operation show "),
            "{stderr}"
        );
        let operation = stdout.trim().to_owned();
        let (stdout, _) = bench.ok(&["operation", "show", "--wait"]);
        assert!(
            stdout.starts_with(&format!("Operation {operation}  ")),
            "{stdout}"
        );
        assert!(
            stdout.contains("prepared for web · Revision #2 · Release 1"),
            "{stdout}"
        );
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("revision      Revision #2\n"), "{stdout}");
        let (stdout, _) = bench.ok(&["revision", "show", "@"]);
        assert!(stdout.starts_with("Revision #2  "), "{stdout}");
        // The log of the context's last operation; this backend writes none.
        bench.ok(&["operation", "log"]);

        lists_continue(&bench);
        entries_are_returned_to(&bench);
    }

    /// The command an interrupted or lost wait prints works as it stands:
    /// a whole ID is followed through its ticket, whatever the scope is.
    #[test]
    fn a_whole_operation_id_is_found_wherever_it_was_sent() {
        let bench = scaffolded();
        bench.ok(&["release", "publish"]);
        let (stdout, _) = bench.ok(&["installation", "create", "web", "--no-wait", "-o", "id"]);
        let operation = stdout.trim();
        let elsewhere = [("VSD_TARGET", "elsewhere/main")];
        let wait = ["operation", "show", operation, "--wait"];
        let (stdout, _) = bench.ok_with(&wait, &elsewhere);
        assert!(stdout.contains("Installation web created"), "{stdout}");
        // What was learned is recorded in this working copy.
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("installation  web\n"), "{stdout}");
        // A prefix, and a Target that is written, are looked up there.
        for args in [
            &["operation", "show", &operation[..8]][..],
            &["operation", "show", operation, "-t", "elsewhere/main"],
        ] {
            let output = bench.run(&[&["-C", "app"], args].concat(), &elsewhere);
            let (_, stderr) = texts(&output);
            assert!(stderr.contains("Error [remote_missing]"), "{stderr}");
        }
    }

    /// A command that reads nothing of the manifest works while it is being
    /// edited; the one that sends it says what is wrong.
    #[test]
    fn a_broken_manifest_stops_only_what_reads_it() {
        let bench = scaffolded();
        first_revision(&bench);
        std::fs::write(bench.app().join("deploy/project.toml"), "not a manifest").unwrap();
        bench.ok(&["installation", "list"]);
        bench.ok_with(&["config", "edit"], &[("EDITOR", "true")]);
        bench.ok(&["deploy", "--release", "1", "--yes"]);
        bench.ok(&["revision", "list"]);
        let stderr = bench.refused(&["deploy", "--publish", "--yes"]);
        assert!(stderr.contains("project.toml"), "{stderr}");
        let stderr = bench.refused(&["release", "publish"]);
        assert!(stderr.contains("project.toml"), "{stderr}");
    }

    /// Every list names the row the next page continues after.
    fn lists_continue(bench: &Bench) {
        let (stdout, stderr) = bench.ok(&["revision", "list", "--limit", "1"]);
        assert!(stdout.contains("\n#2  "), "{stdout}");
        assert_eq!(stderr, "More: --after 2\n");
        let (stdout, stderr) = bench.ok(&["revision", "list", "--after", "2"]);
        assert!(
            stdout.contains("\n#1  ") && !stdout.contains("\n#2  "),
            "{stdout}"
        );
        assert_eq!(stderr, "");
        let (_, stderr) = bench.ok(&["operation", "list", "-i", "web", "--limit", "1"]);
        let row = stderr.trim().strip_prefix("More: --after ").expect(&stderr);
        let (stdout, _) = bench.ok(&["operation", "list", "-i", "web", "--after", row]);
        assert!(stdout.contains("  prepare  "), "{stdout}");
        assert!(!stdout.contains("revision copy"), "{stdout}");
        let (stdout, _) = bench.ok(&["release", "list", "--json"]);
        assert!(stdout.contains("\"schema\": 17"), "{stdout}");
        assert!(stdout.contains("\"target\": \"box/main\""), "{stdout}");
        let (stdout, _) = bench.ok(&["installation", "create", "api", "-q"]);
        assert_eq!(stdout.trim().len(), 36, "an ID: {stdout}");
    }

    /// Going back is taking an older entry.
    fn entries_are_returned_to(bench: &Bench) {
        let (stdout, _) = bench.ok(&["context", "list"]);
        let rows: Vec<&str> = stdout.lines().skip(1).collect();
        assert!(
            rows[0].contains("api") && rows[1].contains("web"),
            "{stdout}"
        );
        let before = rows[1].split_whitespace().next().unwrap();
        let (stdout, _) = bench.ok(&["context", "use", "-"]);
        assert!(
            stdout.starts_with(&format!("Context @{before}  box/main")),
            "{stdout}"
        );
        assert!(stdout.contains("installation  web\n"), "{stdout}");
        let (stdout, _) = bench.ok(&["context", "use", "@1"]);
        assert!(stdout.starts_with("Context @1  box/main"), "{stdout}");
        // The top has no Installation now: `@` is the newest entry with one.
        let (stdout, _) = bench.ok(&["installation", "show", "@"]);
        assert!(stdout.starts_with("Installation web  "), "{stdout}");
        // Choosing an Installation looks it up on the server.
        let (stdout, _) = bench.ok(&["context", "use", "-i", "api"]);
        assert!(stdout.contains("installation  api\n"), "{stdout}");
        let stderr = bench.refused(&["context", "use", "-i", "nobody"]);
        assert!(stderr.starts_with("Error [not_found]:"), "{stderr}");
    }

    /// A network belongs to the Store, so its commands run in any directory;
    /// inside a Project they take the Target of its context.
    #[test]
    fn networks_are_managed_outside_of_any_project() {
        let bench = scaffolded();
        let outside = |args: &[&str]| {
            let output = bench.run(args, &[]);
            let (stdout, stderr) = texts(&output);
            (output.status.code(), stdout, stderr)
        };
        let done = |args: &[&str]| {
            let (code, stdout, stderr) = outside(args);
            assert_eq!(code, Some(0), "{args:?}: {stderr}");
            stdout
        };
        // The only Store of this machine needs no name.
        assert!(!done(&["network", "list"]).contains("edge"));
        let stdout = done(&["network", "create", "edge"]);
        assert_eq!(stdout, "Network edge created on box/main\n");
        let (code, _, stderr) = outside(&["network", "create", "edge", "-t", "box/main"]);
        assert_eq!(code, Some(1));
        assert!(stderr.contains("edge"), "{stderr}");
        // What happened to it is asked for the same way.
        let operation = stderr
            .split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
            .find(|word| word.len() == 36)
            .expect(&stderr);
        let (code, stdout, stderr) = outside(&["operation", "show", operation]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stdout.contains("network create"), "{stdout}");

        let (stdout, _) = bench.ok(&["network", "list"]);
        assert!(stdout.starts_with("NAME  "), "{stdout}");
        assert!(stdout.contains("\nedge  "), "{stdout}");
        let (stdout, _) = bench.ok(&["network", "show", "edge"]);
        assert!(
            stdout.starts_with("Network edge  on box/main\n"),
            "{stdout}"
        );
        let (stdout, _) = bench.ok(&["network", "remove", "edge", "--yes", "-t", "box/main"]);
        assert_eq!(stdout, "Network edge removed on box/main\n");
        // The working copy's context is about its Installations.
        let (stdout, _) = bench.ok(&["context", "list"]);
        assert_eq!(stdout.lines().count(), 2, "{stdout}");
        let stderr = bench.refused(&["network", "show", "edge"]);
        assert!(stderr.starts_with("Error [not_found]:"), "{stderr}");
        assert!(stderr.contains("vsd network create"), "{stderr}");
    }

    /// A command in the Project: its exit code, standard output and error.
    fn outcome(bench: &Bench, args: &[&str]) -> (Option<i32>, String, String) {
        let output = bench.run(&[&["-C", "app"], args].concat(), &[]);
        let (stdout, stderr) = texts(&output);
        (output.status.code(), stdout, stderr)
    }

    /// The newest operation of the Installation in the context: its ID.
    fn newest_operation(bench: &Bench) -> String {
        let (list, _) = bench.ok(&["operation", "list", "-o", "id"]);
        list.lines().next().unwrap().to_owned()
    }

    /// The JSON document of a command that answers with an operation, as
    /// the contract defines it: a result, or an error with its code.
    #[derive(serde::Deserialize)]
    struct Document {
        schema: u32,
        result: Option<Answered>,
        error: Option<Refused>,
    }
    #[derive(serde::Deserialize)]
    struct Answered {
        operation: vsdeploy_protocol::OperationView,
    }
    #[derive(serde::Deserialize)]
    struct Refused {
        code: String,
        operation: vsdeploy_protocol::OperationView,
    }

    /// Whether the operation of a JSON document is a completed Check that
    /// recorded `passed`, and the document's error code.
    fn recorded_check(stdout: &str) -> (Option<bool>, Option<String>) {
        use vsdeploy_domain::operation::{OperationResult, OperationState};
        let document: Document = serde_json::from_str(stdout).unwrap();
        assert_eq!(document.schema, 17, "{stdout}");
        let code = document.error.as_ref().map(|error| error.code.clone());
        let view = match (document.result, document.error) {
            (Some(answered), None) => answered.operation,
            (None, Some(refused)) => refused.operation,
            (Some(_), Some(_)) | (None, None) => panic!("one of result and error: {stdout}"),
        };
        let passed = match view.state {
            OperationState::Succeeded {
                result: OperationResult::Check(check),
            } => Some(check.passed),
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Succeeded { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. } => None,
        };
        (passed, code)
    }

    /// The receipt of a Check follows its recorded outcome wherever it is
    /// printed: as a step of a chain, as the result of `check`, and read
    /// again by `operation show`, in every form; the exit code agrees.
    #[test]
    fn a_check_receipt_says_what_the_check_recorded() {
        let bench = scaffolded();
        first_revision(&bench);
        let home = bench.root().join("server");
        checks_that_pass(&bench, &home);
        support::deploy_with(&home, support::CheckMode::Fail);
        let failed = a_failed_check_ends_the_chain(&bench);
        a_failed_check_is_read_again_as_failed(&bench, &failed);
        a_failed_check_ends_a_rollback(&bench);
        support::deploy_with(&home, support::CheckMode::Error);
        a_check_that_could_not_run_has_no_verdict(&bench);
    }

    /// Two checks that pass, standalone and read again; none declared; a
    /// chain whose Check passes promotes.
    fn checks_that_pass(bench: &Bench, home: &Path) {
        support::deploy_with(home, support::CheckMode::Pass);
        bench.ok(&["prepare", "--publish"]);
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(stdout.starts_with("Check of Plan "), "{stdout}");
        let lines: Vec<&str> = stdout.lines().collect();
        assert!(lines[0].ends_with(" passed · 2 checks"), "{stdout}");
        assert_eq!(
            lines[1..],
            [
                "  ✓ app                            0.1s",
                "  ✓ app-2                          0.1s"
            ],
            "a line per check: {stdout}"
        );
        let passed = newest_operation(bench);
        let (stdout, _) = bench.ok(&["operation", "show", &passed]);
        assert!(stdout.contains("  state      succeeded\n"), "{stdout}");
        assert!(stdout.contains(" passed · 2 checks\n"), "{stdout}");
        assert!(stdout.contains("\n\nChecks\n  ✓ app  "), "{stdout}");
        let (code, _, stderr) = outcome(bench, &["operation", "show", &passed, "--wait"]);
        assert_eq!(code, Some(0), "{stderr}");

        support::deploy_with(home, support::CheckMode::None);
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(
            stdout.ends_with(" passed · no checks declared\n"),
            "{stdout}"
        );
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--publish", "--yes"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(
            stderr.contains("  ✓ check    no checks declared · passed\n"),
            "{stderr}"
        );

        support::deploy_with(home, support::CheckMode::Pass);
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--publish", "--yes"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(
            stderr.contains("  ✓ check    2 checks passed  "),
            "{stderr}"
        );
        assert!(stderr.contains("  ✓ promote  "), "{stderr}");
        assert!(
            stdout.starts_with("web runs Revision #1 · Release 1 (1.0.0)"),
            "{stdout}"
        );
    }

    /// The deploy is one row that its failed Check stands for; its steps are
    /// there when they are asked for.
    fn history_of_the_refused_deploy(bench: &Bench, failed: &str) {
        let (list, _) = bench.ok(&["operation", "list"]);
        let row = list.lines().nth(1).unwrap();
        assert!(
            row.contains("  deploy  ") && row.contains("  check failed  "),
            "{list}"
        );
        assert!(row.starts_with(&failed[..8]), "{list}");
        // The next page goes on before the whole command.
        let (_, stderr) = bench.ok(&["operation", "list", "--limit", "1"]);
        let row = stderr.trim().strip_prefix("More: --after ").expect(&stderr);
        let (list, _) = bench.ok(&["operation", "list", "--after", row]);
        assert!(!list.contains("check failed"), "{list}");
        let (list, _) = bench.ok(&["operation", "list", "--steps"]);
        let kinds: Vec<&str> = list
            .lines()
            .skip(1)
            .filter_map(|row| row.split_whitespace().nth(1))
            .collect();
        assert_eq!(&kinds[..2], ["check", "prepare"], "{list}");
    }

    /// The second of two checks fails: `deploy` and `rollback` end at Check
    /// with exit 3, and what ran before keeps running. Returns the ID of the
    /// failed Check of the deploy.
    fn a_failed_check_ends_the_chain(bench: &Bench) -> String {
        // One that waits is deployed as it is, not as a copy.
        write_settings(bench, "{\"another\": true}\n");
        bench.ok(&["config", "apply", "--no-deploy", "--yes"]);
        let deploy = ["deploy", "--revision", "2", "--yes"];
        let (code, stdout, stderr) = outcome(bench, &deploy);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        assert_eq!(stdout, "", "{stderr}");
        let ran = "app-2 failed · 2 of 3 ran";
        assert!(
            stderr.contains(&format!("  ✗ check    {ran}  ")),
            "{stderr}"
        );
        assert!(
            stderr.contains(
                "             ├ ✓ app                          0.1s\n\
                 \x20            ├ ✗ app-2  exited with 1         0.1s\n\
                 \x20            └ ○ token  not run\n"
            ),
            "a line per check under the step: {stderr}"
        );
        assert!(
            !stderr.contains("✓ promote") && !stderr.contains("· promote"),
            "the chain ends at Check: {stderr}"
        );
        assert!(
            stderr.contains(
                "Error [check_failed]: web runs as before: check \"app-2\" failed (exited with 1)\n\
                 \x20 the example token is refused\n\
                 \x20 left       "
            ),
            "the output of the failed check follows the error: {stderr}"
        );
        assert!(!stderr.contains("  reason  "), "{stderr}");
        for line in [
            "  left       Revision #2 stays prepared, and nothing runs differently; ",
            "  go on      vsd check -i box/main/example-service/web --plan ",
            "  drop it    vsd prepare --drop -i box/main/example-service/web\n",
        ] {
            assert!(stderr.contains(line), "{line}: {stderr}");
        }
        let failed = newest_operation(bench);
        // The Promote was never submitted: Revision #1 still runs.
        history_of_the_refused_deploy(bench, &failed);
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(list.contains("  prepared\n"), "{list}");
        let (status, _) = bench.ok(&["status"]);
        assert!(status.contains("  prepared "), "{status}");
        assert!(status.contains(", its check failed\n"), "{status}");
        let (stdout, _) = bench.ok(&["installation", "show"]);
        assert!(stdout.contains("Revision #1"), "{stdout}");
        failed
    }

    /// It takes the place of the version whose Check failed before, says so
    /// before anything else, and waits itself.
    fn a_failed_check_ends_a_rollback(bench: &Bench) {
        let (code, stdout, stderr) = outcome(bench, &["rollback", "1", "--yes"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        let ran = "  ✗ check          app-2 failed · 2 of 3 ran  ";
        assert!(stderr.contains(ran), "{stderr}");
        assert!(
            stderr.contains("removed Revision #2, which never started"),
            "{stderr}"
        );
        let said = stderr.lines().nth(1).unwrap();
        assert!(
            said.starts_with(
                "This replaces the prepared version: Release 1 (1.0.0) · Revision #2, "
            ) && said.ends_with(", its check failed"),
            "{stderr}"
        );
        let (stdout, _) = bench.ok(&["revision", "list", "-q"]);
        assert_eq!(stdout.lines().count(), 2, "{stdout}");
    }

    /// Read again, the failed Check says so in text and wide; a plain read
    /// exits 0, waiting for the outcome 3; JSON keeps `Succeeded` with
    /// `passed: false`, also from a standalone `check`; `--no-wait` reports
    /// the admission.
    fn a_failed_check_is_read_again_as_failed(bench: &Bench, failed: &str) {
        for format in [&[][..], &["-o", "wide"][..]] {
            let (stdout, _) = bench.ok(&[&["operation", "show", failed][..], format].concat());
            assert!(stdout.contains("  state      check failed\n"), "{stdout}");
            assert!(
                stdout.contains(" failed · app-2 exited with 1 · 2 of 3 checks ran\n"),
                "{stdout}"
            );
            assert!(!stdout.contains("passed"), "{stdout}");
        }
        let (code, stdout, stderr) = outcome(bench, &["operation", "show", failed, "--wait"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        assert!(stderr.starts_with("Error [check_failed]: "), "{stderr}");
        let (stdout, _) = bench.ok(&["operation", "show", failed, "-o", "json"]);
        assert_eq!(recorded_check(&stdout), (Some(false), None), "{stdout}");

        // The version of the rollback still waits, and is checked again.
        let (code, stdout, stderr) = outcome(bench, &["check", "-o", "json"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        let check_failed = Some("check_failed".to_owned());
        assert_eq!(
            recorded_check(&stdout),
            (Some(false), check_failed),
            "{stdout}"
        );
        let (code, stdout, stderr) = outcome(bench, &["check", "--no-wait"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    }

    /// The backend could not run the checks: the operation failed, which is
    /// no verdict; it exits 1, also when waited for again.
    fn a_check_that_could_not_run_has_no_verdict(bench: &Bench) {
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(1), "{stdout}\n{stderr}");
        assert!(stderr.contains("Error [operation_failed]: "), "{stderr}");
        assert!(
            stderr.contains("the check container did not start"),
            "{stderr}"
        );
        let errored = newest_operation(bench);
        let (stdout, _) = bench.ok(&["operation", "show", &errored]);
        assert!(stdout.contains("  state      failed"), "{stdout}");
        assert!(
            stdout.contains("the check container did not start"),
            "{stdout}"
        );
        assert!(
            !stdout.contains("passed") && !stdout.contains("checks ran"),
            "{stdout}"
        );
        let (code, _, stderr) = outcome(bench, &["operation", "show", &errored, "--wait"]);
        assert_eq!(code, Some(1), "{stderr}");
    }

    /// Run `vsd -C app ARGS` on a terminal (util-linux `script`) and answer
    /// its question with `answer`: its exit code and what the terminal
    /// showed.
    fn on_terminal(bench: &Bench, args: &[&str], answer: &str) -> (Option<i32>, String) {
        on_terminal_after(bench, args, "", &format!("{answer}\n"))
    }

    /// [`on_terminal`], typing `keys` once the terminal shows `prompt`.
    fn on_terminal_after(
        bench: &Bench,
        args: &[&str],
        prompt: &str,
        keys: &str,
    ) -> (Option<i32>, String) {
        talked(bench, args, &[(prompt, keys)])
    }

    /// [`on_terminal_after`] for several prompts, one after the other.
    fn talked<K: AsRef<[u8]>>(
        bench: &Bench,
        args: &[&str],
        talk: &[(&str, K)],
    ) -> (Option<i32>, String) {
        use std::io::{Read as _, Write as _};
        let root = bench.root();
        let vsd = env!("CARGO_BIN_EXE_vsd");
        // `script` hands the line to a shell: every word quoted, so a path
        // with a space or a quote stays one word.
        let quoted = |word: &str| format!("'{}'", word.replace('\'', r"'\''"));
        let line = std::iter::once(vsd)
            .chain(["-C", "app"])
            .chain(args.iter().copied())
            .map(quoted)
            .collect::<Vec<_>>()
            .join(" ");
        let path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut child = Command::new("script")
            .args(["-qec", &line, "/dev/null"])
            .current_dir(root)
            .env("PATH", path)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("VSD_TEST_SERVER", std::env::current_exe().unwrap())
            .env("VSD_TEST_SERVER_HOME", root.join("server"))
            .env_remove("VSD_TARGET")
            .env_remove("VSD_INSTALLATION")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut screen = child.stdout.take().unwrap();
        let mut shown = Vec::new();
        let mut keyboard = child.stdin.take().unwrap();
        for (prompt, keys) in talk {
            while !String::from_utf8_lossy(&shown).contains(prompt) {
                let mut buffer = [0; 4096];
                let read = screen.read(&mut buffer).unwrap();
                assert!(
                    read > 0,
                    "no {prompt:?}: {}",
                    String::from_utf8_lossy(&shown)
                );
                shown.extend_from_slice(&buffer[..read]);
            }
            keyboard.write_all(keys.as_ref()).unwrap();
        }
        screen.read_to_end(&mut shown).unwrap();
        drop(keyboard);
        let shown = String::from_utf8_lossy(&shown).replace("\r\n", "\n");
        (child.wait().unwrap().code(), shown)
    }

    /// A rollback whose Promote is declined leaves nothing: its copy is
    /// removed again. A Promote on its own leaves the Plan prepared.
    #[test]
    fn a_declined_rollback_leaves_no_copy() {
        let bench = scaffolded();
        first_revision(&bench);
        let (_, shown) = bench.ok(&["deploy", "--publish", "--yes"]);
        assert!(
            shown.contains("\nDeploy of box/main/example-service/web: first start, Revision #1\n"),
            "the table is shown without a question too: {shown}"
        );
        for (block, next) in [
            ("s\n\nDeploy of box/main/", "the plan after the steps"),
            ("Revision #1\n  STARTS WITH", "the table under its title"),
            ("first start\n\n  ", "Promote after the plan"),
        ] {
            assert!(shown.contains(block), "{next}: {shown}");
        }
        assert!(shown.ends_with("s\n\n"), "before the result: {shown}");
        let (_, shown) = bench.ok(&["deploy", "--publish", "--yes", "-o", "json"]);
        assert!(!shown.contains("Deploy of web"), "{shown}");
        // #2 runs; the rollback to #1 makes #3 and is declined at Promote.
        another_version(&bench);
        let (code, shown) = on_terminal(&bench, &["rollback", "1"], "n");
        assert_eq!(code, Some(1), "{shown}");
        let table =
            shown.find("Rollback of box/main/example-service/web: Revision #2 → #3 (copy of #1)");
        let question = shown.find("Continue? [y/N]");
        assert!(table.is_some() && table < question, "{shown}");
        assert!(shown.contains("\n\nContinue? [y/N]"), "{shown}");
        assert!(
            shown.contains("the Revision this command made is removed again"),
            "{shown}"
        );
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(!list.contains("\n#3 "), "the copy is gone: {list}");
        // Ctrl-C at the question reaches every process of the terminal, `ssh`
        // among them, and leaves as little.
        let ctrl_c = on_terminal_after(&bench, &["rollback", "1"], "Continue? [y/N]", "\x03");
        let (code, shown) = ctrl_c;
        assert_eq!(code, Some(130), "{shown}");
        assert!(shown.contains("Error [wait_interrupted]"), "{shown}");
        assert!(
            shown.contains("the Revision this command made is removed again"),
            "{shown}"
        );
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(!list.contains("\n#4 "), "the copy is gone: {list}");
        bench.ok(&["prepare", "--revision", "2"]);
        // A Promote on its own shows the same table before its question, and
        // declined it leaves everything as it was.
        let (code, shown) = on_terminal(&bench, &["promote"], "n");
        assert_eq!(code, Some(1), "{shown}");
        let table = shown.find("Promote of box/main/example-service/web: Revision #2 again");
        let question = shown.find("Continue? [y/N]");
        assert!(table.is_some() && table < question, "{shown}");
        assert!(shown.contains("nothing was changed"), "{shown}");
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("Revision #2"), "{shown}");
    }

    /// The Plan of the prepared version, by the document of `installation show`.
    fn waiting_plan(bench: &Bench) -> String {
        let (shown, _) = bench.ok(&["installation", "show", "-o", "json"]);
        prepared_plan(&shown)
    }

    fn prepared_plan(shown: &str) -> String {
        #[derive(serde::Deserialize)]
        struct Shown {
            result: Detail,
        }
        #[derive(serde::Deserialize)]
        struct Detail {
            summary: Summary,
        }
        #[derive(serde::Deserialize)]
        struct Summary {
            prepared: Prepared,
        }
        #[derive(serde::Deserialize)]
        struct Prepared {
            plan: String,
        }
        let shown: Shown = serde_json::from_str(shown).unwrap();
        shown.result.summary.prepared.plan
    }

    /// The second version of the code runs, by the update path.
    fn second_version(bench: &Bench) {
        first_revision(bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let source = bench.app().join("app.py");
        let text = std::fs::read_to_string(&source).unwrap();
        std::fs::write(&source, format!("{text}# 2\n")).unwrap();
        bench.ok(&["release", "publish"]);
        bench.ok(&["deploy", "--release", "2", "--yes"]);
    }

    /// `git` in the Project, with nothing of this machine's settings.
    fn git(bench: &Bench, args: &[&str]) {
        let git = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(bench.app())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(git.status.success(), "{args:?}: {:?}", texts(&git));
    }

    /// Another version of the code in the directory.
    fn edit_code(bench: &Bench, line: &str) {
        let source = bench.app().join("app.py");
        let text = std::fs::read_to_string(&source).unwrap();
        std::fs::write(&source, format!("{text}{line}\n")).unwrap();
    }

    /// D68: a plain `deploy` takes the code of the directory, says which it is
    /// and asks. A "no" leaves its Release, which the next deploy finds, also
    /// once the same code is a commit.
    #[test]
    fn a_plain_deploy_takes_the_directory_and_asks() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        git(&bench, &["init", "-q", "-b", "main"]);
        git(&bench, &["add", "-A"]);
        git(&bench, &["commit", "-qm", "one"]);
        edit_code(&bench, "# 2");
        // A whole address does not say which code.
        let whole = ["deploy", "-i", "box/main/example-service/web"];
        let stderr = bench.refused(&whole);
        assert!(stderr.contains("Error [code_not_named]: "), "{stderr}");
        for way in ["deploy --publish --yes -i ", "deploy --release N --yes -i "] {
            assert!(stderr.contains(way), "{stderr}");
        }
        let (code, shown) = on_terminal(&bench, &whole, "n");
        assert_eq!(code, Some(1), "{shown}");
        for part in [
            "Takes the code here: a new Release, main ",
            ", 1 file not committed\n",
            "✓ release publish  Release 2 (1.0.0) ",
            "Revision #1 → #2",
            "  Code     a directory ",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert_eq!(bench.revisions(), ["#1"]);
        let (code, shown) = on_terminal(&bench, &whole, "y");
        assert_eq!(code, Some(0), "{shown}");
        let said = "Takes the code here: Release 2 (1.0.0), main ";
        assert!(shown.contains(said), "{shown}");
        assert!(
            shown.contains("web runs Revision #3 · Release 2 (1.0.0)"),
            "{shown}"
        );
        // The installed code again: nothing new to ask about or to publish.
        let (_, stderr) = bench.ok(&["deploy", "--publish", "--yes"]);
        assert!(!stderr.contains("release publish"), "{stderr}");
        assert_eq!(bench.revisions(), ["#3", "#1"]);
        git(&bench, &["commit", "-qam", "two"]);
        let release = ["release", "publish", "--git-ref", "HEAD"];
        bench.ok(&release);
        bench.ok(&["deploy", "--release", "3", "--yes"]);
        let (_, stderr) = bench.ok(&["deploy", "--publish", "--yes"]);
        assert!(
            stderr.contains("Takes the code here: Release 3 (1.0.0), main "),
            "the Release of a commit has the directory's code: {stderr}"
        );
    }

    /// The first deploy of an Installation asks too, though its whole address
    /// was written and no Release has the code of the directory yet.
    #[test]
    fn a_first_deploy_of_new_code_asks() {
        let bench = scaffolded();
        first_revision(&bench);
        edit_code(&bench, "# 2");
        let whole = ["deploy", "-i", "box/main/example-service/web"];
        let (code, shown) = on_terminal(&bench, &whole, "n");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("Continue? [y/N]"), "{shown}");
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("not deployed"), "{shown}");
    }

    /// An older version that is prepared needs no option from a person who
    /// answers for it.
    #[test]
    fn a_prepared_older_version_is_deployed_by_an_answer() {
        let bench = scaffolded();
        second_version(&bench);
        bench.ok(&["prepare", "--release", "1", "--yes"]);
        let (code, shown) = on_terminal(&bench, &["deploy", "--revision", "3"], "y");
        assert_eq!(code, Some(0), "{shown}");
        assert!(shown.contains("Older code replaces newer"), "{shown}");
        assert!(shown.contains("web runs Revision #3"), "{shown}");
    }

    /// A settings file that cannot be read stops the command before it
    /// publishes, and what stops it after that names the Release it left.
    #[test]
    fn a_deploy_publishes_only_what_it_can_go_on_with() {
        let bench = scaffolded();
        with_a_network(&bench);
        let create = ["installation", "create", "web", "--port", "app.http=3456"];
        bench.ok(&[&create[..], &["--network", "edge=proxy"]].concat());
        configs(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let text = text.replace("[\"shop\"] }", "[\"shop\"], mail = [\"shop\"] }");
        std::fs::write(&manifest, text).unwrap();
        let missing = ["deploy", "--publish", "--settings", "none.toml", "--yes"];
        let stderr = bench.refused(&missing);
        assert!(stderr.contains("none.toml does not exist"), "{stderr}");
        assert!(!bench.ok(&["release", "list"]).0.contains("\n2 "));
        // Ctrl-C at the question for the new network.
        let asked = "Network mail: which network of the server is it?";
        let (code, shown) = on_terminal_after(&bench, &["deploy"], asked, "\x03");
        assert_eq!(code, Some(130), "{shown}");
        assert!(shown.contains("✓ release publish  Release 2"), "{shown}");
        assert!(shown.contains("deploy stopped: interrupted"), "{shown}");
        assert!(bench.ok(&["release", "list"]).0.contains("\n2 "));
    }

    /// The example of the scaffold's one config, as the directory has it.
    fn write_example(bench: &Bench, text: &str) {
        let manifest = bench.app().join("deploy/project.toml");
        let manifest = std::fs::read_to_string(manifest).unwrap();
        let example = manifest
            .lines()
            .find_map(|line| line.trim().strip_prefix("example = \""))
            .and_then(|rest| rest.split('"').next())
            .unwrap();
        std::fs::write(bench.app().join(example), text).unwrap();
    }

    /// D70: the first `deploy` of a Project does what `release publish`,
    /// `installation create` and `config edit` do one by one. It says which
    /// server has no Installation yet, and has the name typed.
    #[test]
    fn a_first_deploy_makes_the_installation_and_its_files() {
        let bench = scaffolded();
        bench.deploys(true);
        // Nobody is asked: nothing is made, and the way on is named.
        let script = ["deploy", "--publish", "--with-edits", "--yes"];
        let stderr = bench.refused(&script);
        assert!(
            stderr.contains("Error [installation_not_selected]: "),
            "{stderr}"
        );
        assert!(stderr.contains("vsd installation create NAME"), "{stderr}");
        let stderr = bench.refused(&[&script[..], &["-i", "production"]].concat());
        assert!(!stderr.contains("release publish"), "{stderr}");
        let (code, shown) = on_terminal(&bench, &["deploy"], "");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("nothing was changed"), "{shown}");
        let (stdout, _) = bench.ok(&["release", "list"]);
        assert!(!stdout.contains("1.0.0"), "{stdout}");

        let (code, shown) = on_terminal(&bench, &["deploy"], "production\n8080\ny");
        assert_eq!(code, Some(0), "{shown}");
        for part in [
            "example-service has no Installation on box/main yet",
            "✓ release publish  Release 1 (1.0.0) ",
            "Port app.http ",
            "✓ installation create",
            "settings.json starts from its example\n",
            "  settings.json  from the example, not edited\n",
            "production runs Revision #1 · Release 1 (1.0.0)",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("8080"), "{shown}");
        // The next one is a deploy like any other.
        let (code, shown) = on_terminal(&bench, &["deploy"], "y");
        assert_eq!(code, Some(0), "{shown}");
        assert!(!shown.contains("has no Installation"), "{shown}");
    }

    /// Ctrl-C at the port of the first one leaves only the Release.
    #[test]
    fn a_first_deploy_ends_at_a_question() {
        let bench = scaffolded();
        let deploy = ["deploy", "-i", "production"];
        let talk = [
            ("Create production there?", "y\n"),
            ("Port app.http", "\x03"),
        ];
        let (code, shown) = talked(&bench, &deploy, &talk);
        assert_eq!(code, Some(130), "{shown}");
        assert!(shown.contains("deploy stopped: interrupted"), "{shown}");
        assert!(bench.ok(&["release", "list"]).0.contains("1.0.0"));
        let (stdout, _) = bench.ok(&["installation", "list"]);
        assert!(!stdout.contains("production"), "{stdout}");
        // An answer that cannot be read ends it the same way.
        write_example(&bench, "{ \"other\": true }\n");
        let talk: [(&str, &[u8]); 2] = [
            ("Create production there?", b"y\n"),
            ("Port app.http", b"\xff\n"),
        ];
        let (code, shown) = talked(&bench, &deploy, &talk);
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("deploy stopped: "), "{shown}");
        assert!(shown.contains("✓ release publish  Release 2"), "{shown}");
    }

    /// What cannot be read is found before anything is made, and a "no" after
    /// that does not say that nothing was.
    #[test]
    fn a_first_prepare_says_what_it_leaves() {
        let bench = scaffolded();
        bench.deploys(true);
        let missing = ["prepare", "-i", "web", "--settings", "none.toml"];
        let (code, shown) = on_terminal(&bench, &missing, "y");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("none.toml does not exist"), "{shown}");
        assert!(!bench.ok(&["release", "list"]).0.contains("1.0.0"));
        let talk = [
            ("Create web there?", "y\n"),
            ("Port app.http", "\n"),
            ("Continue? [y/N]", "n\n"),
        ];
        let (code, shown) = talked(&bench, &["prepare", "-i", "web"], &talk);
        assert_eq!(code, Some(1), "{shown}");
        for part in ["✓ installation create", "prepare stopped: ", "stays"] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("nothing was changed"), "{shown}");
        assert!(bench.ok(&["installation", "list"]).0.contains("web"));
    }

    /// The settings file of a first deploy is read once: a pipe has it once.
    #[test]
    fn a_first_deploy_reads_its_settings_file_once() {
        let bench = scaffolded();
        bench.deploys(true);
        let pipe = bench.root().join("once.toml");
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let path = pipe.to_str().unwrap().to_owned();
        let writer = std::thread::spawn(move || {
            std::fs::write(&pipe, "[ports.app]\nhttp = 18080\n").unwrap();
            std::fs::remove_file(&pipe).unwrap();
        });
        let talk = [("Create web there?", "y\n"), ("Continue? [y/N]", "n\n")];
        let args = ["prepare", "-i", "web", "--settings", &path];
        let (code, shown) = talked(&bench, &args, &talk);
        writer.join().unwrap();
        assert_eq!(code, Some(1), "{shown}");
        assert!(!shown.contains("does not exist"), "{shown}");
        assert!(shown.contains("prepare stopped: "), "{shown}");
    }

    /// A server that does not answer is not a question of which Installation.
    #[test]
    fn a_first_deploy_names_a_connection_that_failed() {
        let bench = scaffolded();
        unreachable(&bench);
        let (code, shown) = on_terminal(&bench, &["deploy"], "");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("cannot reach the server on "), "{shown}");
        assert!(!shown.contains("installation_not_selected"), "{shown}");
    }

    /// `config apply` says of a new file that it is still the example, too.
    #[test]
    fn an_applied_example_is_named() {
        let bench = scaffolded();
        first_revision(&bench);
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let example = "example = \"config/settings.json.example\"\n";
        assert!(text.contains(example), "{text}");
        let more = format!("{example}\n[configs.\"more.json\"]\nrequired = false\n{example}");
        let mount = "configs = { \"settings.json\"";
        let both = "configs = { \"more.json\" = \"/config/more.json\", \"settings.json\"";
        let text = text.replacen(example, &more, 1).replacen(mount, both, 1);
        std::fs::write(&manifest, text).unwrap();
        bench.ok(&["deploy", "--publish", "--with-edits", "--yes"]);
        bench.ok(&["config", "pull", "--example", "more.json"]);
        let (_, stderr) = bench.ok(&["config", "apply", "--yes"]);
        assert!(
            stderr.contains("more.json  none       new, from the example, not edited"),
            "{stderr}"
        );
    }

    /// A mistyped name is no new Installation once there is one.
    #[test]
    fn a_mistyped_installation_is_told_the_ones_there_are() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["installation", "create", "staging"]);
        for command in ["deploy", "status"] {
            let (code, shown) = on_terminal(&bench, &[command, "-i", "stagin"], "");
            assert_eq!(code, Some(1), "{shown}");
            assert!(
                shown.contains("Installation stagin not found; the Project has staging, web"),
                "{shown}"
            );
            assert!(!shown.contains("installation create"), "{shown}");
        }
        // One that is not chosen is not made either.
        std::fs::remove_file(bench.app().join(".vsd/context.toml")).unwrap();
        bench.ok(&["context", "use", "box/main"]);
        let (code, shown) = on_terminal(&bench, &["deploy"], "");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("box/main has staging, web"), "{shown}");
    }

    /// D70: an example value nobody wrote over stops the first deploy with the
    /// file, before a later one builds anything; a file that is installed is
    /// only spoken of.
    #[test]
    fn an_example_value_is_not_deployed_unseen() {
        let bench = scaffolded();
        bench.deploys(true);
        write_example(&bench, "{\"password\": \"CHANGEME\"}\n");
        let (code, shown) = on_terminal(&bench, &["deploy", "-i", "web"], "y\n");
        assert_eq!(code, Some(1), "{shown}");
        for part in [
            "Create web there?",
            "✓ release publish",
            "✓ installation create",
            "deploy stopped: ",
            "settings.json still has the example value CHANGEME in line 1",
            "vsd config edit settings.json",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        // What was agreed to stays: the Installation and the file here.
        assert_eq!(settings_here(&bench), "{\"password\": \"CHANGEME\"}\n");
        assert_eq!(bench.revisions(), [""; 0]);
        edit_code(&bench, "# 2");
        let script = ["deploy", "--publish", "--with-edits", "--yes"];
        let stderr = bench.refused(&script);
        assert!(stderr.contains("Error [example_value]: "), "{stderr}");
        assert!(!stderr.contains("release publish"), "{stderr}");
        let (_, stderr) = bench.ok(&[&script[..], &["--allow-changeme"]].concat());
        assert!(
            stderr.contains("settings.json  from the example, not edited"),
            "{stderr}"
        );
        edit_code(&bench, "# 3");
        let (_, stderr) = bench.ok(&script);
        assert!(
            stderr.contains("vsd: settings.json, which is installed, has CHANGEME in line 1"),
            "{stderr}"
        );
        write_settings(&bench, "{\"password\": \"CHANGEME\", \"a\": 1}\n");
        let stderr = bench.refused(&["config", "apply", "--yes"]);
        assert!(stderr.contains("Error [example_value]: "), "{stderr}");
        bench.ok(&["config", "apply", "--yes", "--allow-changeme"]);
    }

    /// D68: a rollback went back from the code that is still in the directory.
    /// A person reads it in the table; a script has to say it means it.
    #[test]
    fn code_a_rollback_left_does_not_return_unseen() {
        let bench = scaffolded();
        second_version(&bench);
        bench.ok(&["rollback", "--yes"]);
        let before = bench.revisions();
        let deploy = ["deploy", "--publish", "--yes"];
        let stderr = bench.refused(&deploy);
        assert!(stderr.contains("--allow-rolled-back"), "{stderr}");
        assert_eq!(bench.revisions(), before);
        let (code, shown) = on_terminal(&bench, &["deploy"], "n");
        assert_eq!(code, Some(1), "{shown}");
        let warning = "! A rollback went back from this code";
        assert!(shown.contains(warning), "{shown}");
        // A "no" does not forget the rollback.
        let stderr = bench.refused(&deploy);
        assert!(stderr.contains("--allow-rolled-back"), "{stderr}");
        let (code, shown) = on_terminal(&bench, &["deploy"], "y");
        assert_eq!(code, Some(0), "{shown}");
        // Going there on purpose ends it.
        bench.ok(&["rollback", "1", "--yes"]);
        bench.ok(&[&deploy[..], &["--allow-rolled-back"]].concat());
    }

    /// Replace the text of the one config, as an editor does.
    fn write_settings(bench: &Bench, text: &str) {
        std::fs::write(bench.settings(), text).unwrap();
    }

    fn settings_here(bench: &Bench) -> String {
        std::fs::read_to_string(bench.settings()).unwrap()
    }

    /// D60, D67: after a rollback a person changes a setting and nothing
    /// else. The files here follow what runs, and so does the code.
    #[test]
    fn a_setting_can_be_changed_after_a_rollback() {
        let bench = scaffolded();
        second_version(&bench);
        write_settings(&bench, "{\"token\": \"second\"}\n");
        let (_, stderr) = bench.ok(&["config", "apply", "--yes"]);
        assert!(stderr.contains("Revision #2 → #3"), "{stderr}");
        let (_, stderr) = bench.ok(&["rollback", "1", "--yes"]);
        assert!(
            stderr.contains("Updated here to what web has installed: settings.json\n"),
            "{stderr}"
        );
        write_settings(&bench, "{\"token\": \"another\"}\n");
        let (stdout, stderr) = bench.ok(&["config", "apply", "--yes"]);
        assert!(stderr.contains("Revision #4 → #5"), "{stderr}");
        assert!(
            stdout.starts_with("web runs Revision #5 · Release 1 (1.0.0)"),
            "{stdout}"
        );
    }

    /// An edit nobody sent outlives a rollback, is named, and goes with the
    /// code that runs.
    #[test]
    fn an_edit_from_before_a_rollback_is_kept_and_can_be_applied() {
        let bench = scaffolded();
        second_version(&bench);
        let edited = "{\"token\": \"another\"}\n";
        write_settings(&bench, edited);
        let (_, stderr) = bench.ok(&["rollback", "--yes"]);
        assert!(
            stderr.contains("Edited here and not installed: settings.json; `vsd config apply -i "),
            "{stderr}"
        );
        assert_eq!(settings_here(&bench), edited);
        let (stdout, _) = bench.ok(&["config", "apply", "--yes"]);
        assert!(
            stdout.starts_with("web runs Revision #4 · Release 1 (1.0.0)"),
            "{stdout}"
        );
    }

    /// A rollback to other files makes an edit from before a conflict, which
    /// `config apply` does not send.
    #[test]
    fn an_edit_of_a_file_a_rollback_changed_is_named_as_a_conflict() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        write_settings(&bench, "{\"token\": \"second\"}\n");
        bench.ok(&["config", "apply", "--yes"]);
        write_settings(&bench, "{\"token\": \"mine\"}\n");
        let (_, stderr) = bench.ok(&["rollback", "--yes"]);
        assert!(
            stderr.contains(
                "Edited here, and changed on the server since: settings.json; \
                 `vsd config pull settings.json -i "
            ),
            "{stderr}"
        );
        assert!(!stderr.contains("vsd config apply"), "{stderr}");
    }

    /// A config only another Release has: its example comes with a pull, and
    /// is edited like any other file.
    #[test]
    fn a_config_of_another_release_can_be_edited_after_a_pull() {
        let bench = scaffolded();
        first_revision(&bench);
        let manifest = bench.app().join("deploy/project.toml");
        let old = std::fs::read_to_string(&manifest).unwrap();
        let more = "\n[configs.\"extra.json\"]\nexample = \"config/settings.json.example\"\nrequired = false\n";
        std::fs::write(&manifest, format!("{old}{more}")).unwrap();
        bench.ok(&["release", "publish"]);
        std::fs::write(&manifest, old).unwrap();
        let edit = ["config", "edit", "extra.json"];
        assert!(
            bench
                .refused(&edit)
                .contains("there is no config extra.json")
        );
        let pull = [
            "config",
            "pull",
            "extra.json",
            "--example",
            "--release",
            "2",
        ];
        bench.ok(&pull);
        let (stdout, stderr) = bench.ok_with(&edit, &[("EDITOR", "true")]);
        assert!(stdout.contains("extra.json"), "{stdout}");
        assert!(!stderr.contains("starts from"), "{stderr}");
    }

    /// `config apply` sends the files edited here, with the table and the
    /// question; a "no" leaves the edit here and nothing on the server.
    #[test]
    fn config_apply_sends_the_edits_of_a_person_who_agrees() {
        let bench = scaffolded();
        first_revision(&bench);
        write_settings(&bench, "{\"token\": \"new\"}\n");
        let stderr = bench.refused(&["config", "apply", "--yes"]);
        assert!(stderr.contains("Error [invalid_input]: "), "{stderr}");
        assert!(
            stderr.contains("nothing is deployed to web yet; `vsd deploy "),
            "{stderr}"
        );
        bench.ok(&["deploy", "--publish", "--with-edits", "--yes"]);
        let (stdout, _) = bench.ok(&["config", "apply"]);
        assert_eq!(
            stdout,
            "Nothing to apply: no config file here has an edit\n"
        );
        assert_eq!(bench.ok(&["config", "apply", "-q"]).0, "");
        let edited = "{\"token\": \"newer\"}\n";
        write_settings(&bench, edited);
        let before = bench.revisions();
        // A whole address asks too: it does not say what is in the file.
        let whole = ["config", "apply", "-t", "box/main", "-i", "web"];
        let stderr = bench.refused(&whole);
        assert!(stderr.contains("Error [not_confirmed]"), "{stderr}");
        let (code, shown) = on_terminal(&bench, &whole, "n");
        assert_eq!(code, Some(1), "{shown}");
        assert!(
            shown.contains("Takes the files edited here: settings.json"),
            "{shown}"
        );
        assert!(
            shown.contains("the Revision this command made is removed again"),
            "{shown}"
        );
        assert_eq!(bench.revisions(), before);
        assert_eq!(settings_here(&bench), edited);
        let (code, shown) = on_terminal(&bench, &whole, "y");
        assert_eq!(code, Some(0), "{shown}");
        let (stdout, _) = bench.ok(&["operation", "list"]);
        let row = stdout.lines().nth(1).unwrap();
        assert!(row.contains("  config apply  "), "{stdout}");
        // Prepared only: nothing runs differently until the promote.
        write_settings(&bench, "{}\n");
        let (_, stderr) = bench.ok(&["config", "apply", "--no-deploy", "--yes"]);
        assert!(stderr.contains("Nothing runs differently yet. Next: vsd check "));
        assert!(stderr.contains(", then vsd promote "), "{stderr}");
        bench.ok(&["check"]);
        // The Plan that waits may be another one than the script thinks of.
        let stderr = bench.refused(&["promote", "--yes"]);
        assert!(stderr.starts_with("promote of "), "{stderr}");
        assert!(stderr.contains("Error [plan_not_named]: "), "{stderr}");
        bench.ok(&["promote", "--plan", &waiting_plan(&bench), "--yes"]);
        let (stdout, _) = bench.ok(&["status"]);
        has_rows(&stdout, &["  local files  no edits"]);
    }

    /// Where nobody is asked, a command does not guess whether edits go
    /// along: it names them and both ways on.
    #[test]
    fn a_script_says_whether_edits_go_along() {
        let bench = scaffolded();
        second_version(&bench);
        write_settings(&bench, "{\"token\": \"new\"}\n");
        for command in ["deploy", "prepare"] {
            let stderr = bench.refused(&[command, "--release", "2", "--yes"]);
            assert!(
                stderr.contains(
                    "Error [unpushed_changes]: settings.json was edited here and not on web on "
                ) || stderr.contains("Error [unpushed_changes]: settings.json was edited here"),
                "{stderr}"
            );
            for way in ["--with-edits", "--allow-unpushed"] {
                assert!(stderr.contains(way), "{stderr}");
            }
        }
        let alone = ["deploy", "--publish", "--port", "app.http=4001", "--yes"];
        let (_, stderr) = bench.ok(&[&alone[..], &["--allow-unpushed"]].concat());
        assert!(!stderr.contains("settings.json"), "{stderr}");
        assert_eq!(settings_here(&bench), "{\"token\": \"new\"}\n");
        // Files and ports go in one Revision.
        let alone = ["deploy", "--publish", "--port", "app.http=4002", "--yes"];
        let (_, stderr) = bench.ok(&[&alone[..], &["--with-edits"]].concat());
        assert!(stderr.contains("Port app.http"), "{stderr}");
        assert!(stderr.contains("settings.json"), "{stderr}");
    }

    /// Files somebody else installed come here by themselves; a file changed
    /// at both ends is nobody's to overwrite.
    #[test]
    fn a_file_changed_at_both_ends_stops_until_a_person_looked() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        // Another person's working copy, with its own files.
        let mine = bench.app().join(".vsd/config/box/main");
        let kept = bench.root().join("kept");
        let theirs = |text: &str| {
            let copy = |from: &Path, to: &Path| {
                std::fs::create_dir_all(to.join("web")).unwrap();
                for name in ["web.toml", "web/settings.json"] {
                    std::fs::copy(from.join(name), to.join(name)).unwrap();
                }
            };
            copy(&mine, &kept);
            bench.ok(&["config", "pull", "--discard-local"]);
            write_settings(&bench, text);
            bench.ok(&["config", "apply", "--yes"]);
            copy(&kept, &mine);
        };
        theirs("{\"theirs\": 1}\n");
        let editor = [("EDITOR", "true")];
        let (_, stderr) = bench.ok_with(&["config", "edit"], &editor);
        assert_eq!(
            stderr,
            "Updated here to what web has installed: settings.json\n"
        );
        assert_eq!(settings_here(&bench), "{\"theirs\": 1}\n");

        write_settings(&bench, "{\"mine\": 1}\n");
        theirs("{\"theirs\": 2}\n");
        let (stdout, _) = bench.ok(&["status"]);
        assert!(
            stdout.contains("settings.json, edited here and changed on the server since"),
            "{stdout}"
        );
        let deploy = ["deploy", "--publish", "--with-edits", "--yes"];
        for command in [&["config", "apply", "--yes"][..], &deploy] {
            let stderr = bench.refused(command);
            assert!(stderr.contains("Error [changed_on_server]: "), "{stderr}");
            assert!(
                stderr.contains("vsd config pull settings.json "),
                "{stderr}"
            );
        }
        let stderr = bench.refused(&["config", "pull", "settings.json"]);
        assert!(stderr.contains("--discard-local"), "{stderr}");
        // On a terminal the pull asks, and what was here is kept.
        let pull = ["config", "pull", "settings.json"];
        let (code, shown) = on_terminal(&bench, &pull, "y");
        assert_eq!(code, Some(0), "{shown}");
        assert_eq!(settings_here(&bench), "{\"theirs\": 2}\n");
        let before = mine.join("web.before/settings.json");
        let before = std::fs::read_to_string(before).unwrap();
        assert_eq!(before, "{\"mine\": 1}\n");
    }

    /// The commands vsd 0.9 had say what to type now, whatever options they
    /// were given.
    #[test]
    fn the_old_names_say_the_new_ones() {
        let bench = scaffolded();
        for (old, new) in [
            (&["config", "init", "--release", "2"][..], "vsd config edit"),
            (
                &["config", "push", "-i", "web", "--allow-stale", "--yes"],
                "vsd config apply",
            ),
            (&["config", "edit", "--push"], "--apply"),
            (
                &["revision", "copy", "4", "--yes"],
                "vsd prepare --revision N",
            ),
        ] {
            let stderr = bench.refused(old);
            assert!(stderr.contains(new), "{stderr}");
        }
    }

    /// One version waits at a time: a second says which one goes before it
    /// makes anything, and `prepare --drop` leaves none.
    #[test]
    fn a_prepared_version_is_named_before_it_goes_and_can_be_dropped() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let stderr = bench.refused(&["prepare", "--drop", "--yes", "-t", "box/main", "-i", "web"]);
        assert!(stderr.contains("Error ["), "{stderr}");
        another_version(&bench);
        // An earlier version is prepared as a copy, so its number is new.
        let (stdout, stderr) = bench.ok(&["prepare", "--revision", "1"]);
        assert!(stdout.contains("Revision #3"), "{stdout}");
        assert!(!stderr.contains("This replaces"), "{stderr}");
        let (_, stderr) = bench.ok(&["prepare", "--revision", "1"]);
        let said = stderr.lines().next().unwrap();
        assert!(
            said.starts_with(
                "This replaces the prepared version: Release 1 (1.0.0) · Revision #3, "
            ) && said.ends_with(", not checked"),
            "{stderr}"
        );
        // Any command that prepares another one says it.
        write_settings(&bench, "{\"third\": true}\n");
        let (_, stderr) = bench.ok(&["config", "apply", "--no-deploy", "--yes"]);
        assert!(
            stderr.contains("This replaces the prepared version: "),
            "{stderr}"
        );
        let whole = ["prepare", "--drop", "-t", "box/main", "-i", "web"];
        let (_, stderr) = bench.ok(&[&whole[..], &["--yes"]].concat());
        assert!(stderr.contains("prepare --drop of "), "{stderr}");
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(
            !list.contains("prepared") && !list.contains("\n#5 "),
            "{list}"
        );
        let (status, _) = bench.ok(&["status"]);
        assert!(!status.contains("prepared"), "{status}");
        // The number stays given.
        let (stdout, _) = bench.ok(&["prepare", "--revision", "1"]);
        assert!(stdout.contains("Revision #6"), "{stdout}");
        // The installed one is prepared itself, and takes the place too.
        let (stdout, stderr) = bench.ok(&["prepare", "--revision", "2"]);
        assert!(stdout.contains("Revision #2"), "{stdout}");
        assert!(
            stderr.contains("This replaces the prepared version: "),
            "{stderr}"
        );
        let (code, _, stderr) = outcome(&bench, &["prepare", "--drop", "--publish"]);
        assert_eq!(code, Some(2), "{stderr}");
    }

    /// A change of a port does not mean to start what a person stopped.
    #[test]
    fn a_stopped_installation_is_not_started_by_a_change() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        bench.ok(&["stop", "--yes"]);
        let set = ["installation", "set", "--port", "app.http=4001", "--yes"];
        let stderr = bench.refused(&set);
        assert!(stderr.contains("Error [stopped]: "), "{stderr}");
        for way in ["--no-deploy", "vsd start "] {
            assert!(stderr.contains(way), "{stderr}");
        }
        assert_eq!(bench.revisions(), ["#1"]);
        let (_, stderr) = bench.ok(&[&set[..], &["--no-deploy"]].concat());
        assert!(stderr.contains("Next: vsd check"), "{stderr}");
        let (stdout, _) = bench.ok(&["status"]);
        assert!(stdout.contains("stopped"), "{stdout}");
    }

    /// The Project with one more network, which the server knows as `proxy`.
    fn with_a_network(bench: &Bench) {
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let port = "ports = { http = 8080 }\n";
        assert!(text.contains(port), "{text}");
        let text = text.replace(port, &format!("{port}networks = {{ edge = [\"shop\"] }}\n"));
        std::fs::write(&manifest, text).unwrap();
        support::deploy_with(&bench.root().join("server"), support::CheckMode::Pass);
        bench.ok(&["release", "publish"]);
        bench.ok(&["network", "create", "proxy"]);
    }

    /// The examples as the files of the first version, which is prepared.
    fn configs(bench: &Bench) {
        bench.ok(&["config", "pull", "--example"]);
        bench.ok(&["prepare", "--publish", "--with-edits", "--yes"]);
    }

    /// The installation config from its creation on: the file of the Project
    /// gives the first values, `set` and `edit` change them at the server,
    /// and the file is not read again unless a command names it.
    #[test]
    fn the_installation_config_lives_at_the_server() {
        let bench = scaffolded();
        with_a_network(&bench);
        let stderr = bench.refused(&["installation", "create", "web", "--yes"]);
        assert!(stderr.contains("--network edge="), "{stderr}");
        let file = bench.app().join("deploy/installations/web.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "# ours\n[networks]\nedge = \"proxy\" # the tunnel\n\n[ports.app]\nhttp = 3456\n",
        )
        .unwrap();
        let (_, stderr) = bench.ok(&["installation", "create", "web"]);
        for part in [
            "Values from ",
            "port app.http: 127.0.0.1:3456",
            "network edge: proxy",
        ] {
            assert!(stderr.contains(part), "{stderr}");
        }
        configs(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("port app.http: 127.0.0.1:3456"), "{shown}");

        let (_, stderr) = bench.ok(&["installation", "set", "--port", "app.http=3457", "--yes"]);
        for part in [
            "installation set of box/main/example-service/web (context)",
            "Port app.http  127.0.0.1:3456  127.0.0.1:3457",
            "Change of box/main/example-service/web: Revision #1 → #2",
        ] {
            assert!(stderr.contains(part), "{part:?} in {stderr}");
        }
        let (_, stderr) = bench.ok(&["deploy", "--publish", "--yes"]);
        assert!(
            stderr.contains("the server has other values") && stderr.contains("(port app.http)"),
            "{stderr}"
        );
        let (stdout, _) = bench.ok(&["installation", "export"]);
        assert!(stdout.starts_with("Wrote "), "{stdout}");
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "# ours\n[networks]\nedge = \"proxy\" # the tunnel\n\n[ports.app]\nhttp = 3457\n"
        );
        let (stdout, _) = bench.ok(&["installation", "export"]);
        assert!(stdout.ends_with("is up to date\n"), "{stdout}");
    }

    /// `edit` opens the server's values; what the text no longer has stays.
    #[test]
    fn an_edit_of_the_installation_config_deploys_what_changed() {
        let bench = scaffolded();
        with_a_network(&bench);
        let create = ["installation", "create", "web", "--port", "app.http=3456"];
        bench.ok(&[&create[..], &["--network", "edge=proxy"]].concat());
        configs(&bench);
        // Nothing runs: the change waits for the first deploy.
        let edit = |script: &str, args: &[&str]| {
            let editor = bench.root().join("bin/change");
            std::fs::write(&editor, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
            let editor = [("EDITOR", editor.to_str().unwrap())];
            let command = [&["installation", "edit", "--yes"], args].concat();
            bench.ok_with(&command, &editor)
        };
        let (_, stderr) = edit("sed -i s/3456/3457/ \"$1\"", &[]);
        assert!(
            stderr
                .contains("Nothing is deployed yet: `vsd deploy -i box/main/example-service/web`"),
            "{stderr}"
        );
        bench.ok(&["deploy", "--publish", "--yes"]);
        let (stdout, _) = edit("true", &[]);
        assert_eq!(stdout, "Nothing changed\n");
        let (stdout, stderr) = edit("sed -i /http/d \"$1\"", &[]);
        assert_eq!(stdout, "Nothing changed\n");
        assert!(stderr.contains("stays 127.0.0.1:3457"), "{stderr}");
        let (_, stderr) = edit("sed -i s/3457/3458/ \"$1\"", &[]);
        assert!(
            stderr.contains("Change of box/main/example-service/web: Revision #2 → #3"),
            "{stderr}"
        );
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("port app.http: 127.0.0.1:3458"), "{shown}");
    }

    /// Somebody else changes the port while the editor is open: theirs stays.
    #[test]
    fn an_edit_does_not_undo_what_somebody_else_changed_meanwhile() {
        let bench = scaffolded();
        with_a_network(&bench);
        let create = ["installation", "create", "web", "--port", "app.http=3456"];
        bench.ok(&[&create[..], &["--network", "edge=proxy"]].concat());
        let editor = bench.root().join("bin/change");
        let script = format!(
            "#!/bin/sh\n{} installation set --port app.http=4000 --yes || exit 1\n\
             sed -i s/3456/3457/ \"$1\"\n",
            env!("CARGO_BIN_EXE_vsd")
        );
        std::fs::write(&editor, script).unwrap();
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
        let editor = [("EDITOR", editor.to_str().unwrap())];
        let output = bench.run(&["-C", "app", "installation", "edit", "--yes"], &editor);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(
            stderr.contains("port app.http was changed meanwhile and is 127.0.0.1:4000 now"),
            "{stderr}"
        );
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("port app.http: 127.0.0.1:4000"), "{shown}");
    }

    /// One command for a pipeline: a Release and the file of the Installation.
    /// What somebody changed on the server since is not overwritten.
    #[test]
    fn a_deploy_takes_a_release_and_a_settings_file() {
        let bench = scaffolded();
        with_a_network(&bench);
        let file = bench.app().join("deploy/installations/web.toml");
        let write = |port: u16| {
            let text = format!("[networks]\nedge = \"proxy\"\n\n[ports.app]\nhttp = {port}\n");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
        };
        write(3456);
        bench.ok(&["installation", "create", "web"]);
        configs(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        bench.ok(&["release", "publish"]);
        write(3457);
        let path = file.to_str().unwrap();
        let send = ["deploy", "--release", "2", "--settings", path, "--yes"];
        let (_, stderr) = bench.ok(&send);
        assert!(stderr.contains("Revision #1 → #2"), "{stderr}");
        let (_, stderr) = bench.ok(&["installation", "set", "--port", "app.http=4000", "--yes"]);
        assert!(
            stderr.contains("web.toml still says otherwise (port app.http)"),
            "{stderr}"
        );
        // The same file again brings nothing new and takes nothing away.
        let (_, stderr) = bench.ok(&send);
        assert!(
            stderr.contains("port app.http stays as the server has it"),
            "{stderr}"
        );
        // Also with an edited file, which the command compares by itself.
        write_settings(&bench, "{\"token\": \"with the file\"}\n");
        let (_, stderr) = bench.ok(&[&send[..], &["--with-edits"]].concat());
        assert!(
            stderr.contains("since the file brought 127.0.0.1:3457."),
            "{stderr}"
        );
        write(3458);
        let stderr = bench.refused(&send);
        assert!(
            stderr.contains("app.http") && stderr.contains("--overwrite"),
            "{stderr}"
        );
        bench.ok(&[&send[..], &["--overwrite"]].concat());
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("port app.http: 127.0.0.1:3458"), "{shown}");
    }

    /// Once every Revision is removed, a deploy makes one again, also where
    /// it only names a settings file.
    #[test]
    fn a_deploy_after_the_last_revision_was_removed_makes_one() {
        let bench = scaffolded();
        // A Revision made from nothing has no configs: none may be required.
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let example = "example = \"config/settings.json.example\"\n";
        assert!(text.contains(example), "{text}");
        let text = text.replace(example, &format!("{example}required = false\n"));
        std::fs::write(&manifest, text).unwrap();
        first_revision(&bench);
        let file = bench.root().join("web.toml");
        std::fs::write(&file, "[ports.app]\nhttp = 3457\n").unwrap();
        support::deploy_with(&bench.root().join("server"), support::CheckMode::Pass);
        let scope = [("VSD_TARGET", "box/main"), ("VSD_INSTALLATION", "web")];
        bench.ok_with(&["revision", "rm", "1", "--yes"], &scope);
        // The config went with the Revision; only this directory has it now.
        let unpushed = "settings.json was edited here";
        let release = ["deploy", "--release", "1", "--yes"];
        for deploy in [&["deploy", "--publish", "--yes"][..], &release] {
            let stderr = bench.refused(deploy);
            assert!(stderr.contains(unpushed), "{stderr}");
        }
        // Declined, its Revision is removed again: there is none after it.
        let path = file.to_str().unwrap();
        let send = ["deploy", "--settings", path, "--allow-unpushed"];
        let (code, shown) = on_terminal(&bench, &send, "n");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("first start, Revision #2"), "{shown}");
        let (_, shown) = bench.ok(&["deploy", "--publish", "--yes", "--allow-unpushed"]);
        assert!(shown.contains("first start, Revision #3"), "{shown}");
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("port app.http: 127.0.0.1:3457"), "{shown}");
        // It was made without the config here, which is still an edit.
        let stderr = bench.refused(&["deploy", "--publish", "--yes"]);
        assert!(stderr.contains(unpushed), "{stderr}");
        bench.ok(&["config", "apply", "--yes"]);
    }

    /// What the current context is about.
    fn installation_of_context(bench: &Bench) -> String {
        let (shown, _) = bench.ok(&["context"]);
        let line = shown.lines().find(|line| line.contains("installation"));
        let name = line.and_then(|line| line.split_whitespace().last());
        name.unwrap_or_default().to_owned()
    }

    /// A command that is refused before its Prepare leaves nothing: the context
    /// stays where the person works. One the host refuses at its Check waits as
    /// the prepared version, and the next one takes its place.
    #[test]
    fn a_refused_change_leaves_nothing_behind() {
        let bench = scaffolded();
        with_a_network(&bench);
        let create = |name, port, network| {
            bench.ok(&[
                "installation",
                "create",
                name,
                "--port",
                port,
                "--network",
                network,
                "--yes",
            ]);
            bench.ok(&["config", "pull", "--example"]);
            bench.ok(&["deploy", "--publish", "--with-edits", "--yes"]);
        };
        create("web", "app.http=3456", "edge=proxy");
        create("staging", "app.http=3457", "edge=false");
        let newest_of_web = || {
            let (list, _) = bench.ok(&["revision", "list", "-i", "web"]);
            let first = list.lines().nth(1);
            let number = first.and_then(|line| line.split_whitespace().next());
            number.unwrap_or_default().to_owned()
        };
        let set = |port| ["installation", "set", "web", "--port", port, "--yes"];
        let stderr = bench.refused(&set("app.http=3457"));
        assert!(stderr.contains("already published"), "{stderr}");
        assert_eq!(installation_of_context(&bench), "staging");
        assert_eq!(newest_of_web(), "#1");
        // The host is asked before the question: no table for what cannot be.
        let stderr = bench.refused(&set("app.http=6666"));
        assert!(stderr.contains("6666 is in use"), "{stderr}");
        assert!(
            stderr.contains("Revision #2 stays prepared, and nothing runs differently"),
            "{stderr}"
        );
        assert!(!stderr.contains("Change of web"), "{stderr}");
        assert_eq!(installation_of_context(&bench), "staging");
        assert_eq!(newest_of_web(), "#2");

        bench.ok(&["release", "publish"]);
        let to = |release| ["deploy", "-i", "web", "--release", release, "--yes"];
        bench.ok(&to("2"));
        bench.ok(&["context", "use", "-i", "staging"]);
        let stderr = bench.refused(&to("1"));
        for line in [
            "Error [refused]: web runs as before: Release 1 is older than Release 2",
            "vsd -C app deploy --release 1 --yes --allow-downgrade -i box/main/example-service/web",
            "✓ revision remove   Revision #4 ",
        ] {
            assert!(stderr.contains(line), "{stderr}");
        }
        assert!(!stderr.contains("Deploy of web"), "{stderr}");
        assert_eq!(installation_of_context(&bench), "staging");
        // A number is not given twice: the change that waited was #2.
        assert_eq!(newest_of_web(), "#3");
        // Said so, it says what it does, and becomes the context.
        let (_, stderr) = bench.ok(&[&to("1")[..], &["--allow-downgrade"]].concat());
        assert!(
            stderr.contains("Older code replaces newer: 2 (1.0.0) → 1 (1.0.0)"),
            "{stderr}"
        );
        assert_eq!(installation_of_context(&bench), "web");
    }

    /// A name the Release does not have stops the command before it changes
    /// anything, and `project check` finds it without a server.
    #[test]
    fn a_mistake_in_a_settings_file_stops_before_anything_changes() {
        let bench = scaffolded();
        with_a_network(&bench);
        let file = bench.app().join("deploy/installations/web.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let write = |port: &str| {
            let text = format!("[networks]\nedge = \"proxy\"\n\n[ports.app]\n{port}\n");
            std::fs::write(&file, text).unwrap();
        };
        let mistake = "the Release does not declare port app.htpp; it has app.http";
        write("htpp = 3456");
        let stderr = bench.refused(&["installation", "create", "web", "--yes"]);
        assert!(stderr.contains(mistake), "{stderr}");
        let stderr = bench.refused(&["project", "check"]);
        assert!(
            stderr.contains(&format!(
                "invalid input: deploy/installations/web.toml: {mistake}"
            )),
            "{stderr}"
        );
        write("http = 3456");
        bench.ok(&["project", "check"]);
        bench.ok(&["installation", "create", "web", "--yes"]);
        configs(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        write("htpp = 3457");
        let path = file.to_str().unwrap();
        let stderr = bench.refused(&["deploy", "--publish", "--settings", path, "--yes"]);
        assert!(stderr.contains(mistake), "{stderr}");
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(!list.contains("#2"), "{list}");
    }

    /// A Release that needs one more network: the push asks which one it is.
    /// A name another Installation has there is asked for, too.
    #[test]
    fn a_new_network_is_asked_for_where_it_is_needed() {
        let bench = scaffolded();
        with_a_network(&bench);
        let create = ["installation", "create", "web", "--port", "app.http=3456"];
        bench.ok(&[&create[..], &["--network", "edge=proxy"]].concat());
        configs(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let answers = "3457\nproxy\nshop-staging";
        let create = ["installation", "create", "staging"];
        let (code, shown) = on_terminal(&bench, &create, answers);
        assert_eq!(code, Some(0), "{shown}");
        assert!(
            shown.contains("On proxy the name shop is Installation web's"),
            "{shown}"
        );

        bench.ok(&["context", "use", "-i", "web"]);
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let text = text.replace("[\"shop\"] }", "[\"shop\"], mail = [\"shop\"] }");
        std::fs::write(&manifest, text).unwrap();
        bench.ok(&["network", "create", "mail"]);
        let stderr = bench.refused(&["installation", "set", "--network", "mail=mail", "--yes"]);
        assert!(stderr.contains("vsd release publish"), "{stderr}");
        bench.ok(&["release", "publish"]);
        // The empty line takes the network of the same name.
        let deploy = ["deploy", "--release", "2", "-t", "box/main", "-i", "web"];
        let (code, shown) = on_terminal(&bench, &deploy, "");
        assert_eq!(code, Some(0), "{shown}");
        assert!(
            shown.contains("Network mail: which network of the server is it?"),
            "{shown}"
        );
        assert!(!shown.contains("Network edge"), "{shown}");
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("network mail: mail"), "{shown}");
    }

    /// `installation create` on a terminal asks for every open value.
    #[test]
    fn a_new_installation_asks_for_its_ports_and_networks() {
        let bench = scaffolded();
        with_a_network(&bench);
        let answers = "3456\nnowhere\nproxy";
        let (code, shown) = on_terminal(&bench, &["installation", "create", "web"], answers);
        assert_eq!(code, Some(0), "{shown}");
        for part in [
            "Port app.http (8080 in the container)",
            "Network edge: which network of the server is it? the server has proxy",
            "no network nowhere",
        ] {
            assert!(shown.contains(part), "{part:?} in {shown}");
        }
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("network edge: proxy"), "{shown}");
    }

    /// What `--dry-run` of a prune answers in JSON, as far as the test reads it.
    #[derive(serde::Deserialize)]
    struct PruneDocument {
        result: PruneResult,
    }
    #[derive(serde::Deserialize)]
    struct PruneResult {
        applied: bool,
        removed: Vec<String>,
        operations: Vec<vsdeploy_protocol::OperationView>,
    }

    fn prune_result(stdout: &str) -> PruneResult {
        serde_json::from_str::<PruneDocument>(stdout)
            .unwrap_or_else(|error| panic!("{error}: {stdout}"))
            .result
    }

    /// A preview says it applied nothing also when nothing would be removed;
    /// a prune that runs and finds nothing applied it, without operations.
    #[test]
    fn an_empty_prune_preview_is_not_applied() {
        let bench = scaffolded();
        first_revision(&bench);
        let previews = [
            &["release", "prune", "--keep", "0", "--dry-run", "-o", "json"][..],
            &[
                "revision",
                "prune",
                "--keep",
                "1",
                "--dry-run",
                "-o",
                "json",
            ][..],
        ];
        for preview in previews {
            let (stdout, _) = bench.ok(preview);
            let result = prune_result(&stdout);
            assert!(!result.applied, "{preview:?}: {stdout}");
            assert!(result.removed.is_empty() && result.operations.is_empty());
        }
        let run = [
            "release", "prune", "--keep", "0", "-t", "box/main", "--yes", "-o", "json",
        ];
        let (stdout, _) = bench.ok(&run);
        let result = prune_result(&stdout);
        assert!(result.applied, "{stdout}");
        assert!(result.removed.is_empty() && result.operations.is_empty());
    }

    #[derive(serde::Deserialize)]
    struct EditDocument {
        result: EditResult,
    }
    #[derive(serde::Deserialize)]
    struct EditResult {
        edited: bool,
        started: Option<String>,
    }

    /// `config edit` says whether the file differs from the installed one,
    /// after the change it applied, not before.
    #[test]
    fn an_edit_that_is_applied_no_longer_differs() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        let editor = bench.root().join("bin/append");
        std::fs::write(&editor, "#!/bin/sh\necho EDITED=$$ >> \"$1\"\n").unwrap();
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
        let editor = [("EDITOR", editor.to_str().unwrap())];
        let read = |stdout: &str| -> EditResult {
            serde_json::from_str::<EditDocument>(stdout)
                .unwrap_or_else(|error| panic!("{error}: {stdout}"))
                .result
        };
        let apply = ["config", "edit", "--apply", "--yes", "-o", "json"];
        let (stdout, _) = bench.ok_with(&apply, &editor);
        assert!(!read(&stdout).edited, "applied: {stdout}");
        assert_eq!(bench.revisions(), ["#2", "#1"]);
        std::fs::remove_file(bench.settings()).unwrap();
        std::fs::remove_file(bench.app().join(".vsd/config/box/main/web.toml")).unwrap();
        let (stdout, _) = bench.ok_with(&["config", "edit", "-o", "json"], &editor);
        let edited = read(&stdout);
        assert!(edited.edited, "edited only: {stdout}");
        assert_eq!(edited.started.as_deref(), Some("Installed"));
        let text = settings_here(&bench);
        assert_eq!(text.matches("EDITED=").count(), 2, "{text}");
    }

    /// The checks of the Project of [`checks_run_one_by_one_in_a_deploy`]:
    /// `config` and `token` pass after a moment; `files` fails as for a
    /// missing private file when the flag file `broken` exists. Each runs
    /// as a command on this host. A TOML literal string keeps the script as
    /// written.
    fn three_checks(flags: &Path) -> String {
        let broken = flags.join("broken");
        let check = |name: &str, script: &str| {
            format!(
                "\n[[checks]]\nname = \"{name}\"\nservice = \"app\"\ncommand = [\"sh\", \"-c\", '''{script}''']\n"
            )
        };
        let files = format!(
            "sleep 0.6; if [ -e \"{}\" ]; then \
             printf '\\033[1mcredential-master\\033[0m: the file is missing or empty.\\n'; \
             echo \"It encrypts the groups' model keys. Create it with:\"; \
             echo \"  openssl rand -base64 32 | tr '+/' '-_' > .vsd/config/box/main/web/credential-master\"; \
             echo 'then run: vsd deploy'; exit 2; fi",
            broken.display()
        );
        [
            check("config", "sleep 0.8; echo 'config: 14 keys, schema 3'"),
            check("files", &files),
            check("token", "sleep 1.2; echo 'token: format ok'"),
        ]
        .concat()
    }

    /// A deploy whose checks run on the server one by one (D40), with the
    /// server core's own process runner and clock: each check gets its
    /// line under the Check step, and a failed one its output after the
    /// error; a Release without checks says so. `VSD_CAPTURE_DIR` keeps
    /// what the terminal showed, plain and on a terminal.
    #[test]
    fn checks_run_one_by_one_in_a_deploy() {
        let bench = scaffolded();
        let flags = bench.root().join("flags");
        std::fs::create_dir_all(&flags).unwrap();
        let manifest_path = bench.app().join("deploy/project.toml");
        let manifest = std::fs::read_to_string(&manifest_path).unwrap();
        let (declared, _) = manifest.split_once("\n[[checks]]").unwrap();
        let declared = declared.to_owned();
        let with_checks = format!("{declared}{}", three_checks(&flags));
        std::fs::write(&manifest_path, with_checks).unwrap();
        first_revision(&bench);
        support::deploy_with(&bench.root().join("server"), support::CheckMode::Run);
        let capture = std::env::var_os("VSD_CAPTURE_DIR").map(PathBuf::from);
        let keep = |name: &str, text: &str| {
            if let Some(dir) = &capture {
                std::fs::create_dir_all(dir).unwrap();
                std::fs::write(dir.join(name), text).unwrap();
            }
        };
        three_pass(&bench, capture.is_some(), &keep);
        std::fs::write(flags.join("broken"), "").unwrap();
        one_fails(&bench, capture.is_some(), &keep);

        // No checks: the stage passes and says so.
        std::fs::remove_file(flags.join("broken")).unwrap();
        std::fs::write(&manifest_path, &declared).unwrap();
        bench.ok(&["release", "publish"]);
        let deploy = ["deploy", "--release", "2", "--yes"];
        let (code, stdout, stderr) = outcome(&bench, &deploy);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        keep(
            "none-plain.txt",
            &format!("$ vsd deploy --release 2 --yes\n{stderr}{stdout}"),
        );
        assert!(
            stderr.contains("  ✓ check             no checks declared · passed\n"),
            "{stderr}"
        );
    }

    /// Pass, pass, pass: a line per check, no output unless `--verbose`.
    fn three_pass(bench: &Bench, terminal: bool, keep: &dyn Fn(&str, &str)) {
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--publish", "--yes"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        keep(
            "passed-plain.txt",
            &format!("$ vsd deploy --yes\n{stderr}{stdout}"),
        );
        // Plain output: each check once as it is known, then the step.
        let lines: Vec<&str> = stderr.lines().collect();
        let at = lines
            .iter()
            .position(|line| *line == "  · check    runs 3 checks")
            .unwrap_or_else(|| panic!("{stderr}"));
        let names = ["├ ✓ config ", "├ ✓ files ", "└ ✓ token "];
        assert!(lines.len() >= at + 5, "{stderr}");
        for (line, name) in lines[at + 1..at + 4].iter().zip(names) {
            assert!(
                line.starts_with(&format!("             {name}")),
                "{stderr}"
            );
        }
        assert!(
            lines[at + 4].starts_with("  ✓ check    3 checks passed "),
            "{stderr}"
        );
        assert!(
            !stderr.contains("14 keys"),
            "passed output only with --verbose"
        );
        let (_, _, verbose) = outcome(bench, &["deploy", "--publish", "--yes", "--verbose"]);
        assert!(
            verbose.contains("  output of config:\n    config: 14 keys, schema 3\n"),
            "{verbose}"
        );
        if terminal {
            let (_, screen) = on_terminal(bench, &["deploy", "--publish", "--yes"], "");
            keep("passed-terminal.typescript", &screen);
        }
    }

    /// Pass, fail: the third does not run; the output follows the error.
    fn one_fails(bench: &Bench, terminal: bool, keep: &dyn Fn(&str, &str)) {
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--publish", "--yes"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        keep(
            "failed-plain.txt",
            &format!("$ vsd deploy --yes\n{stderr}{stdout}"),
        );
        for line in [
            "  ✗ check    files failed · 2 of 3 ran ",
            "             ├ ✗ files  exited with 2 ",
            "             └ ○ token  not run\n",
            "Error [check_failed]: web runs as before: check \"files\" failed (exited with 2)\n\
             \x20 credential-master: the file is missing or empty.\n",
        ] {
            assert!(stderr.contains(line), "{line:?} in {stderr}");
        }
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        keep(
            "failed-check-plain.txt",
            &format!("$ vsd check\n{stderr}{stdout}"),
        );
        assert!(
            stderr.contains("  ✗ files  exited with 2 "),
            "a standalone check lists its checks in the error: {stderr}"
        );
        if terminal {
            let (_, screen) = on_terminal(bench, &["deploy", "--publish", "--yes"], "");
            keep("failed-terminal.typescript", &screen);
            let failed = newest_operation(bench);
            let (stdout, _) = bench.ok(&["operation", "show", &failed]);
            keep(
                "failed-operation-show.txt",
                &format!("$ vsd operation show {failed}\n{stdout}"),
            );
            let (_, stdout, _) = outcome(bench, &["check", "-o", "json"]);
            keep("failed-check.json", &stdout);
        }
    }

    /// Make every later connection fail as `ssh` does when it cannot reach
    /// the host.
    fn unreachable(bench: &Bench) {
        let script = "#!/bin/sh\necho 'ssh: connect to host box port 22: refused' >&2\nexit 255\n";
        std::fs::write(bench.root().join("bin/ssh"), script).unwrap();
    }

    /// `status` and `version` in JSON when the server could not be asked.
    #[derive(serde::Deserialize)]
    struct Unasked {
        result: UnaskedResult,
    }
    #[derive(serde::Deserialize)]
    struct UnaskedResult {
        server: Option<serde::de::IgnoredAny>,
        server_error: UnaskedReason,
        copy: Option<UnaskedCopy>,
    }
    #[derive(serde::Deserialize)]
    struct UnaskedReason {
        code: String,
    }
    #[derive(serde::Deserialize)]
    struct UnaskedCopy {
        #[serde(rename = "Present")]
        present: UnaskedBase,
    }
    #[derive(serde::Deserialize)]
    struct UnaskedBase {
        files: Vec<String>,
        compared: Option<serde::de::IgnoredAny>,
    }

    fn has_rows(stdout: &str, rows: &[&str]) {
        for row in rows {
            assert!(stdout.lines().any(|line| line == *row), "{row}\n{stdout}");
        }
    }

    /// `vsd status` puts what runs, what waits and what was edited here side
    /// by side, at every step of an update.
    #[test]
    fn status_shows_what_runs_and_what_waits() {
        let bench = scaffolded();
        first_revision(&bench);
        let (stdout, _) = bench.ok(&["status"]);
        assert!(
            stdout.starts_with("box/main/example-service/web  not deployed\n"),
            "{stdout}"
        );
        assert!(stdout.contains("local files"), "{stdout}");
        assert!(stdout.contains("  no edits\n"), "{stdout}");
        bench.ok(&["deploy", "--publish", "--yes"]);
        bench.ok(&["release", "publish"]);
        write_settings(&bench, "{\"changed\": true}");
        let (stdout, _) = bench.ok(&["status"]);
        has_rows(
            &stdout,
            &[
                "  not deployed  Release 2 (1.0.0)",
                "  local files   settings.json, edited and not installed",
                "  send them     vsd config apply -i box/main/example-service/web",
            ],
        );
        bench.ok(&["deploy", "--release", "2", "--with-edits", "--yes"]);
        let (stdout, _) = bench.ok(&["status"]);
        has_rows(&stdout, &["  local files  no edits"]);
        status_without_a_server(&bench);
    }

    /// D66, D67: a file edited here goes along with nobody's change, not with
    /// a port and not with a Release of a CI job.
    #[test]
    fn an_edit_goes_along_with_no_change_of_somebody_else() {
        let bench = scaffolded();
        first_revision(&bench);
        bench.ok(&["deploy", "--publish", "--yes"]);
        write_settings(&bench, "{\"changed\": true}");
        let set = ["installation", "set", "--port", "app.http=4001", "--yes"];
        let (_, stderr) = bench.ok(&set);
        assert!(stderr.contains("Revision #1 → #2"), "{stderr}");
        assert!(!stderr.contains("settings.json"), "{stderr}");
        let ci = bench.root().join("ci");
        let state = [("XDG_STATE_HOME", ci.to_str().unwrap())];
        bench.ok_with(&["release", "publish"], &state);
        let whole = "box/main/example-service/web";
        let output = bench.run(&["deploy", "--release", "2", "-i", whole, "--yes"], &state);
        let (_, stderr) = texts(&output);
        assert!(output.status.success(), "{stderr}");
        assert!(stderr.contains("Revision #2 → #3"), "{stderr}");
        assert!(!stderr.contains("settings.json"), "{stderr}");
    }

    /// Without the server the local side is still told, and the exit status
    /// and the error say what is missing; JSON stays one document.
    fn status_without_a_server(bench: &Bench) {
        unreachable(bench);
        let output = bench.run(&["-C", "app", "status"], &[]);
        let (stdout, stderr) = texts(&output);
        assert_eq!(output.status.code(), Some(1));
        assert!(
            stdout.starts_with("web on box/main  unknown: the server did not answer (transport)\n  local files  settings.json\n"),
            "{stdout}"
        );
        assert!(stderr.starts_with("Error [transport]:"), "{stderr}");
        assert!(stderr.contains("  try "), "{stderr}");
        let output = bench.run(&["-C", "app", "status", "--json"], &[]);
        let answer: Unasked = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(1));
        let result = answer.result;
        assert_eq!(result.server_error.code, "transport");
        assert!(result.server.is_none());
        let copy = result.copy.unwrap();
        assert_eq!(copy.present.files, ["settings.json"]);
        assert!(copy.present.compared.is_none());
        // Only the server knows an Installation the context does not name.
        let output = bench.run(&["-C", "app", "status", "-i", "other"], &[]);
        let (stdout, _) = texts(&output);
        assert!(
            stdout.starts_with("other on box/main  unknown: "),
            "{stdout}"
        );
        assert!(stdout.contains("  local files  not looked for"), "{stdout}");
    }

    /// The client's version is an answer of its own: it is printed when the
    /// server's is missing, and a context that cannot be read is named.
    #[test]
    fn version_answers_without_the_server() {
        let bench = scaffolded();
        unreachable(&bench);
        let client = format!("vsd {} (protocol", env!("CARGO_PKG_VERSION"));
        let output = bench.run(&["-C", "app", "version"], &[]);
        let (stdout, stderr) = texts(&output);
        assert_eq!(output.status.code(), Some(1));
        assert!(stdout.starts_with(&client), "{stdout}");
        assert!(stderr.starts_with("Error [transport]:"), "{stderr}");
        let output = bench.run(&["-C", "app", "version", "--json"], &[]);
        let answer: Unasked = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer.result.server_error.code, "transport");
        std::fs::write(bench.app().join(".vsd/context.toml"), "damaged").unwrap();
        let (stdout, stderr) = bench.ok(&["version"]);
        assert!(stdout.starts_with(&client), "{stdout}");
        assert!(stderr.contains(".vsd/context.toml"), "{stderr}");
        let stderr = bench.refused(&["doctor"]);
        assert!(
            stderr.starts_with("vsd: the context is not used:"),
            "{stderr}"
        );
        assert!(stderr.contains("Error [target_not_selected]"), "{stderr}");
    }
    /// Two servers with a Store each, `box` and `lab`; the Project of `app`
    /// runs `web` on `box`, and with `everywhere` also on `lab`.
    fn two_servers(everywhere: bool) -> Bench {
        let bench = scaffolded();
        let root = bench.root();
        let id = support::create_store(&root.join("server-lab"));
        let remotes = root.join("config/vsdeploy/remotes");
        let profile = std::fs::read_to_string(remotes.join("box.toml")).unwrap();
        let own = profile.lines().find(|line| line.starts_with("id = "));
        let profile = profile
            .replace(own.unwrap(), &format!("id = \"{id}\""))
            .replace("example.invalid", "lab.invalid");
        std::fs::write(remotes.join("lab.toml"), profile).unwrap();
        let script = "#!/bin/sh\n\
                      case \"$*\" in\n\
                      *silent.invalid*) exec sleep 60;;\n\
                      *down.invalid*) echo 'ssh: connect: Connection refused' >&2; exit 255;;\n\
                      *lab.invalid*) export VSD_TEST_SERVER_HOME=\"$VSD_TEST_SERVER_HOME-lab\";;\n\
                      esac\n\
                      exec \"$VSD_TEST_SERVER\" --exact tests::server_child --nocapture \
                      3>&1 1>/dev/null\n";
        std::fs::write(root.join("bin/ssh"), script).unwrap();
        for server in ["server", "server-lab"] {
            support::deploy_with(&root.join(server), support::CheckMode::Pass);
        }
        runs_web(&bench);
        if everywhere {
            bench.ok(&["context", "use", "lab/main"]);
            runs_web(&bench);
        }
        bench
    }

    fn runs_web(bench: &Bench) {
        bench.ok(&["release", "publish"]);
        bench.ok(&["installation", "create", "web"]);
        bench.ok(&["config", "pull", "--example"]);
        bench.ok(&["deploy", "--publish", "--with-edits", "--yes"]);
    }

    /// Outside a Project directory: exit code, standard output and error.
    fn outside(bench: &Bench, args: &[&str]) -> (Option<i32>, String, String) {
        let output = bench.run(args, &[]);
        let (stdout, stderr) = texts(&output);
        (output.status.code(), stdout, stderr)
    }

    /// D61: outside a Project directory `vsd status` is the tree of every
    /// server, and a server that does not answer hides no other.
    #[test]
    fn status_is_a_tree_of_every_server() {
        let bench = two_servers(true);
        bench.ok(&["installation", "create", "next", "-t", "lab/main"]);
        let (code, stdout, stderr) = outside(&bench, &["status"]);
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{stdout}");
        // The backend of these tests observes nothing.
        let version = env!("CARGO_PKG_VERSION");
        let tree = format!(
            "\
box  ssh example.invalid · vsd-server {version}
└─ main  podman-quadlet · FREE
   └─ example-service
      └─ web   unknown       1 (1.0.0)    this server does not observe its backend
lab  ssh lab.invalid · vsd-server {version}
└─ main  podman-quadlet · FREE
   └─ example-service
      ├─ next  not deployed  -
      └─ web   unknown       1 (1.0.0)    this server does not observe its backend
"
        );
        assert_eq!(steady(&stdout), tree);
        // The same from the directory with --all; one Store with -t.
        // Names only `status` can have learned.
        std::fs::remove_file(bench.root().join("state/vsdeploy/names.json")).unwrap();
        assert_eq!(completed(&bench, &["logs", ""]), "");
        assert_eq!(steady(&bench.ok(&["status", "--all"]).0), tree);
        let named = completed(&bench, &["logs", ""]);
        assert!(named.contains("lab/main/example-service/web\n"), "{named}");
        let (_, stdout, _) = outside(&bench, &["status", "-t", "box/main"]);
        assert!(
            stdout.ends_with(
                "      └─ web  unknown  1 (1.0.0)    this server does not observe its backend\n"
            ),
            "{stdout}"
        );
        assert!(!stdout.contains("lab"), "{stdout}");
        let (again, _) = bench.ok(&["status", "--all", "-t", "box/main"]);
        assert_eq!(steady(&again), steady(&stdout));
        // A level above the Installation is the tree also in the directory.
        let (stdout, _) = bench.ok(&["status", "--depth", "server"]);
        let lines = format!(
            "box  ssh example.invalid · vsd-server {version} · 1 Installation: 1 unknown\n\
             lab  ssh lab.invalid · vsd-server {version} · 2 Installations: 1 unknown, 1 not deployed\n"
        );
        assert_eq!(stdout, lines);
        assert_eq!(outside(&bench, &["status", "-d1"]).1, lines);
        assert_eq!(outside(&bench, &["status", "-d", "6"]).0, Some(2));
        let output = bench.run(&["status", "example-service/web", "--depth", "store"], &[]);
        assert_eq!(output.status.code(), Some(1));
        some_servers_do_not_answer(&bench);
    }

    /// The free space of this machine is not the test's.
    fn steady(tree: &str) -> String {
        let lines = tree.lines().map(|line| match line.rsplit_once(" · ") {
            Some((before, free)) if free.ends_with("iB free") => format!("{before} · FREE\n"),
            _ => format!("{line}\n"),
        });
        lines.collect()
    }

    #[derive(serde::Deserialize)]
    struct Tree {
        result: Stores,
    }
    #[derive(serde::Deserialize)]
    struct Stores {
        servers: Vec<ServerBranch>,
    }
    #[derive(serde::Deserialize)]
    struct ServerBranch {
        remote: String,
        connection: Option<serde::de::IgnoredAny>,
        version: Option<String>,
        stores: Option<Vec<StoreBranch>>,
        error: Option<UnaskedReason>,
    }
    #[derive(serde::Deserialize)]
    struct StoreBranch {
        target: String,
        projects: Option<Vec<serde::de::IgnoredAny>>,
    }

    fn some_servers_do_not_answer(bench: &Bench) {
        let remotes = bench.root().join("config/vsdeploy/remotes");
        let lab = std::fs::read_to_string(remotes.join("lab.toml")).unwrap();
        std::fs::write(
            remotes.join("lab.toml"),
            lab.replace("lab.invalid", "down.invalid"),
        )
        .unwrap();
        std::fs::write(remotes.join("old.toml"), "schema = 2\n").unwrap();
        let (code, stdout, stderr) = outside(bench, &["status"]);
        assert_eq!(code, Some(1));
        assert!(
            stdout.starts_with("box  ssh example.invalid · vsd-server"),
            "{stdout}"
        );
        let down = "\nlab  ssh down.invalid · SSH connection was refused\n└─ main\n";
        assert!(stdout.contains(down), "{stdout}");
        assert!(stdout.contains("\nold  "), "{stdout}");
        assert_eq!(
            stderr,
            "Error [transport]: the tree is incomplete: 2 of 3 did not answer\n"
        );
        let (code, stdout, stderr) = outside(bench, &["status", "--json"]);
        assert_eq!((code, stderr.as_str()), (Some(1), ""));
        let tree: Tree = serde_json::from_str(&stdout).unwrap();
        let [first, lab, old] = &tree.result.servers[..] else {
            panic!("{stdout}");
        };
        assert_eq!(first.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        let stores = first.stores.as_deref().unwrap();
        assert_eq!(stores[0].target, "box/main");
        assert_eq!(stores[0].projects.as_ref().map(Vec::len), Some(1));
        assert_eq!(lab.error.as_ref().unwrap().code, "transport");
        assert!(lab.connection.is_some());
        assert!(lab.stores.as_deref().unwrap()[0].projects.is_none());
        assert_eq!(old.remote, "old");
        assert!(old.stores.is_none() && old.connection.is_none() && old.error.is_some());
        // The Project is on `box`; the others may have it too.
        let (code, stdout, stderr) = outside(bench, &["status", "example-service"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(
            stdout.starts_with("box/main/example-service/web  "),
            "{stdout}"
        );
        assert!(!stdout.contains("local files"), "{stdout}");
        assert!(
            stderr.contains("vsd: lab/main did not say whether it has it"),
            "{stderr}"
        );
        let (code, _, stderr) = outside(bench, &["restart", "example-service", "--yes"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.starts_with("Error [target_not_selected]:"),
            "{stderr}"
        );
    }

    /// A server that says nothing costs five seconds, not the whole answer.
    #[test]
    fn a_silent_server_is_given_up() {
        let bench = two_servers(false);
        let lab = bench.root().join("config/vsdeploy/remotes/lab.toml");
        let profile = std::fs::read_to_string(&lab).unwrap();
        std::fs::write(&lab, profile.replace("lab.invalid", "silent.invalid")).unwrap();
        let (code, stdout, _) = outside(&bench, &["status"]);
        assert_eq!(code, Some(1));
        assert!(stdout.starts_with("box  ssh"), "{stdout}");
        assert!(stdout.ends_with("no answer in 5 s\n└─ main\n"), "{stdout}");
    }

    /// D61: an Installation is found by its address in any directory. A
    /// change never chooses among several Stores, and a read only when one
    /// has the Project.
    #[test]
    fn installations_are_reached_outside_of_their_directory() {
        let bench = two_servers(false);
        // A read finds it on the one Store that has it.
        let (code, stdout, stderr) =
            outside(&bench, &["installation", "show", "example-service/web"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stdout.starts_with("Installation web  "), "{stdout}");
        // A change says the command to run instead.
        let (code, _, stderr) = outside(&bench, &["restart", "example-service", "--yes"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.starts_with("Error [target_not_selected]:"),
            "{stderr}"
        );
        assert!(
            stderr.ends_with("  try        vsd restart box/main/example-service/web\n"),
            "{stderr}"
        );
        let (code, stdout, stderr) = outside(&bench, &["restart", "box/main/example-service/web"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(
            stderr.starts_with("restart of box/main/example-service/web\n"),
            "{stderr}"
        );
        assert!(stdout.starts_with("web runs Revision #1"), "{stdout}");
        // The person named no Installation: it was found, so it asks.
        let (code, _, stderr) = outside(&bench, &["stop", "example-service", "-t", "box/main"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.contains("`stop of box/main/example-service/web (Installation: found)` asks"),
            "{stderr}"
        );
        // The same address inside the directory, and a second Store.
        bench.ok(&["stop", "box/main/example-service/web"]);
        bench.ok(&["context", "use", "lab/main"]);
        runs_web(&bench);
        let (code, _, stderr) = outside(&bench, &["status", "example-service"]);
        assert_eq!(code, Some(1));
        assert!(stderr.starts_with("Error [ambiguous_address]:"), "{stderr}");
        assert!(
            stderr.ends_with(
                "  try        vsd status box/main/example-service/web\n  \
                 or         vsd status lab/main/example-service/web\n"
            ),
            "{stderr}"
        );
        bench.ok(&["context", "use", "box/main/example-service/web"]);
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("box/main"), "{stdout}");
        names_that_do_not_fit(&bench);
        what_is_here_does_not_matter_elsewhere(&bench);
    }

    /// Another Project's address works whatever `.vsd/` of this directory
    /// is like, and a written Store leaves the variable's address out.
    fn what_is_here_does_not_matter_elsewhere(bench: &Bench) {
        use std::os::unix::fs::PermissionsExt;
        let private = bench.app().join(".vsd");
        let mode = |mode| {
            std::fs::set_permissions(&private, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o755);
        let app = bench.app().display().to_string();
        let refused = bench.run(&["-C", &app, "logs", "box/main/shop/web"], &[]);
        let (_, stderr) = texts(&refused);
        assert!(stderr.starts_with("Error [not_found]:"), "{stderr}");
        let own = bench.run(&["-C", &app, "logs", "web"], &[]);
        assert!(texts(&own).1.starts_with("Error [private_directory]:"));
        mode(0o700);
        let named = [("VSD_INSTALLATION", "box/main/example-service/web")];
        let output = bench.run(&["status", "-t", "lab/main"], &named);
        let (stdout, stderr) = texts(&output);
        assert!(stdout.starts_with("lab  ssh"), "{stderr}");
    }

    fn names_that_do_not_fit(bench: &Bench) {
        for (args, code, words) in [
            (
                &["status", "shop"][..],
                "not_found",
                "shop not found on box/main, lab/main",
            ),
            (
                &["logs", "example-service/gone"],
                "not_found",
                "has no Installation gone on box/main, lab/main",
            ),
            (
                &["logs"],
                "installation_not_selected",
                "outside a Project name one",
            ),
            (
                &["stop", "box/main/shop/web", "-t", "lab/main"],
                "invalid_input",
                "different Stores",
            ),
        ] {
            let (exit, _, stderr) = outside(bench, args);
            assert_eq!(exit, Some(1), "{args:?}");
            assert!(stderr.starts_with(&format!("Error [{code}]: ")), "{stderr}");
            assert!(stderr.contains(words), "{stderr}");
        }
        // A command that needs the directory says so.
        let stderr = bench.refused(&["config", "apply", "-i", "box/main/shop/web"]);
        assert!(stderr.starts_with("Error [another_project]:"), "{stderr}");
        let stderr = bench.refused(&["context", "use", "box/main/shop/web"]);
        assert!(stderr.starts_with("Error [another_project]:"), "{stderr}");
    }

    /// D61: releases, history and deploys of an Installation without the
    /// directory of its Project.
    #[test]
    fn a_project_is_managed_outside_of_its_directory() {
        let bench = two_servers(false);
        let web = "box/main/example-service/web";
        let done = |args: &[&str]| {
            let (code, stdout, stderr) = outside(&bench, args);
            assert_eq!(code, Some(0), "{args:?}: {stderr}");
            (stdout, stderr)
        };
        a_project_is_read(&bench, web);
        let (_, stderr) = done(&[
            "installation",
            "set",
            web,
            "--port",
            "app.http=4001",
            "--yes",
        ]);
        let acted = format!("installation set of {web}\n");
        assert!(stderr.starts_with(&acted), "{stderr}");
        let (_, stderr) = done(&["deploy", "-i", web, "--release", "1", "--yes"]);
        assert!(
            stderr.contains("this takes the config files the server has"),
            "{stderr}"
        );
        let (_, stderr) = done(&["rollback", "1", "-i", web, "--yes"]);
        assert!(stderr.contains("Revision #2 → #3 (copy of #1)"), "{stderr}");
        a_script_names_the_version(&bench, web);
        let file = bench.root().join("web.toml").display().to_string();
        let port = ["--port", "app.http=4001", "--yes"];
        done(&[&["installation", "set", web][..], &port].concat());
        done(&["installation", "export", web, "--file", &file]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("4001"), "{text}");
        // A file does not undo what was decided on the server, and the way out works here.
        std::fs::write(&file, text.replace("4001", "4002")).unwrap();
        let args = [
            "deploy",
            "-i",
            web,
            "--release",
            "1",
            "--settings",
            &file,
            "--yes",
        ];
        let (code, _, stderr) = outside(&bench, &args);
        assert_eq!(code, Some(1), "{stderr}");
        let export = format!("vsd installation export {web} --file FILE");
        assert!(stderr.contains(&export), "{stderr}");
        outside_edit(&bench, web);
        what_a_project_command_refuses(&bench);
        done(&["revision", "prune", "--keep", "0", "-i", web, "--yes"]);
        a_project_is_forgotten(&bench, web);
        // The Project's own directory was neither read nor changed.
        assert!(bench.ok(&["context"]).0.contains("web"));
    }

    /// D68: outside of the directory there is no code to take, and a Promote
    /// that asks nobody names its Plan.
    fn a_script_names_the_version(bench: &Bench, web: &str) {
        let done = |args: &[&str]| {
            let (code, stdout, stderr) = outside(bench, args);
            assert_eq!(code, Some(0), "{args:?}: {stderr}");
            (stdout, stderr)
        };
        let (code, _, stderr) = outside(bench, &["prepare", "-i", web, "--yes"]);
        assert_eq!(code, Some(1), "{stderr}");
        let expected = format!("vsd prepare --yes --release N -i {web}");
        assert!(stderr.contains("Error [code_not_named]"), "{stderr}");
        assert!(stderr.contains(&expected), "{stderr}");
        let project = web.rsplit_once('/').unwrap().0;
        let list = format!("`vsd release list -p {project}`");
        assert!(stderr.contains(&list), "{stderr}");
        // Nor in the directory of another Project.
        let scaffold = ["project", "scaffold", "other", "--template", "single"];
        done(&[&scaffold[..], &["--backend", "podman-quadlet"]].concat());
        let manifest = bench.root().join("other/deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let text = text.replace("name = \"example-service\"", "name = \"other\"");
        assert!(text.contains("name = \"other\""), "{text}");
        std::fs::write(&manifest, text).unwrap();
        let there = ["-C", "other", "deploy", "-i", web, "--publish", "--yes"];
        let (code, _, stderr) = outside(bench, &there);
        assert_eq!(code, Some(1), "{stderr}");
        assert!(stderr.contains("Error [code_not_named]"), "{stderr}");
        done(&["prepare", "-i", web, "--release", "1", "--yes"]);
        done(&["check", "-i", web, "--yes"]);
        let (code, _, stderr) = outside(bench, &["promote", "-i", web, "--yes"]);
        assert_eq!(code, Some(1), "{stderr}");
        assert!(stderr.contains("Error [plan_not_named]"), "{stderr}");
        let (shown, _) = done(&["installation", "show", web, "-o", "json"]);
        done(&[
            "promote",
            "-i",
            web,
            "--plan",
            &prepared_plan(&shown),
            "--yes",
        ]);
    }

    /// What the commands saw is offered to TAB, until the Installation is gone.
    fn a_project_is_forgotten(bench: &Bench, web: &str) {
        assert_eq!(completed(bench, &["stop", ""]), format!("{web}\n"));
        assert_eq!(completed(bench, &["-C", "app", "stop", ""]), "web\n");
        assert_eq!(completed(bench, &["-C", "app", "rollback", ""]), "1\n");
        assert_eq!(completed(bench, &["-C", "app", "release", "rm", ""]), "1\n");
        let sent = completed(bench, &["operation", "show", ""]);
        assert_eq!(sent.lines().count(), 10, "{sent}");
        let project = web.rsplit_once('/').unwrap().0;
        let (code, _, stderr) = outside(bench, &["installation", "remove", web, "--yes"]);
        assert_eq!(code, Some(0), "{stderr}");
        let args = ["release", "prune", "--keep", "0", "-p", project, "--yes"];
        let (code, stdout, stderr) = outside(bench, &args);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stdout.contains("1.0.0"), "{stdout}");
        assert_eq!(completed(bench, &["stop", ""]), "");
    }

    /// TAB offers an Installation from its creation to its removal, whichever
    /// command learned of either.
    #[test]
    fn the_names_for_completion_follow_what_commands_learn() {
        let bench = scaffolded();
        let offered = || completed(&bench, &["-C", "app", "stop", ""]);
        bench.ok(&["release", "publish"]);
        bench.ok(&["installation", "create", "web"]);
        assert_eq!(offered(), "web\n");
        let (id, _) = bench.ok(&["installation", "show", "web", "-o", "id"]);
        std::fs::remove_file(bench.root().join("state/vsdeploy/names.json")).unwrap();
        bench.ok(&["operation", "list", "-i", "web"]);
        assert_eq!(offered(), "web\n");
        let remove = [
            "installation",
            "remove",
            "web",
            "--yes",
            "--no-wait",
            "-t",
            "box/main",
        ];
        let (operation, _) = bench.ok(&remove);
        bench.ok(&["operation", "show", operation.trim(), "--wait"]);
        assert_eq!(offered(), "");
        // Its ID still finds the removed Installation, its name does not.
        bench.ok(&["installation", "show", id.trim()]);
        assert_eq!(offered(), "");
    }

    /// Services and configs come from the directory, the configs also from
    /// the copy, whose Release may have others; TAB changes nothing there.
    #[test]
    fn tab_knows_the_services_and_configs_of_the_directory() {
        let bench = scaffolded();
        let offered = |words: &[&str]| completed(&bench, &[&["-C", "app"], words].concat());
        assert_eq!(offered(&["exec", ""]), "app\n");
        assert_eq!(offered(&["config", "edit", ""]), "settings.json\n");
        bench.ok(&["release", "publish"]);
        bench.ok(&["installation", "create", "web"]);
        bench.ok(&["config", "pull", "--example"]);
        bench.deploys(true);
        bench.ok(&["deploy", "--release", "1", "--with-edits", "--yes"]);
        let manifest = bench.app().join("deploy/project.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let text = text
            .replace("[configs.\"settings.json\"]", "[configs.\"new.json\"]")
            .replace("[services.app]", "[services.api]");
        std::fs::write(&manifest, text).unwrap();
        // An editor's backup is no config.
        let copy = bench.app().join(".vsd/config/box/main/web");
        std::fs::write(copy.join("settings.json~"), "{}").unwrap();
        assert_eq!(offered(&["deploy", "--restart", ""]), "api\n");
        let both = "new.json\nsettings.json\n";
        assert_eq!(offered(&["config", "edit", ""]), both);
        assert_eq!(
            offered(&["config", "edit", "-i", "web", "s"]),
            "settings.json\n"
        );
        assert_eq!(
            offered(&["config", "edit", "-i", "other", ""]),
            "new.json\n"
        );
        // Outside of the directory nothing is known.
        assert_eq!(completed(&bench, &["exec", ""]), "");
    }

    /// What TAB offers for the last word.
    fn completed(bench: &Bench, words: &[&str]) -> String {
        texts(&bench.run(&[&["__complete"], words].concat(), &[])).0
    }

    fn a_project_is_read(bench: &Bench, web: &str) {
        for args in [
            &["release", "list", "-p", "example-service"][..],
            &["release", "show", "1", "-p", "box/main/example-service"],
            &[
                "installation",
                "list",
                "-p",
                "example-service",
                "-t",
                "box/main",
            ],
            &["operation", "list", "-p", "example-service"],
            &["operation", "list", "-i", web],
            &["operation", "list", "-i", "web", "-p", "example-service"],
            &["revision", "list", "-i", "example-service"],
            &["revision", "show", "1", "-i", web],
        ] {
            let (code, stdout, stderr) = outside(bench, args);
            assert_eq!(code, Some(0), "{args:?}: {stderr}");
            assert!(!stdout.is_empty(), "{args:?}");
        }
        // A list says which server it is of when nobody named one.
        let (_, _, stderr) = outside(bench, &["release", "list", "-p", "example-service"]);
        assert_eq!(stderr, "vsd: found box/main/example-service\n");
        // The variable of a terminal is enough for all of them.
        let named = [("VSD_INSTALLATION", web)];
        for args in [&["release", "list"][..], &["revision", "list"]] {
            let output = bench.run(args, &named);
            assert_eq!(output.status.code(), Some(0), "{}", texts(&output).1);
        }
    }

    /// The text to edit needs no `.vsd/`.
    fn outside_edit(bench: &Bench, web: &str) {
        use std::os::unix::fs::PermissionsExt;
        let editor = bench.root().join("bin/keep");
        std::fs::write(
            &editor,
            "#!/bin/sh\ngrep -q 4001 \"$1\" || grep -q http \"$1\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
        let editor = editor.display().to_string();
        let named = [("VISUAL", editor.as_str()), ("EDITOR", editor.as_str())];
        let output = bench.run(&["installation", "edit", web], &named);
        assert_eq!(output.status.code(), Some(0), "{}", texts(&output).1);
    }

    fn what_a_project_command_refuses(bench: &Bench) {
        for (args, code, words) in [
            (
                &["release", "list"][..],
                "project_not_selected",
                "with -p PROJECT",
            ),
            (
                &["release", "remove", "1", "-p", "example-service", "--yes"],
                "target_not_selected",
                "  try        vsd release remove 1 -p box/main/example-service\n",
            ),
            (
                &["rollback", "1", "-i", "example-service/web", "--yes"],
                "target_not_selected",
                "  try        vsd rollback 1 -i box/main/example-service/web\n",
            ),
            (
                &[
                    "installation",
                    "set",
                    "example-service",
                    "--port",
                    "app.http=false",
                    "--no-deploy",
                ],
                "target_not_selected",
                "  try        vsd installation set box/main/example-service/web --port app.http=false --no-deploy\n",
            ),
            // Nobody named what would be gone.
            (
                &[
                    "installation",
                    "remove",
                    "example-service",
                    "-t",
                    "box/main",
                    "--yes",
                ],
                "installation_not_selected",
                "  try        vsd installation remove box/main/example-service/web\n",
            ),
            (
                &["operation", "list", "-p", "shop"],
                "not_found",
                "shop not found on box/main, lab/main",
            ),
        ] {
            let (exit, _, stderr) = outside(bench, args);
            assert_eq!(exit, Some(1), "{args:?}: {stderr}");
            assert!(stderr.starts_with(&format!("Error [{code}]: ")), "{stderr}");
            assert!(stderr.contains(words), "{stderr}");
        }
    }
}
