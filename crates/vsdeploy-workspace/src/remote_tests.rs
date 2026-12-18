use crate::{
    StoreId, StoreName, WorkspaceError,
    remote::{Remote, RemoteError, Remotes},
    testing::fixture_profile,
};
use vsdeploy_client::transport::Access;

/// The code a front end reports for a profile's error.
fn code(error: RemoteError) -> String {
    WorkspaceError::from(error).code().to_owned()
}

fn profile() -> String {
    fixture_profile(StoreId::generate())
}

/// The fixture profile with the line starting with `line` replaced.
fn replaced(line: &str, replacement: &str) -> String {
    let original = profile();
    let text: Vec<&str> = original
        .lines()
        .map(|current| {
            if current.starts_with(line) {
                replacement
            } else {
                current
            }
        })
        .collect();
    assert!(text.contains(&replacement), "{line} not found");
    text.join("\n")
}

/// The fixture profile with one line replaced is refused, naming `field`.
fn assert_refused(line: &str, replacement: &str, field: &str) {
    let error = Remote::parse(&replaced(line, replacement)).unwrap_err();
    assert!(error.to_string().contains(field), "{field}: {error}");
    assert_eq!(code(error), "invalid_input");
}

#[test]
fn the_example_profile_reads_as_sudo_through_an_ssh_host() {
    let store = StoreId::generate();
    let remote = Remote::parse(&fixture_profile(store)).unwrap();
    let connection = remote.connection();
    assert_eq!(connection.host.as_str(), "unused.invalid");
    assert_eq!(
        (&connection.user, connection.port, &connection.identity_file),
        (&None, None, &None)
    );
    assert_eq!(connection.ssh_config, None);
    assert!(
        matches!(remote.access(), Access::Sudo { runtime_user } if runtime_user.as_str() == "runtime")
    );
    assert_eq!(remote.server(), "/usr/local/bin/vsd-server");
    let main = StoreName::new("main").unwrap();
    let listed = remote.store(&main).unwrap();
    assert_eq!((listed.id, listed.protected), (store, false));
    assert_eq!(remote.stores().len(), 1);
}

#[test]
fn stores_are_listed_by_name_and_an_unlisted_one_is_refused() {
    let text = include_str!("../../../profiles/remote.example.toml");
    let bare = Remote::parse(text).unwrap();
    assert!(
        bare.stores().is_empty(),
        "a profile without stores allows only bootstrap"
    );
    let main = StoreName::new("main").unwrap();
    let error = bare.store(&main).unwrap_err();
    assert!(error.to_string().contains("[stores.main]"), "{error}");
    assert_eq!(code(error), "store_unknown");
    let (a, b) = (StoreId::generate(), StoreId::generate());
    let two = format!(
        "{text}\n[stores.main]\nid = \"{a}\"\nprotected = true\n[stores.team-b]\nid = \"{b}\"\n"
    );
    let remote = Remote::parse(&two).unwrap();
    let main = remote.store(&main).unwrap();
    assert_eq!(
        (main.id, main.protected),
        (a, true),
        "D31: a protected Target"
    );
    let other = remote.store(&StoreName::new("team-b").unwrap()).unwrap();
    assert_eq!((other.id, other.protected), (b, false));
    for broken in [
        format!("{text}\n[stores.Main]\nid = \"{a}\"\n"),
        format!("{text}\n[stores.main]\n"),
        format!("{text}\n[stores.main]\nid = \"{a}\"\nroot = \"/srv\"\n"),
    ] {
        assert_eq!(
            code(Remote::parse(&broken).unwrap_err()),
            "invalid_input",
            "{broken}"
        );
    }
}

#[test]
fn other_schemas_are_refused_before_their_fields_are_read() {
    let legacy = "schema = 1\n[executor]\nkind = \"python-zipapp\"\n";
    let error = Remote::parse(legacy).unwrap_err();
    assert!(error.to_string().contains("schema 1"), "{error}");
    assert_eq!(code(error), "invalid_input");
}

