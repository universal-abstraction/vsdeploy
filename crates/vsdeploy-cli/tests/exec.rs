//! `vsd exec` and `vsd run` end to end without SSH and without containers: the real `vsd`
//! over a stand-in for `ssh` that runs the server core, whose commands run on
//! this host.

#[cfg(test)]
#[path = "../../vsdeploy-workspace/tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::support;
    use std::{
        fs::File,
        io::{BufRead as _, BufReader, Read as _, Write as _},
        os::unix::fs::PermissionsExt as _,
        path::{Path, PathBuf},
        process::{Child, Command, Output, Stdio},
        sync::mpsc::{Receiver, channel},
        time::{Duration, Instant},
    };
    use vsdeploy_domain::exec::{Exec, ExecEnd};
    use vsdeploy_protocol::ExecPage;

    /// The stand-in for `ssh` runs this: one server session.
    #[test]
    fn server_child() {
        let Some(home) = std::env::var_os("VSD_TEST_SERVER_HOME") else {
            return;
        };
        let started = support::Started::default();
        let output = File::options().write(true).open("/proc/self/fd/3").unwrap();
        support::serve(Path::new(&home), &started, std::io::stdin(), output);
        let workers: Vec<_> = started.lock().unwrap().drain(..).collect();
        for (_, worker) in workers {
            worker.join().unwrap();
        }
    }

    #[derive(serde::Deserialize)]
    struct Answer {
        result: Told,
    }
    #[derive(serde::Deserialize)]
    struct Told {
        #[serde(flatten)]
        value: ExecPage,
    }

    fn how(exec: &Exec) -> Option<ExecEnd> {
        exec.ended.map(|ended| ended.how)
    }

    /// A Project `app` whose Installation `web` runs on box/main.
    struct Bench {
        directory: tempfile::TempDir,
    }
    impl Bench {
        fn new() -> Self {
            Self::with("")
        }

        /// A server whose profile has `extra` lines about the Store.
        fn with(extra: &str) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let id = support::create_store(&root.join("server"));
            support::deploy_with(&root.join("server"), support::CheckMode::Pass);
            let profile = include_str!("../../../profiles/remote.example.toml")
                .replace("# [stores.main]", "[stores.main]")
                .replace(
                    "# id = \"RETURNED_STORE_UUID\"",
                    &format!("id = \"{id}\"\n{extra}"),
                );
            let remotes = root.join("config/vsdeploy/remotes");
            std::fs::create_dir_all(&remotes).unwrap();
            std::fs::write(remotes.join("box.toml"), profile).unwrap();
            std::fs::create_dir_all(root.join("bin")).unwrap();
            let script = "#!/bin/sh\nexec \"$VSD_TEST_SERVER\" --exact tests::server_child \
                          --nocapture 3>&1 1>/dev/null\n";
            let ssh = root.join("bin/ssh");
            std::fs::write(&ssh, script).unwrap();
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
            let bench = Self { directory };
            for line in [
                "project scaffold app --template single --backend podman-quadlet",
                "-C app release publish -t box/main --yes",
                "-C app installation create web --yes",
                "-C app config init",
                "-C app config push --yes",
                "-C app deploy --yes",
            ] {
                let args: Vec<&str> = line.split(' ').collect();
                let output = bench.vsd(&args).output().unwrap();
                assert!(output.status.success(), "{line}: {output:?}");
            }
            bench
        }

        fn server(&self) -> PathBuf {
            self.directory.path().join("server")
        }

        /// `vsd`, with an empty standard input.
        fn vsd(&self, args: &[&str]) -> Command {
            let root = self.directory.path();
            let path = std::env::var("PATH").unwrap_or_default();
            let mut command = Command::new(env!("CARGO_BIN_EXE_vsd"));
            command
                .args(args)
                .current_dir(root)
                .env("PATH", format!("{}:{path}", root.join("bin").display()))
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("XDG_STATE_HOME", root.join("state"))
                .env("USER", "anna")
                .env("VSD_TEST_SERVER", std::env::current_exe().unwrap())
                .env("VSD_TEST_SERVER_HOME", root.join("server"))
                .env_remove("VSD_TARGET")
                .env_remove("VSD_INSTALLATION")
                .stdin(Stdio::null());
            command
        }

        fn exec(&self, args: &[&str]) -> Command {
            self.vsd(&[&["-C", "app", "exec"], args].concat())
        }

        fn run(&self, args: &[&str]) -> Command {
            self.vsd(&[&["-C", "app", "run"], args].concat())
        }

        /// A command with pipes for all its streams.
        fn piped(&self, args: &[&str]) -> Child {
            let mut command = self.exec(args);
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command.spawn().unwrap()
        }

        fn history(&self) -> Vec<Exec> {
            let output = self.exec(&["--history", "--json"]).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let answer: Answer = serde_json::from_slice(&output.stdout).unwrap();
            answer.result.value.execs
        }
    }

    fn parts(output: &Output) -> (Option<i32>, String, String) {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        (
            output.status.code(),
            text(&output.stdout),
            text(&output.stderr),
        )
    }

    /// Wait until `done` says so.
    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether a process of the server's commands carries `word` in its
    /// command line. The tests run at the same time, so each has a word of
    /// its own.
    fn runs(word: &str) -> bool {
        let processes = std::fs::read_dir("/proc").unwrap().flatten();
        processes.into_iter().any(|process| {
            let environment = std::fs::read(process.path().join("environ")).unwrap_or_default();
            let line = std::fs::read(process.path().join("cmdline")).unwrap_or_default();
            String::from_utf8_lossy(&environment).contains("VSD_EXEC=")
                && String::from_utf8_lossy(&line).contains(word)
        })
    }

    /// The streams stay apart and unchanged, the words arrive as written, and
    /// the exit code is the command's own.
    #[test]
    fn a_command_answers_as_if_it_ran_here() {
        let bench = Bench::new();
        let script = "printf 'to out'; printf 'to err' >&2; exit 7";
        let output = bench.exec(&["app", "sh", "-c", script]).output().unwrap();
        let expected = (Some(7), "to out".to_owned(), "to err".to_owned());
        assert_eq!(parts(&output), expected);
        // Options behind the command are its own, also those `vsd` has.
        let args = [
            "app", "--", "printf", "%s|", "-i", "a b", "--", "", "$HOME", "-C",
        ];
        let output = bench.exec(&args).output().unwrap();
        let expected = (Some(0), "-i|a b|--||$HOME|-C|".to_owned(), String::new());
        assert_eq!(parts(&output), expected);
        // Outside the Project, by the address.
        let args = [
            "exec",
            "-i",
            "box/main/example-service/web",
            "app",
            "echo",
            "x",
        ];
        let output = bench.vsd(&args).output().unwrap();
        assert_eq!(parts(&output), (Some(0), "x\n".to_owned(), String::new()));
        // The program may not exist.
        let output = bench.exec(&["app", "no-such-program"]).output().unwrap();
        assert_eq!(output.status.code(), Some(127));
    }

    /// More bytes than any window or queue holds, there and back, read
    /// slowly: every one arrives, and the exit code after them.
    #[test]
    fn large_streams_arrive_whole_also_at_a_slow_reader() {
        let bench = Bench::new();
        let sent: Vec<u8> = (0..5_000_000_u32)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let mut child = bench.piped(&["app", "sh", "-c", "cat; exit 3"]);
        let mut input = child.stdin.take().unwrap();
        let sending = sent.clone();
        let writer = std::thread::spawn(move || input.write_all(&sending).unwrap());
        let mut output = child.stdout.take().unwrap();
        let (mut received, mut buffer) = (Vec::new(), vec![0; 100_000]);
        // Everything queues up behind the reader first.
        std::thread::sleep(Duration::from_secs(1));
        loop {
            let read = output.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            received.extend_from_slice(&buffer[..read]);
            std::thread::sleep(Duration::from_millis(5));
        }
        writer.join().unwrap();
        assert!(received == sent, "{} of {}", received.len(), sent.len());
        assert_eq!(child.wait().unwrap().code(), Some(3));
    }

    /// Input nobody reads holds nothing up, and neither does input that never
    /// ends.
    #[test]
    fn a_command_need_not_read_its_input() {
        let bench = Bench::new();
        let mut child = bench.piped(&["app", "sh", "-c", "sleep 1; echo done"]);
        let mut input = child.stdin.take().unwrap();
        let endless = vec![0; 100_000];
        std::thread::spawn(move || while input.write_all(&endless).is_ok() {});
        let (code, stdout, stderr) = parts(&child.wait_with_output().unwrap());
        assert_eq!((code, stdout.as_str()), (Some(0), "done\n"), "{stderr}");
        // Without --no-stdin the first command of a loop takes all of it.
        let mut child = bench.piped(&["--no-stdin", "app", "sh", "-c", "cat; echo end"]);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"rest of it")
            .unwrap();
        let (_, stdout, _) = parts(&child.wait_with_output().unwrap());
        assert_eq!(stdout, "end\n");
    }

    /// Whoever kills `vsd` ends the command too, also one that ignores what
    /// closed on it, and the record says so.
    #[test]
    fn a_command_does_not_outlive_its_client() {
        let bench = Bench::new();
        let script = "trap '' HUP TERM PIPE; echo ready; while :; do sleep 0.1; done; : outlive";
        let mut child = bench.piped(&["app", "sh", "-c", script]);
        let mut ready = [0; 6];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert!(runs("outlive"));
        child.kill().unwrap();
        child.wait().unwrap();
        until("the command goes on", || !runs("outlive"));
        until("its end is recorded", || {
            how(&bench.history()[0]) == Some(ExecEnd::ClientGone)
        });
    }

    /// What a command leaves in the background ends with it, though it holds
    /// none of its streams.
    #[test]
    fn nothing_stays_behind_a_command_that_ended() {
        let bench = Bench::new();
        let script = "sleep 40.11 </dev/null >/dev/null 2>&1 & echo done; exit 6";
        let output = bench.exec(&["app", "sh", "-c", script]).output().unwrap();
        assert_eq!(parts(&output), (Some(6), "done\n".into(), String::new()));
        assert!(!runs("40.11"));
        assert_eq!(how(&bench.history()[0]), Some(ExecEnd::Exited(6)));
    }

    /// Input that cannot be read is not an input that ended.
    #[test]
    fn an_unreadable_input_is_an_error() {
        let bench = Bench::new();
        let mut command = bench.exec(&["app", "cat"]);
        let output = command.stdin(File::open("/").unwrap()).output().unwrap();
        let (code, _, stderr) = parts(&output);
        assert_eq!(code, Some(125), "{stderr}");
        assert!(stderr.contains("Is a directory"), "{stderr}");
    }

    /// A reader that has enough (`| head`) ends the command quietly.
    #[test]
    fn a_closed_output_ends_the_command() {
        let bench = Bench::new();
        let mut child = bench.piped(&["app", "sh", "-c", "while echo y; do :; done; : endless"]);
        let mut some = [0; 1000];
        child.stdout.take().unwrap().read_exact(&mut some).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(parts(&output), (Some(141), String::new(), String::new()));
        until("the command goes on", || !runs("endless"));
    }

    /// A connection that is cut never looks like a command that succeeded.
    #[test]
    fn a_lost_connection_is_an_error_with_a_status_of_its_own() {
        let bench = Bench::new();
        let script = "echo $PPID; exec sleep 30.07";
        let mut child = bench.piped(&["app", "sh", "-c", script]);
        let mut server = String::new();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        output.read_line(&mut server).unwrap();
        // The parent of the command is the server's session.
        let kill = Command::new("kill").args(["-KILL", server.trim()]).status();
        assert!(kill.unwrap().success());
        let (code, _, stderr) = parts(&child.wait_with_output().unwrap());
        assert_eq!(code, Some(125), "{stderr}");
        assert!(stderr.contains("its exit code is unknown"), "{stderr}");
        // The next session ends what the dead one left.
        assert_eq!(how(&bench.history()[0]), Some(ExecEnd::ServerGone));
        assert!(!runs("30.07"));
    }

    /// A service that stops takes the command with it: no exit code of the
    /// runtime is passed on as the command's.
    #[test]
    fn a_stopped_service_is_named_as_the_reason() {
        let bench = Bench::new();
        let stopped = bench.server().join(support::STOPPED_FILE);
        let script = format!("touch '{}'; exit 137", stopped.display());
        let output = bench.exec(&["app", "sh", "-c", &script]).output().unwrap();
        let (code, _, stderr) = parts(&output);
        assert_eq!(code, Some(125));
        let message = "Error [command_ended]: service app stopped or was replaced";
        assert!(stderr.starts_with(message), "{stderr}");
        // Nothing runs now, and the way on is said.
        let output = bench.exec(&["app", "true"]).output().unwrap();
        let (code, _, stderr) = parts(&output);
        assert_eq!(code, Some(125));
        assert!(stderr.contains("service app does not run"), "{stderr}");
        assert!(
            stderr.contains("vsd start box/main/example-service/web"),
            "{stderr}"
        );
        let output = bench.exec(&["db", "true"]).output().unwrap();
        let (_, _, stderr) = parts(&output);
        assert!(stderr.contains("no service db; it has app"), "{stderr}");
    }

    /// What the server keeps names the person and the end, never the command.
    #[test]
    fn the_record_says_who_and_when_and_not_what() {
        let bench = Bench::new();
        let output = bench.exec(&["--history"]).output().unwrap();
        assert!(parts(&output).1.starts_with("no command was run"));
        let args = ["app", "sh", "-c", ": s3cret; exit 4"];
        assert_eq!(bench.exec(&args).output().unwrap().status.code(), Some(4));
        let history = bench.history();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].caller.login(), "admin");
        let client = history[0].caller.client().unwrap();
        assert!(client.starts_with("anna@"), "{client}");
        assert_eq!(how(&history[0]), Some(ExecEnd::Exited(4)));
        let output = bench.exec(&["--history", "-o", "wide"]).output().unwrap();
        let (_, stdout, _) = parts(&output);
        assert!(stdout.contains("exit 4"), "{stdout}");
        assert!(!stdout.contains("s3cret"), "{stdout}");
        for file in ["store.sqlite3", "store.sqlite3-wal"] {
            for store in walk(&bench.server())
                .iter()
                .filter(|path| path.ends_with(file))
            {
                let bytes = std::fs::read(store).unwrap();
                assert!(!bytes.windows(6).any(|part| part == b"s3cret"), "{file}");
            }
        }
    }

    fn walk(directory: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(directory).unwrap().flatten();
        entries
            .flat_map(|entry| match entry.path() {
                path if path.is_dir() => walk(&path),
                path => vec![path],
            })
            .collect()
    }

    /// A protected Target asks before every command; where nobody can
    /// answer, it needs `--yes`.
    #[test]
    fn a_protected_target_is_not_entered_without_consent() {
        let bench = Bench::with("protected = true");
        let output = bench.exec(&["app", "echo", "in"]).output().unwrap();
        let (code, stdout, stderr) = parts(&output);
        assert_eq!((code, stdout.as_str()), (Some(125), ""));
        assert!(stderr.contains("pass --yes"), "{stderr}");
        let output = bench.exec(&["--yes", "app", "echo", "in"]).output();
        assert_eq!(parts(&output.unwrap()).1, "in\n");
    }

    /// What a person types by the habit of another tool gets an answer that
    /// helps.
    #[test]
    fn habits_of_other_tools_are_answered() {
        let bench = Bench::new();
        for (args, hint) in [
            (&["-it", "app", "sh"][..], "vsd exec app sh"),
            (&["app", "--user", "root", "sh"], "before the command"),
            (&["app"], "name a command"),
            (&["-o", "json", "app", "true"], "--history"),
        ] {
            let output = bench.exec(args).output().unwrap();
            let (code, stdout, stderr) = parts(&output);
            assert_eq!(code, Some(2), "{args:?}");
            let said = format!("{stdout}{stderr}");
            assert!(said.contains(hint), "{args:?}: {said}");
        }
        let output = bench.run(&["app", "--rm", "ls"]).output().unwrap();
        let (_, _, stderr) = parts(&output);
        assert!(stderr.contains("no option of vsd run"), "{stderr}");
        // `run` has no terminal to offer: `exec` has.
        let output = bench.run(&["-it", "app", "sh"]).output().unwrap();
        let (code, _, stderr) = parts(&output);
        assert_eq!(code, Some(2), "{stderr}");
        assert!(stderr.contains("no terminal and no input"), "{stderr}");
        assert!(stderr.contains("tip: vsd exec app sh"), "{stderr}");
    }

    /// The operation's ID in a line of `vsd`.
    fn operation(text: &str) -> String {
        let word = |word: &&str| word.len() == 36 && word.matches('-').count() == 4;
        let mut words = text.split_whitespace();
        let id = words.find(word);
        id.unwrap_or_else(|| panic!("no operation in {text:?}"))
            .to_owned()
    }

    /// The streams stay apart, a last line without its end is one, and the
    /// exit code is the command's; what fails is told with the way to its
    /// log.
    #[test]
    fn a_command_that_runs_once_prints_and_exits_as_here() {
        let bench = Bench::new();
        let script = "echo one; echo no >&2; printf 'ж\\ttwo'";
        let output = bench.run(&["app", "sh", "-c", script]).output().unwrap();
        let expected = (Some(0), "one\nж\ttwo".to_owned(), "no\n".to_owned());
        assert_eq!(parts(&output), expected);
        let output = bench.run(&["app", "sh", "-c", "exit 7"]).output().unwrap();
        let (code, stdout, stderr) = parts(&output);
        assert_eq!((code, stdout.as_str()), (Some(7), ""));
        let told = "vsd: the command in app exited with 7; its log: vsd operation log ";
        assert!(stderr.starts_with(told), "{stderr}");
        let id = operation(&stderr);
        // Later, the operation tells the same.
        let output = bench.vsd(&["operation", "show", &id, "--wait"]).output();
        let (code, _, stderr) = parts(&output.unwrap());
        assert_eq!(code, Some(3), "{stderr}");
        assert!(
            stderr.starts_with("Error [command_failed]: the command in app"),
            "{stderr}"
        );
        assert!(stderr.contains("exited with 7"), "{stderr}");
        let output = bench.vsd(&["-C", "app", "operation", "list"]).output();
        let (_, stdout, _) = parts(&output.unwrap());
        assert!(stdout.contains("command failed: exited with 7"), "{stdout}");
        // A line longer than a line of the log is still one line, and binary
        // data cannot make another.
        let script = "head -c 200000 /dev/zero | tr '\\0' x; echo";
        let output = bench.run(&["app", "sh", "-c", script]).output().unwrap();
        assert_eq!(parts(&output).1, format!("{}\n", "x".repeat(200_000)));
        let output = bench.run(&["db", "true"]).output().unwrap();
        let (code, _, stderr) = parts(&output);
        assert_eq!(code, Some(125));
        assert!(stderr.contains("no service db; it has app"), "{stderr}");
    }

    /// The version is named, on a terminal before the command runs and later
    /// in the history; a newer Release that is only published is no part of
    /// it, and that is said also where nobody watches.
    #[test]
    fn a_command_that_runs_once_names_its_release() {
        let bench = Bench::new();
        let line = bench.run(&["app", "true"]);
        let line: Vec<_> = std::iter::once(line.get_program())
            .chain(line.get_args())
            .map(|word| word.to_str().unwrap())
            .collect();
        let terminal = bench.vsd(&[]);
        let mut script = Command::new("script");
        script.args(["-qec", &line.join(" "), "/dev/null"]);
        script.current_dir(bench.directory.path());
        script.envs(
            terminal
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        );
        let shown = script.stdin(Stdio::null()).output().unwrap();
        let shown = String::from_utf8(shown.stdout).unwrap();
        assert!(
            shown.starts_with(
                "run of box/main/example-service/web (context) · app · Release 1 (1.0.0)"
            ),
            "{shown}"
        );
        assert!(!shown.contains("newer"), "{shown}");
        let output = bench.vsd(&["-C", "app", "release", "publish"]).output();
        assert!(output.unwrap().status.success());
        let output = bench.run(&["app", "echo", "migrated"]).output().unwrap();
        let (code, stdout, stderr) = parts(&output);
        assert_eq!((code, stdout.as_str()), (Some(0), "migrated\n"));
        assert_eq!(
            stderr,
            "vsd: the command runs in the installed Release 1 (1.0.0); Release 2 (1.0.0) is newer \
             and not deployed here\n"
        );
        let args = ["-C", "app", "operation", "list"];
        let (_, stdout, _) = parts(&bench.vsd(&args).output().unwrap());
        let newest = stdout.lines().nth(1).unwrap();
        assert!(
            newest.contains("run") && newest.contains("#1, Release 1 (1.0.0)"),
            "{stdout}"
        );
        let args = ["--json", "app", "true"];
        let (_, stdout, _) = parts(&bench.run(&args).output().unwrap());
        assert!(
            stdout.contains("\"Ran\": {\n") && stdout.contains("\"sequence\": 1"),
            "{stdout}"
        );
    }

    /// As one document for a script: the outcome alone, with the same exit
    /// code.
    #[test]
    fn a_script_gets_the_outcome_as_a_document() {
        let bench = Bench::new();
        let args = ["--json", "app", "sh", "-c", "echo out"];
        let (code, stdout, _) = parts(&bench.run(&args).output().unwrap());
        assert_eq!(code, Some(0));
        assert!(
            stdout.starts_with('{') && !stdout.contains("out\n"),
            "{stdout}"
        );
        assert!(stdout.contains("\"Exited\": 0"), "{stdout}");
        let args = ["--json", "app", "sh", "-c", "exit 9"];
        let (code, stdout, _) = parts(&bench.run(&args).output().unwrap());
        assert_eq!(code, Some(9));
        assert!(stdout.contains("\"code\": \"command_failed\""), "{stdout}");
        let output = bench.run(&["--no-wait", "app", "sleep", "0.1"]).output();
        let (code, stdout, stderr) = parts(&output.unwrap());
        assert_eq!(code, Some(0), "{stderr}");
        let args = ["-C", "app", "operation", "show", stdout.trim(), "--wait"];
        let output = bench.vsd(&args).output();
        assert_eq!(output.unwrap().status.code(), Some(0));
    }

    /// The time limit ends the command and has an exit code of its own.
    #[test]
    fn a_command_that_runs_too_long_is_ended() {
        let bench = Bench::new();
        let args = [
            "--timeout",
            "1s",
            "app",
            "sh",
            "-c",
            "echo begun; exec sleep 60",
        ];
        let (code, stdout, stderr) = parts(&bench.run(&args).output().unwrap());
        assert_eq!((code, stdout.as_str()), (Some(124), "begun\n"), "{stderr}");
        assert!(stderr.contains("was ended at its time limit"), "{stderr}");
        let output = bench.run(&["--timeout", "0s", "app", "true"]).output();
        assert_eq!(output.unwrap().status.code(), Some(2));
    }

    /// The output comes while the command runs. Ctrl-C and
    /// SIGTERM end the wait and say how to go on; the command ends by itself.
    #[test]
    fn an_interrupted_wait_leaves_the_command_to_its_end() {
        use rustix::process::Signal;
        for signal in [Signal::INT, Signal::TERM] {
            let bench = Bench::new();
            let done = bench.directory.path().join("done");
            let script = format!("echo ready; sleep 2; touch '{}'", done.display());
            let mut command = bench.run(&["app", "sh", "-c", &script]);
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = command.spawn().unwrap();
            let mut ready = [0; 6];
            let stdout = child.stdout.as_mut().unwrap();
            stdout.read_exact(&mut ready).unwrap();
            assert!(!done.exists());
            rustix::process::kill_process(rustix::process::Pid::from_child(&child), signal)
                .unwrap();
            let (code, _, stderr) = parts(&child.wait_with_output().unwrap());
            assert_eq!(code, Some(130), "{stderr}");
            assert!(stderr.contains("--wait"), "{stderr}");
            assert!(!done.exists(), "the wait did not end");
            until("the command did not go on", || done.exists());
        }
    }

    /// A reader that has enough does not change how the command ends.
    #[test]
    fn a_closed_output_does_not_end_a_command_that_runs_once() {
        let bench = Bench::new();
        let script = "for i in 1 2 3; do echo $i; sleep 0.3; done; exit 6";
        let mut command = bench.run(&["app", "sh", "-c", script]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        drop(child.stdout.take());
        let (code, _, stderr) = parts(&child.wait_with_output().unwrap());
        assert_eq!(code, Some(6), "{stderr}");
        assert!(!stderr.contains("not complete"), "{stderr}");
    }

    /// Output that cannot be written is an error, though the command
    /// succeeded, and the way to the whole of it is told.
    #[test]
    fn an_output_that_cannot_be_written_is_an_error() {
        let bench = Bench::new();
        let full = File::options().write(true).open("/dev/full").unwrap();
        let mut command = bench.run(&["app", "echo", "lost"]);
        let (code, _, stderr) = parts(&command.stdout(full).output().unwrap());
        assert_eq!(code, Some(125), "{stderr}");
        assert!(stderr.contains("not complete here"), "{stderr}");
        assert!(stderr.contains("vsd operation log "), "{stderr}");
    }

    /// A reader that stays and reads nothing does not hold Ctrl-C, neither
    /// while the command runs nor when it has ended.
    #[test]
    fn a_reader_that_stops_reading_does_not_hold_ctrl_c() {
        for (name, to, then) in [
            ("runs", 1, "sleep 3"),
            ("ended", 1, "true"),
            ("errors", 2, "sleep 3"),
            ("both", 1, "echo no >&2; sleep 3"),
        ] {
            // The command of the case before may still run.
            let bench = Bench::new();
            let printed = bench.directory.path().join(name);
            let script = format!(
                "head -c 300000 /dev/zero | tr '\\0' x >&{to}; touch '{}'; {then}",
                printed.display()
            );
            let mut command = bench.run(&["app", "sh", "-c", &script]);
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = command.spawn().unwrap();
            // The pipe is full long before all of it is written.
            until("the command did not print", || printed.exists());
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!(child.try_wait().unwrap(), None, "{name}");
            let pid = rustix::process::Pid::from_child(&child);
            rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("{name}: the wait did not end");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(child.wait().unwrap().code(), Some(130), "{name}");
        }
    }

    /// The person's side of a new terminal, and the side for `vsd`.
    fn terminal(rows: u16, columns: u16) -> (File, File) {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        let user = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&user).unwrap();
        unlockpt(&user).unwrap();
        let name = ptsname(&user, Vec::new()).unwrap();
        let side = File::options()
            .read(true)
            .write(true)
            .open(name.to_str().unwrap())
            .unwrap();
        resize(&side, rows, columns);
        (user.into(), side)
    }

    fn resize(terminal: &File, rows: u16, columns: u16) {
        let size = rustix::termios::Winsize {
            ws_row: rows,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        rustix::termios::tcsetwinsize(terminal, size).unwrap();
    }

    /// What the person sees, read on a thread of its own: a terminal the test
    /// itself holds open never ends.
    fn screen(user: &File) -> Receiver<String> {
        let mut user = user.try_clone().unwrap();
        let (sender, screen) = channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(read @ 1..) = user.read(&mut buffer) {
                let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                if sender.send(text).is_err() {
                    break;
                }
            }
        });
        screen
    }

    /// Read what the person sees until it holds `text`.
    fn see(screen: &Receiver<String>, child: &mut Child, seen: &mut String, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !seen.contains(text) {
            let left = deadline.checked_duration_since(Instant::now());
            let Some(more) = left.and_then(|left| screen.recv_timeout(left).ok()) else {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{text:?} never came: {seen:?}");
            };
            seen.push_str(&more);
        }
    }

    /// On a terminal the command has one of the same size that follows it,
    /// its keys go there one by one, and the person's terminal is as it was
    /// afterwards.
    #[test]
    fn a_terminal_is_carried_and_given_back() {
        let bench = Bench::new();
        let (mut user, side) = terminal(33, 99);
        let before = rustix::termios::tcgetattr(&side).unwrap();
        let script = "test -t 0 && test -t 1 && test -t 2 && stty size; \
                      stty -icanon -echo; echo ready; key=$(head -c 1); echo \"key $key\"; \
                      trap 'stty size; exit 5' WINCH; echo sized; while :; do sleep 0.05; done";
        let mut child = bench
            .exec(&["app", "sh", "-c", script])
            .stdin(side.try_clone().unwrap())
            .stdout(side.try_clone().unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (mut seen, screen) = (String::new(), screen(&user));
        see(&screen, &mut child, &mut seen, "ready");
        assert!(seen.contains("33 99"), "{seen}");
        // One key without a line's end is enough: Ctrl-C is a key as well.
        user.write_all(b"q").unwrap();
        see(&screen, &mut child, &mut seen, "key q");
        see(&screen, &mut child, &mut seen, "sized");
        resize(&side, 40, 120);
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&child),
            rustix::process::Signal::WINCH,
        )
        .unwrap();
        see(&screen, &mut child, &mut seen, "40 120");
        assert_eq!(child.wait().unwrap().code(), Some(5));
        let after = rustix::termios::tcgetattr(&side).unwrap();
        assert_eq!(after.local_modes, before.local_modes);
        assert_eq!(after.input_modes, before.input_modes);
        assert_eq!(after.output_modes, before.output_modes);
    }
}
