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
        sync::{Arc, Mutex},
    };

    /// The stand-in for `ssh` runs this: one server session on standard
    /// input, answering on the descriptor the script kept for it. A real
    /// worker outlives its session; these are threads, so the process
    /// waits for them.
    #[test]
    fn server_child() {
        let Some(home) = std::env::var_os("VSD_TEST_SERVER_HOME") else {
            return;
        };
        let started: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>> = Arc::default();
        let output = std::fs::OpenOptions::new()
            .write(true)
            .open("/proc/self/fd/3")
            .unwrap();
        support::serve(Path::new(&home), &started, std::io::stdin(), output);
        let workers: Vec<_> = started.lock().unwrap().drain(..).collect();
        for worker in workers {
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

    /// Publish, create `web`, start its copy and push it through the
    /// editor: each step takes its scope from the one before.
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
        let (stdout, _) = bench.ok(&["config", "init"]);
        let copy = bench.app().join(".vsd/config/box/main/web");
        assert!(stdout.contains(&copy.display().to_string()), "{stdout}");
        assert!(copy.join("settings.json").exists());
        // An editor that changes nothing, then the push it asks for.
        let editor = [("EDITOR", "true")];
        let (stdout, stderr) = bench.ok_with(&["config", "edit", "--push"], &editor);
        assert!(
            stderr.starts_with("config push of web (context) on box/main (context)\n"),
            "{stderr}"
        );
        assert!(
            stdout.ends_with("Revision #1 pushed to web · Release 1 (1.0.0) · settings.json\n"),
            "{stdout}"
        );
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("installation  web\n"), "{stdout}");
        assert!(stdout.contains("revision      Revision #1\n"), "{stdout}");
        let (stdout, _) = bench.ok(&["revision", "show"]);
        assert!(stdout.starts_with("Revision #1  "), "{stdout}");
    }

    /// D31: a chain of commands needs no IDs. Each accepted mutation moves
    /// the context, a publish moves the copy to its Release, and a deploy
    /// refuses until that is pushed: the update path is publish, push,
    /// deploy.
    #[test]
    fn a_working_copy_goes_from_scaffold_to_an_update_by_its_context() {
        let bench = scaffolded();
        first_revision(&bench);
        let (stdout, stderr) = bench.ok(&["release", "publish"]);
        assert!(
            stdout.starts_with("Release 2 (1.0.0) published"),
            "{stdout}"
        );
        assert!(
            stderr.contains("The configuration copy of web now follows Release 2 (1.0.0); send it"),
            "{stderr}"
        );
        let stderr = bench.refused(&["deploy", "--yes"]);
        assert!(stderr.starts_with("Error [unpushed_changes]:"), "{stderr}");
        assert!(stderr.contains("(the Release)"), "{stderr}");
        let (stdout, _) = bench.ok(&["config", "push"]);
        assert!(
            stdout.starts_with("Revision #2 pushed to web · Release 2 (1.0.0)"),
            "{stdout}"
        );
        // The chain starts with what it acts on; this server's backend
        // deploys nothing, which is where it stops.
        let stderr = bench.refused(&["deploy", "--yes"]);
        assert!(
            stderr.starts_with(
                "deploy of web (context) on box/main (context) · Revision #2 · Release 2 (1.0.0)\n"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains("Error [operation_failed]: deploy stopped: prepare of web on box/main"),
            "{stderr}"
        );
        // A pull chooses what the copy holds, and the context follows it.
        let (stdout, _) = bench.ok(&["config", "pull", "--revision", "1"]);
        assert!(stdout.starts_with("Revision "), "{stdout}");
        let (stdout, _) = bench.ok(&["context"]);
        assert!(
            stdout.contains("release       Release 1 (1.0.0)\n"),
            "{stdout}"
        );
        assert!(stdout.contains("revision      Revision #1\n"), "{stdout}");
        a_rollback_starts_with_a_copy(&bench);
    }

    /// D36: a rollback copies the Revision it goes back to as the newest and
    /// deploys the copy; the copy is the context's Revision although this
    /// server's backend then deploys nothing.
    fn a_rollback_starts_with_a_copy(bench: &Bench) {
        let stderr = bench.refused(&["rollback", "1", "--yes"]);
        assert!(
            stderr.starts_with(
                "rollback of web (context) on box/main (context) · to Revision #1 · Release 1 (1.0.0)\n"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains("✓ revision copy  Revision #3, a copy of #1"),
            "{stderr}"
        );
        assert!(
            stderr.contains("Error [operation_failed]: rollback stopped: prepare of web"),
            "{stderr}"
        );
        let (stdout, _) = bench.ok(&["context"]);
        assert!(stdout.contains("revision      Revision #3\n"), "{stdout}");
    }

    /// D31: a command that changes what runs or removes asks when a value
    /// came from the context, and never without a terminal; `--yes` on a
    /// removal takes nothing from the journal.
    #[test]
    fn commands_ask_by_where_their_values_came_from() {
        let bench = scaffolded();
        bench.ok(&["release", "publish"]);
        bench.ok(&["installation", "create", "web"]);
        bench.ok(&["config", "init"]);
        bench.ok(&["config", "push"]);
        bench.ok(&["config", "push", "--allow-stale"]);

        let stderr = bench.refused(&["stop"]);
        assert!(
            stderr.contains(
                "Error [not_confirmed]: `stop of web (context) on box/main (context)` asks before \
                 it goes on, and no terminal can answer; pass --yes"
            ),
            "{stderr}"
        );
        // Everything written: the command goes on, to this backend's limit.
        let stderr = bench.refused(&["stop", "-t", "box/main", "-i", "web"]);
        assert!(
            stderr.starts_with("stop of web on box/main\nError [operation_failed]:"),
            "{stderr}"
        );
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
                "revision remove of web (VSD_INSTALLATION) on box/main (VSD_TARGET) · Revision #1"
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
        for chain in [&["deploy"][..], &["rollback", "2"]] {
            let stderr = bench.refused(chain);
            assert!(stderr.contains("Error [not_confirmed]:"), "{stderr}");
            assert!(!stderr.contains('✓') && !stderr.contains('✗'), "{stderr}");
        }
        let (stdout, _) = bench.ok(&["revision", "list"]);
        assert!(!stdout.contains("copy of"), "no copy was made: {stdout}");
        let (stdout, _) = bench.ok(&["operation", "list"]);
        assert!(
            !stdout.contains("prepare") && !stdout.contains("revision copy"),
            "no step ran: {stdout}"
        );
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
        bench.ok(&["release", "publish"]);
        bench.ok(&["installation", "create", "web"]);
        bench.ok(&["config", "init"]);
        bench.ok(&["config", "push"]);
        let (stdout, stderr) = bench.ok(&["revision", "copy", "1", "--no-wait"]);
        assert!(
            stderr.starts_with(
                "revision copy of web (context) on box/main (context) · Revision #1 · Release 1"
            ),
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
            stdout.contains("Revision #2 created on web as a copy of Revision #1"),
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
        assert!(stdout.contains("config push"), "{stdout}");
        assert!(!stdout.contains("revision copy"), "{stdout}");
        let (stdout, _) = bench.ok(&["release", "list", "--json"]);
        assert!(stdout.contains("\"schema\": 12"), "{stdout}");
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
        assert_eq!(document.schema, 12, "{stdout}");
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
        support::deploy_with(&home, support::CheckMode::Error);
        a_check_that_could_not_run_has_no_verdict(&bench);
    }

    /// Two checks that pass, standalone and read again; none declared; a
    /// chain whose Check passes promotes.
    fn checks_that_pass(bench: &Bench, home: &Path) {
        support::deploy_with(home, support::CheckMode::Pass);
        bench.ok(&["prepare"]);
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(stdout.starts_with("Check of Plan "), "{stdout}");
        assert!(stdout.ends_with(" passed · 2 checks\n"), "{stdout}");
        let passed = newest_operation(bench);
        let (stdout, _) = bench.ok(&["operation", "show", &passed]);
        assert!(stdout.contains("  state      succeeded\n"), "{stdout}");
        assert!(stdout.contains(" passed · 2 checks\n"), "{stdout}");
        let (code, _, stderr) = outcome(bench, &["operation", "show", &passed, "--wait"]);
        assert_eq!(code, Some(0), "{stderr}");

        support::deploy_with(home, support::CheckMode::None);
        let (code, stdout, stderr) = outcome(bench, &["check"]);
        assert_eq!(code, Some(0), "{stdout}\n{stderr}");
        assert!(stdout.ends_with(" passed · 0 checks\n"), "{stdout}");

        support::deploy_with(home, support::CheckMode::Pass);
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--yes"]);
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

    /// The second of two checks fails: `deploy` and `rollback` end at Check
    /// with exit 3, and what ran before keeps running. Returns the ID of the
    /// failed Check of the deploy.
    fn a_failed_check_ends_the_chain(bench: &Bench) -> String {
        bench.ok(&["revision", "copy", "1", "--yes"]);
        let (code, stdout, stderr) = outcome(bench, &["deploy", "--yes"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        assert_eq!(stdout, "", "{stderr}");
        let ran = "2 checks ran · the check of app exited with 1";
        assert!(
            stderr.contains(&format!("  ✗ check    {ran}  ")),
            "{stderr}"
        );
        assert!(
            !stderr.contains("promote"),
            "the chain ends at Check: {stderr}"
        );
        assert!(
            stderr.contains(
                "Error [check_failed]: deploy stopped: check of web on box/main reported a failed check\n"
            ),
            "{stderr}"
        );
        assert!(
            stderr.contains(&format!("  reason     {ran}\n")),
            "{stderr}"
        );
        let failed = newest_operation(bench);
        // The Promote was never submitted: Revision #1 still runs.
        let (list, _) = bench.ok(&["operation", "list"]);
        let kinds: Vec<&str> = list
            .lines()
            .skip(1)
            .filter_map(|row| row.split_whitespace().nth(1))
            .collect();
        assert_eq!(&kinds[..3], ["check", "prepare", "revision"], "{list}");
        let (stdout, _) = bench.ok(&["installation", "show"]);
        assert!(stdout.contains("Revision #1"), "{stdout}");

        let (code, stdout, stderr) = outcome(bench, &["rollback", "1", "--yes"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        assert!(
            stderr.contains(&format!("  ✗ check          {ran}  ")),
            "{stderr}"
        );
        failed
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
                stdout.contains(" failed · 2 checks ran · the check of app exited with 1\n"),
                "{stdout}"
            );
            assert!(!stdout.contains("passed"), "{stdout}");
        }
        let (code, stdout, stderr) = outcome(bench, &["operation", "show", failed, "--wait"]);
        assert_eq!(code, Some(3), "{stdout}\n{stderr}");
        assert!(stderr.starts_with("Error [check_failed]: "), "{stderr}");
        let (stdout, _) = bench.ok(&["operation", "show", failed, "-o", "json"]);
        assert_eq!(recorded_check(&stdout), (Some(false), None), "{stdout}");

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
        use std::io::Write as _;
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
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{answer}\n").as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (output.status.code(), texts(&output).0)
    }

    /// A rollback whose Promote is declined leaves its copy the newest
    /// Revision with its Plan prepared; the guide's way to drop it works:
    /// prepare the Revision that runs, then remove the copy by its number.
    #[test]
    fn a_declined_rollback_copy_is_dropped_as_the_guide_says() {
        let bench = scaffolded();
        first_revision(&bench);
        support::deploy_with(&bench.root().join("server"), support::CheckMode::Pass);
        bench.ok(&["deploy", "--yes"]);
        bench.ok(&["revision", "copy", "1", "--yes"]);
        bench.ok(&["deploy", "--yes"]);
        // #2 runs; the rollback to #1 makes #3 and is declined at Promote.
        let (code, shown) = on_terminal(&bench, &["rollback", "1"], "n");
        assert_eq!(code, Some(1), "{shown}");
        assert!(shown.contains("Continue? [y/N]"), "{shown}");
        assert!(
            shown.contains("then `vsd revision rm 3`"),
            "the error names the copy: {shown}"
        );
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(list.contains("\n#3 "), "{list}");
        // The copy's Plan is prepared: it cannot be removed yet.
        let explicit = [
            "revision", "rm", "3", "-t", "box/main", "-i", "web", "--yes",
        ];
        let stderr = bench.refused(&explicit);
        assert!(
            stderr.contains("is prepared and cannot be removed"),
            "{stderr}"
        );
        // The guide's two commands, as a person runs them.
        bench.ok(&["prepare", "--revision", "2"]);
        let (code, shown) = on_terminal(&bench, &["revision", "rm", "3"], "y");
        assert_eq!(code, Some(0), "{shown}");
        let (list, _) = bench.ok(&["revision", "list"]);
        assert!(!list.contains("\n#3 "), "the copy is gone: {list}");
        let (shown, _) = bench.ok(&["installation", "show"]);
        assert!(shown.contains("Revision #2"), "{shown}");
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
        differs_from_pushed: bool,
    }

    /// `config edit` says whether the file differs from what the copy is
    /// based on after the push it ran, not before: pushed, it no longer differs;
    /// only edited, it does.
    #[test]
    fn an_edit_that_is_pushed_no_longer_differs() {
        let bench = scaffolded();
        first_revision(&bench);
        let editor = bench.root().join("bin/append");
        std::fs::write(&editor, "#!/bin/sh\necho EDITED=$$ >> \"$1\"\n").unwrap();
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
        let editor = [("EDITOR", editor.to_str().unwrap())];
        let read = |stdout: &str| -> bool {
            serde_json::from_str::<EditDocument>(stdout)
                .unwrap_or_else(|error| panic!("{error}: {stdout}"))
                .result
                .differs_from_pushed
        };
        let (stdout, _) = bench.ok_with(&["config", "edit", "--push", "-o", "json"], &editor);
        assert!(!read(&stdout), "pushed: {stdout}");
        let (stdout, _) = bench.ok_with(&["config", "edit", "-o", "json"], &editor);
        assert!(read(&stdout), "edited only: {stdout}");
    }
}
