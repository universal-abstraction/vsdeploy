//! The process runner against real processes. These tests live in their own
//! test binary: they fork, and a fork while another test holds a workspace
//! lock briefly shares that lock with the child until it execs, which the
//! lock tests of the library must not see.

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };
    use vsdeploy_backend::{NativeCommand, RunError, RuntimeAccount, Work};
    use vsdeploy_domain::{OperationId, StoreName, Timestamp, manifest::BackendKind};
    use vsdeploy_server_core::{
        process::{CancelSignal, NeverCancelled, ProcessWork},
        store::{Store, StoresDir},
    };

    struct Flag(Cell<bool>);
    impl CancelSignal for Flag {
        fn requested(&self) -> bool {
            self.0.get()
        }
    }

    struct Setup {
        home: tempfile::TempDir,
        store: Store,
        operation: OperationId,
        account: RuntimeAccount,
    }
    impl Setup {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let stores = StoresDir::of_home(home.path());
            let name = StoreName::new("main").unwrap();
            let created = Timestamp::from_unix_millis(1);
            Store::init(&stores, &name, BackendKind::PodmanQuadlet, created).unwrap();
            let store = Store::open(&stores, &name).unwrap();
            let account = RuntimeAccount {
                name: "vsd".to_owned(),
                uid: 1000,
                home: home.path().to_path_buf(),
            };
            Self {
                home,
                store,
                operation: OperationId::generate(),
                account,
            }
        }
        fn work<'a>(&self, cancel: &'a dyn CancelSignal) -> ProcessWork<'a> {
            let root = self.store.root();
            ProcessWork::for_operation(&self.account, root, self.operation, cancel)
                .unwrap()
                .with_grace(Duration::from_millis(500))
        }
        fn log(&self) -> Vec<String> {
            let path = self
                .store
                .root()
                .path()
                .join(format!("logs/{}.log", self.operation));
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| line[25..].to_owned())
                .collect()
        }
    }

    #[test]
    fn a_listen_tells_whether_an_address_is_free() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = holder.local_addr().unwrap();
        let every = std::net::SocketAddr::new([0, 0, 0, 0].into(), address.port());
        for held in [address, every] {
            let error = work.try_listen(held).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        }
        let other = std::net::SocketAddr::new([127, 0, 0, 2].into(), address.port());
        work.try_listen(other).unwrap();
    }

    fn shell(script: &str) -> NativeCommand {
        NativeCommand::new("/bin/sh").arg("-c").arg(script)
    }

    #[test]
    fn output_goes_to_the_log_and_the_exit_code_is_returned() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let completed = work.run(&shell("echo out; echo err >&2; exit 3")).unwrap();
        assert_eq!(completed.code, Some(3));
        let left = completed.output;
        assert!(left.is_empty(), "{left:?}");
        work.note("a note");
        let log = setup.log();
        assert_eq!(log[0], "$ /bin/sh -c 'echo out; echo err >&2; exit 3'");
        assert!(log.contains(&"| out".to_owned()), "{log:?}");
        assert!(log.contains(&"| err".to_owned()), "{log:?}");
        assert!(log[log.len() - 2].starts_with("exit 3 after "), "{log:?}");
        assert_eq!(log[log.len() - 1], "a note");
    }

    #[test]
    fn captured_output_is_returned_instead_of_logged_and_bounded() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let completed = work
            .run(&shell("printf captured; echo logged >&2").capture_output())
            .unwrap();
        assert_eq!(completed.output, b"captured");
        let log = setup.log();
        let output: Vec<_> = log.iter().filter(|line| line.starts_with("| ")).collect();
        assert_eq!(output, ["| logged"], "{log:?}");

        let too_much = shell("head -c 1100000 /dev/zero; sleep 30").capture_output();
        let started = Instant::now();
        assert_eq!(work.run(&too_much).unwrap_err(), RunError::OutputTooLarge);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A command that is done before anyone looks at it is held to the same
    /// limit: a list cut short must not read as a whole one.
    #[test]
    fn a_quick_command_that_prints_too_much_fails_as_well() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let quick = shell("head -c 3000000 /dev/zero").capture_output();
        assert_eq!(work.run(&quick).unwrap_err(), RunError::OutputTooLarge);
        let within = shell("head -c 3000000 /dev/zero")
            .capture_output()
            .capture_limit(3_000_000);
        assert_eq!(work.run(&within).unwrap().output.len(), 3_000_000);
    }

    /// What was read is not known to be everything while a process that left
    /// the group holds the pipe; an empty answer would read as "nothing".
    #[test]
    fn captured_output_held_open_from_outside_the_group_is_an_error() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let held = shell("setsid sleep 8 & sleep 0.3; echo hello");
        let started = Instant::now();
        let error = work.run(&held.clone().capture_output()).unwrap_err();
        assert_eq!(error, RunError::OutputIncomplete);
        assert!(started.elapsed() < Duration::from_secs(8));
        // Logged output answers nothing, so the command still completes.
        assert!(work.run(&held).unwrap().success());
    }

    #[test]
    fn a_command_that_never_stops_printing_meets_its_limit_and_a_cancel() {
        let setup = Setup::new();
        let endless = NativeCommand::new("yes").timeout(Duration::from_millis(500));
        let started = Instant::now();
        let mut work = setup.work(&NeverCancelled);
        assert_eq!(work.run(&endless).unwrap_err(), RunError::TimedOut);
        let cancel = Flag(Cell::new(true));
        let mut work = setup.work(&cancel);
        let endless = endless.timeout(Duration::from_mins(1));
        assert_eq!(work.run(&endless).unwrap_err(), RunError::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn commands_see_only_the_minimal_environment_and_the_backends_variables() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let command = NativeCommand::new("/usr/bin/env")
            .env("XDG_RUNTIME_DIR", "/run/user/1000")
            .capture_output();
        let output = String::from_utf8(work.run(&command).unwrap().output).unwrap();
        let mut names: Vec<_> = output
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["HOME", "LANG", "LOGNAME", "PATH", "USER", "XDG_RUNTIME_DIR"]
        );
        let pwd = work
            .run(&NativeCommand::new("/bin/pwd").capture_output())
            .unwrap();
        assert_eq!(
            String::from_utf8(pwd.output).unwrap().trim(),
            setup.store.root().path().to_str().unwrap()
        );
    }

    #[test]
    fn a_time_limit_stops_the_whole_group() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let marker = setup.home.path().join("survivor");
        let script = format!("(sleep 2; touch {}) & sleep 30", marker.display());
        let started = Instant::now();
        let error = work
            .run(&shell(&script).timeout(Duration::from_millis(300)))
            .unwrap_err();
        assert_eq!(error, RunError::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_secs(3));
        assert!(!marker.exists(), "a process of the group survived");
        assert!(
            setup
                .log()
                .contains(&"stopping the command: the time limit passed".to_owned())
        );
    }

    #[test]
    fn a_cancel_request_terminates_and_then_kills_a_group_that_ignores_it() {
        let setup = Setup::new();
        let flag = Flag(Cell::new(true));
        let mut work = setup.work(&flag);
        let started = Instant::now();
        let error = work.run(&shell("trap '' TERM; sleep 30")).unwrap_err();
        assert_eq!(error, RunError::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// The cleanup after a cancel runs while the request still stands; its
    /// time limit holds.
    #[test]
    fn a_cancel_request_does_not_stop_a_command_that_runs_despite_it() {
        let setup = Setup::new();
        let flag = Flag(Cell::new(true));
        let mut work = setup.work(&flag);
        let cleanup = shell("sleep 1; exit 3").despite_cancel();
        assert_eq!(work.run(&cleanup).unwrap().code, Some(3));
        let endless = shell("sleep 30").despite_cancel();
        let error = work.run(&endless.timeout(Duration::from_millis(100)));
        assert_eq!(error.unwrap_err(), RunError::TimedOut);
    }

    #[test]
    fn a_group_left_behind_by_a_finished_command_is_killed() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let started = Instant::now();
        let completed = work.run(&shell("sleep 30 & echo started")).unwrap();
        assert_eq!(completed.code, Some(0));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_program_that_cannot_start_is_reported_and_logged() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let error = work
            .run(&NativeCommand::new("/nonexistent/program"))
            .unwrap_err();
        assert!(matches!(error, RunError::Start(_)), "{error}");
        assert!(setup.log()[1].starts_with("cannot start /nonexistent/program"));
    }

    #[test]
    fn a_tail_capture_keeps_the_newest_bytes_and_says_it_dropped_some() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let over = vsdeploy_backend::CAPTURE_MAX_BYTES + 10;
        let command = NativeCommand::new("sh")
            .args(["-c", &format!("head -c {over} /dev/zero; printf END")])
            .capture_tail();
        let completed = work.run(&command).unwrap();
        assert!(completed.success() && completed.truncated);
        assert_eq!(completed.output.len(), vsdeploy_backend::CAPTURE_MAX_BYTES);
        assert!(completed.output.ends_with(b"END"));
        let short = work
            .run(&NativeCommand::new("printf").arg("small").capture_tail())
            .unwrap();
        assert_eq!(
            (short.output.as_slice(), short.truncated),
            (&b"small"[..], false)
        );
        assert!(
            !setup.log().iter().any(|line| line.ends_with("| small")),
            "captured output never enters the log"
        );
    }

    #[test]
    fn a_log_tail_keeps_the_newest_lines_of_both_streams() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        // Standard error first, then enough standard output to push the
        // oldest lines out; the two streams are read by separate threads, so
        // only the order within each stream is certain.
        let command = NativeCommand::new("sh")
            .args(["-c", "echo 'the password is the example' >&2; seq 1 200"])
            .keep_log_tail(64);
        let completed = work.run(&command).unwrap();
        let tail = &completed.log_tail;
        assert!(tail.len() <= 64, "{tail:?}");
        assert!(completed.log_tail_cut, "earlier lines were dropped");
        assert!(
            tail.ends_with("200\n") || tail.ends_with("example\n"),
            "{tail:?}"
        );
        assert!(!tail.contains("\n1\n"), "older lines go: {tail:?}");
        let both = NativeCommand::new("sh")
            .args(["-c", "echo out; echo err >&2"])
            .keep_log_tail(64);
        let short = work.run(&both).unwrap();
        assert!(!short.log_tail_cut);
        assert!(
            short.log_tail.contains("out\n") && short.log_tail.contains("err\n"),
            "{:?}",
            short.log_tail
        );
        assert!(setup.log().iter().any(|line| line.ends_with("| 200")));
        let plain = work.run(&NativeCommand::new("echo").arg("x")).unwrap();
        assert!(plain.log_tail.is_empty(), "nothing is kept unless asked");
    }

    /// A check that hangs keeps what it printed until its time limit (D40).
    #[test]
    fn a_command_may_complete_at_its_time_limit_with_its_output() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let command = shell("echo 'waiting for the database'; sleep 30")
            .timeout(Duration::from_millis(500))
            .keep_log_tail(64)
            .complete_on_timeout();
        let completed = work.run(&command).unwrap();
        assert!(completed.timed_out && completed.code.is_none());
        assert_eq!(completed.log_tail, "waiting for the database\n");
        assert!(completed.elapsed < Duration::from_secs(15));
    }

    #[test]
    fn a_wait_sleeps_and_a_cancel_ends_it() {
        let setup = Setup::new();
        let mut work = setup.work(&NeverCancelled);
        let started = Instant::now();
        work.wait(Duration::from_millis(200)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(200));
        let cancel = Flag(Cell::new(true));
        let mut work = setup.work(&cancel);
        let started = Instant::now();
        assert_eq!(work.wait(Duration::from_secs(30)), Err(RunError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
