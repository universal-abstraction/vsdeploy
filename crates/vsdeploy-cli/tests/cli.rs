//! The binary outside a Project: commands that do not need one still work.

use std::process::Command;

/// `operation show` outside a Project looks among this machine's tickets
/// instead of failing to find a Project.
#[test]
fn operation_show_outside_a_project_looks_at_the_tickets() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let output = Command::new(env!("CARGO_BIN_EXE_vsd"))
        .args(["operation", "show", "0123abcd", "--json"])
        .current_dir(directory.path())
        .env("XDG_STATE_HOME", directory.path())
        .env_remove("VSDEPLOY_PROJECT")
        .output()
        .expect("run vsd");
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains(r#""code": "ticket""#), "{stdout}");
    assert!(stdout.contains("no ticket of this machine"), "{stdout}");
}

#[test]
fn outside_project_show_and_cancel_reject_a_ticket_for_another_target() {
    use vsdeploy_domain::{
        InstallationId, OperationId, ProjectId, StoreId, Timestamp, operation::command::Start,
    };
    use vsdeploy_protocol::Submission;
    use vsdeploy_workspace::ticket::{Ticket, Tickets};

    let directory = tempfile::tempdir().unwrap();
    let submission = Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(ProjectId::generate()),
        request: Start {
            installation: InstallationId::generate(),
        }
        .into(),
    };
    let ticket = Ticket::new(
        &submission,
        "box/main".parse().unwrap(),
        StoreId::generate(),
        Timestamp::from_unix_millis(0),
    )
    .unwrap();
    Tickets::new(directory.path()).save(&ticket).unwrap();

    for action in ["show", "cancel"] {
        let output = Command::new(env!("CARGO_BIN_EXE_vsd"))
            .args([
                "operation",
                action,
                &ticket.operation.to_string(),
                "-t",
                "box/staging",
                "--json",
            ])
            .current_dir(directory.path())
            .env("XDG_STATE_HOME", directory.path())
            .env("XDG_CONFIG_HOME", directory.path())
            .env_remove("VSDEPLOY_PROJECT")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains("the ticket names Target box/main, but -t names box/staging"),
            "{action}: {stdout}"
        );
    }
}

/// Outside a Project and without a Target, `version` is the client's alone,
/// and a command of the working copy says that there is none.
#[test]
fn version_needs_no_project_and_context_needs_one() {
    let directory = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vsd"))
            .args(args)
            .current_dir(directory.path())
            .env("XDG_STATE_HOME", directory.path())
            .env("XDG_CONFIG_HOME", directory.path())
            .env_remove("VSD_TARGET")
            .env_remove("VSD_INSTALLATION")
            .output()
            .unwrap()
    };
    let version = run(&["version"]);
    assert!(version.status.success());
    let stdout = String::from_utf8(version.stdout).unwrap();
    assert_eq!(
        stdout,
        format!(
            "vsd {} (protocol {})\n",
            env!("CARGO_PKG_VERSION"),
            vsdeploy_protocol::PROTOCOL
        )
    );
    let context = run(&["context"]);
    assert_eq!(context.status.code(), Some(1));
    let stderr = String::from_utf8(context.stderr).unwrap();
    assert!(stderr.starts_with("Error [project_discovery]:"), "{stderr}");
    // `-C` names a directory that must exist.
    let missing = run(&["-C", "missing", "context"]);
    let stderr = String::from_utf8(missing.stderr).unwrap();
    assert!(
        stderr.starts_with("Error [local_io]: cannot change into missing:"),
        "{stderr}"
    );
}

/// The call `install.sh` makes only prints: outside a Project, with no Target and no
/// profile, with no program to start (so no `ssh`), and without writing
/// anything where a person's settings and state are kept.
#[test]
fn the_completion_scripts_are_printed_and_nothing_is_touched() {
    /// What is in `directory`: nothing, not even an empty directory, when
    /// the command wrote nothing.
    fn entries(directory: &std::path::Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }
    let directory = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vsd"))
            .args(args)
            .current_dir(directory.path())
            .env_clear()
            .env("PATH", directory.path())
            .env("HOME", directory.path())
            .env("XDG_CONFIG_HOME", directory.path().join("config"))
            .env("XDG_STATE_HOME", directory.path().join("state"))
            .env("XDG_DATA_HOME", directory.path().join("data"))
            .output()
            .unwrap()
    };
    for (shell, mark) in [
        ("bash", "complete -F _vsd "),
        ("zsh", "#compdef vsd\n"),
        ("fish", "complete -c vsd "),
    ] {
        let output = run(&["__completions", shell]);
        assert!(output.status.success(), "{shell}: {output:?}");
        assert!(output.stderr.is_empty(), "{shell}: {output:?}");
        let script = String::from_utf8(output.stdout).unwrap();
        assert!(script.contains(mark), "{shell}: {script}");
        // The script is this binary's own command tree.
        for word in ["deploy", "rollback", "no-wait"] {
            assert!(script.contains(word), "{shell}: {word}");
        }
    }
    assert_eq!(entries(directory.path()), Vec::<std::path::PathBuf>::new());

    for args in [
        ["__completions", "powershell"].as_slice(),
        &["__completions"],
        &["__completions", "bash", "zsh"],
        // It is no command a person types.
        &["completions", "bash"],
    ] {
        let output = run(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(entries(directory.path()), Vec::<std::path::PathBuf>::new());
    }
}

