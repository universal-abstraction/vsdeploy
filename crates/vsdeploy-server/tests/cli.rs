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

#[test]
fn store_names_are_checked_before_anything_runs() {
    let output = Command::new(env!("CARGO_BIN_EXE_vsd-server"))
        .args(["store", "show", "Not-A-Name"])
        .output()
        .expect("run vsd-server");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid Store name"));
}
