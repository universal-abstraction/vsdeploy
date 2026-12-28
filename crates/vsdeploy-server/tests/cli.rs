//! The binary reports its version for the client's compatibility check.

use std::process::Command;
use vsdeploy_protocol::PrepareAnswer;

#[test]
fn version_names_the_package_and_the_protocol() {
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .arg("--version")
        .output()
        .expect("run vsd-server");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf-8"),
        format!(
            "{} protocol {}\n",
            env!("CARGO_PKG_VERSION"),
            vsdeploy_protocol::PROTOCOL
        )
    );
}

#[test]
fn unknown_arguments_are_refused() {
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .arg("--stdio")
        .output()
        .expect("run vsd-server");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn an_unknown_command_ends_with_the_code_of_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .args(["no-such-command", "--account", "root"])
        .output()
        .expect("run vsd-server");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn store_names_are_checked_before_anything_runs() {
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .args(["store", "show", "Not-A-Name"])
        .output()
        .expect("run vsd-server");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid Store name"));
}

/// Whoever runs the tests, root included: `prepare` serves no Store.
#[test]
fn prepare_answers_any_user_about_any_account() {
    let prepare = |account: &str| {
        Command::new(env!("CARGO_BIN_EXE_vsd-server"))
            .args(["prepare", "--account", account])
            .output()
            .expect("run vsd-server")
    };
    let answer = |account: &str| -> PrepareAnswer {
        let output = prepare(account);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        serde_json::from_slice(&output.stdout).expect("one JSON document")
    };
    let PrepareAnswer::Ready(root) = answer("root") else {
        panic!("root is an account of every host");
    };
    assert_eq!(root.in_place.len() + root.commands.len(), 1);
    assert_eq!(answer("no-such-account"), PrepareAnswer::NoAccount);
}

/// A connection that breaks at the end of a command leaves an error, not a
/// panic that reads like a crash of the server.
#[test]
fn an_answer_nobody_reads_is_no_panic() {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .args(["prepare", "--account", "no-such-account"])
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(std::process::Child::wait_with_output)
        .expect("run vsd-server");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("vsd-server: cannot print the answer"),
        "{stderr}"
    );
}