/// Run `vsd` with standard output or standard error whose reader is gone.
fn without_reader(args: &[&str], closed: Closed) -> std::io::Result<std::process::Output> {
    let directory = tempfile::tempdir()?;
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let mut command = Command::new(env!("CARGO_BIN_EXE_vsd"));
    command
        .args(args)
        .current_dir(directory.path())
        .env("XDG_CONFIG_HOME", directory.path())
        .env("XDG_STATE_HOME", directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    match closed {
        Closed::Stdout => command.stdout(writer),
        Closed::Stderr => command.stderr(writer),
    };
    command
        .spawn()
        .and_then(std::process::Child::wait_with_output)
}

#[derive(Clone, Copy)]
enum Closed {
    Stdout,
    Stderr,
}

/// `vsd … | head -1`: the reader has what it wanted, so nothing is said, and
/// the exit code is the one of any program in such a pipe.
#[test]
fn a_reader_that_is_gone_ends_the_command_quietly() {
    for args in [
        ["remote", "list"].as_slice(),
        &["remote", "list", "-o", "json"],
        &["remote", "example"],
        &["__completions", "bash"],
    ] {
        let output = without_reader(args, Closed::Stdout).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(141), "{args:?}: {stderr}");
        assert_eq!(stderr, "", "{args:?}");
    }
    // A command that failed for another reason keeps its own exit code.
    for (failed, code) in [
        (["operation", "show", "0123abcd", "--json"], 1),
        (["operation", "show", "--unknown", "--json"], 2),
    ] {
        let output = without_reader(&failed, Closed::Stdout).unwrap();
        assert_eq!(output.status.code(), Some(code), "{failed:?}");
    }
}

/// Notes and progress go to standard error; nobody reading them is no
/// reason to stop in the middle of a change.
#[test]
fn a_closed_standard_error_changes_nothing() {
    let output = without_reader(&["operation", "show", "0123abcd"], Closed::Stderr).unwrap();
    assert_eq!(output.status.code(), Some(1));
}

/// The bash script asks the binary for a name, quotes it for the line, and
/// completes everything else by itself; no server is reached.
#[test]
fn tab_completes_an_address_from_what_this_machine_knows() {
    use vsdeploy_domain::{ProjectId, StoreId};
    use vsdeploy_workspace::names::{KnownProject, Names};

    const DRIVER: &str = r#"
source <(vsd __completions bash)
complete_line() {
    COMP_LINE=$1 COMP_POINT=${#1} COMPREPLY=()
    _vsd vsd "$2" "" 2>/dev/null
    printf '%s\n' "${COMPREPLY[@]}" --
}
complete_line 'vsd restart ' ''
complete_line 'vsd restart My\ s' 'My\ s'
complete_line 'vsd restart "My s' 'My s'
complete_line 'vsd restart --target=b' b
COMP_WORDS=(vsd rest) COMP_CWORD=1
complete_line 'vsd rest' rest
"#;
    let directory = tempfile::tempdir().unwrap();
    let store = StoreId::generate();
    let remotes = directory.path().join("vsdeploy/remotes");
    std::fs::create_dir_all(&remotes).unwrap();
    let profile = format!(
        "schema = 2\n[connection]\nhost = \"box.invalid\"\n[access]\nmode = \"direct\"\n\
         [server]\nbinary = \"/usr/bin/vsd-server\"\n[stores.main]\nid = \"{store}\"\n"
    );
    std::fs::write(remotes.join("box.toml"), profile).unwrap();
    let project = |name: &str| KnownProject {
        id: ProjectId::generate(),
        name: name.parse().unwrap(),
        installations: vec!["web".parse().unwrap()],
    };
    let projects = [project("app"), project("My site")];
    Names::new(directory.path()).whole(&"box/main".parse().unwrap(), store, &projects);
    let vsd = std::path::Path::new(env!("CARGO_BIN_EXE_vsd"));
    let path = std::env::var("PATH").unwrap();
    let output = Command::new("bash")
        .args(["--norc", "--noprofile", "-c", DRIVER])
        .current_dir(directory.path())
        .env(
            "PATH",
            format!("{}:{path}", vsd.parent().unwrap().display()),
        )
        .env("XDG_CONFIG_HOME", directory.path())
        .env("XDG_STATE_HOME", directory.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let offered: Vec<Vec<&str>> = stdout
        .split("--\n")
        .map(|names| names.lines().collect())
        .collect();
    assert_eq!(
        offered[..5],
        [
            vec!["My\\ site/web", "app/web"],
            vec!["My\\ site/web"],
            vec!["My site/web"],
            vec!["box/main"],
            vec!["restart"],
        ]
    );
}
