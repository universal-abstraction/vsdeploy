//! The binary reports its version for the client's compatibility check.

use std::process::Command;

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

/// `vsd server install` tells by this code that an uploaded build does not
/// know `prepare`, and by 1 that the host does not have the account.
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
fn prepare_answers_any_user_about_an_account_that_exists() {
    let prepare = |account: &str| {
        Command::new(env!("CARGO_BIN_EXE_vsd-server"))
            .args(["prepare", "--account", account])
            .output()
            .expect("run vsd-server")
    };
    let output = prepare("root");
    assert!(output.status.success(), "{output:?}");
    let answer: vsdeploy_protocol::HostPreparation =
        serde_json::from_slice(&output.stdout).expect("one JSON document");
    assert_eq!(answer.in_place.len() + answer.commands.len(), 1);
    let output = prepare("no-such-account");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(String::from_utf8_lossy(&output.stderr).contains("no-such-account"));
}