#[test]
fn connection_rules_keep_options_and_login_users_out_of_the_destination() {
    for host in ["", "-oProxyCommand=x", ".hidden", "user@host", "bad host"] {
        assert_refused("host = ", &format!("host = \"{host}\""), "connection.host");
    }
    assert_refused(
        "host = ",
        &format!("host = \"{}\"", "a".repeat(256)),
        "connection.host",
    );
    for host in ["192.0.2.1", "2001:db8::1", "my_vm"] {
        assert!(Remote::parse(&replaced("host = ", &format!("host = \"{host}\""))).is_ok());
    }
    for user in ["-x", "9lives", "", "with space", "a@b"] {
        assert_refused("# user", &format!("user = \"{user}\""), "connection.user");
    }
    assert_refused("# port", "port = 0", "connection.port");
    for field in ["ssh_config", "identity_file"] {
        for path in ["relative", "/", "/a/", "/a/../b", "/a\\nb"] {
            assert_refused(
                &format!("# {field}"),
                &format!("{field} = \"{path}\""),
                &format!("connection.{field}"),
            );
        }
    }
}

#[test]
fn access_and_server_rules_apply() {
    for user in ["root", "-x", "9lives", "", "with space"] {
        assert_refused(
            "runtime_user = ",
            &format!("runtime_user = \"{user}\""),
            "access.runtime_user",
        );
    }
    assert_refused(
        "runtime_user = ",
        &format!("runtime_user = \"{}\"", "a".repeat(33)),
        "access.runtime_user",
    );
    for binary in ["vsd-server", "/usr/../bin/vsd-server", "/usr//bin/x"] {
        assert_refused(
            "binary = ",
            &format!("binary = \"{binary}\""),
            "server.binary",
        );
    }
}

#[test]
fn unknown_fields_and_modes_are_refused() {
    for (line, replacement) in [
        ("mode = ", "mode = \"direct\""),
        ("host = ", "host = \"h\"\ntimeout = 900"),
        (
            "binary = ",
            "binary = \"/b\"\npython = \"/usr/bin/python3\"",
        ),
    ] {
        let error = Remote::parse(&replaced(line, replacement)).unwrap_err();
        assert!(error.to_string().contains("unknown"), "{error}");
        assert_eq!(code(error), "invalid_input", "{replacement}");
    }
}

#[test]
fn profile_errors_retain_path_and_parser_causes_without_dumping_input() {
    use std::error::Error;
    let root = tempfile::tempdir().unwrap();
    let remotes = Remotes::new(root.path());
    let name = "remote".parse().unwrap();
    let path = remotes.path(&name);
    let missing = WorkspaceError::from(remotes.load(&name).unwrap_err());
    assert_eq!(missing.code(), "remote_missing");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "private_value = 'not-for-display'\n[connection\n").unwrap();
    let error = WorkspaceError::from(remotes.load(&name).unwrap_err());
    assert_eq!(error.code(), "remote_invalid");
    let display = error.to_string();
    assert!(display.contains(path.to_str().unwrap()));
    assert!(
        display.contains("line") && display.contains("column"),
        "{display}"
    );
    assert!(!display.contains("not-for-display"));
    let mut source = error.source();
    let mut found_parser = false;
    while let Some(cause) = source {
        found_parser |= cause.is::<toml::de::Error>() || cause.is::<Box<toml::de::Error>>();
        source = cause.source();
    }
    assert!(found_parser);
}

#[test]
fn direct_access_logs_in_as_the_runtime_account_and_never_as_root() {
    let text = include_str!("../../../profiles/remote.example.toml");
    let direct = text.replace(
        "mode = \"sudo\"\nruntime_user = \"vsd\"",
        "mode = \"direct\"",
    );
    let remote = Remote::parse(&direct).unwrap();
    assert_eq!(remote.access(), &Access::Direct);
    assert_eq!(
        remote.launch().words(&["session"]),
        ["/usr/local/bin/vsd-server", "session"]
    );
    let root = direct.replace("# user = \"operator\"", "user = \"root\"");
    assert!(Remote::parse(&root).is_err());
    let extra = direct.replace(
        "mode = \"direct\"",
        "mode = \"direct\"\nruntime_user = \"vsd\"",
    );
    assert!(Remote::parse(&extra).is_err());
}
