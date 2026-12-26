use super::*;
use std::collections::BTreeMap;

fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}

/// `app` with two ports, on network `edge` as `vikunja`.
fn view(values: &str) -> SettingsView {
    let ports = BTreeMap::from([(name("http"), 3456), (name("admin"), 9090)]);
    let networks = BTreeMap::from([(name("edge"), BTreeSet::from([name("vikunja")]))]);
    SettingsView {
        values: parse(values).unwrap(),
        waiting: SettingsChange::default(),
        declared: DeclaredSettings {
            ports: BTreeMap::from([(name("app"), ports)]),
            networks: BTreeMap::from([(name("app"), networks)]),
        },
        release: Some(vsdeploy_domain::ReleaseSequence::FIRST),
        delivered: None,
    }
}

fn on() -> InstallationOn {
    InstallationOn {
        target: "box/main".parse().unwrap(),
        name: "web".parse().unwrap(),
    }
}

const DECIDED: &str = "[ports.app]\nhttp = 3456\n[networks]\nedge = \"proxy\"\n";

#[test]
fn every_text_reads_back_as_what_the_server_has() {
    for values in [
        DECIDED,
        "[ports.app]\nhttp = \"0.0.0.0:80\"\nadmin = \"[::1]:81\"\n[networks]\nedge = false\n",
        "[networks]\nedge = \"proxy\"\n[aliases.app]\nedge = [\"a\", \"b\"]\n",
        "[networks]\nedge = \"proxy\"\n[aliases.app]\nedge = []\n",
    ] {
        let view = view(values);
        let networks = ["proxy".parse().unwrap()];
        for text in [
            editable(&on(), &view, &networks),
            file(&on().name, &view),
            kept(&on(), &view),
        ] {
            let read = parse(&text).unwrap();
            let (changed, gone) = edited(&complete(&view), &read);
            assert!(changed.is_empty() && gone.is_empty(), "{text}");
        }
    }
}

#[test]
fn an_edited_text_says_what_each_value_is() {
    let text = editable(&on(), &view(DECIDED), &["proxy".parse().unwrap()]);
    for line in [
        "admin = false  # port 9090 of the container",
        "http = 3456  # port 3456 of the container",
        "# The server has: proxy.",
        "edge = \"proxy\"  # app as vikunja",
        "# [aliases.app]\n# edge = [\"vikunja\"]",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    let open = editable(&on(), &view("[ports.app]\nhttp = 1\n"), &[]);
    assert!(
        open.contains("# edge = false  # not answered yet"),
        "{open}"
    );
}

#[test]
fn only_changed_lines_change_and_a_missing_one_changes_nothing() {
    let before = complete(&view(DECIDED));
    let after = parse("[ports.app]\nadmin = 9090\n[networks]\nedge = \"proxy\"\n").unwrap();
    let (changed, gone) = edited(&before, &after);
    let keys = |settings: Vec<Setting>| -> Vec<String> {
        settings.iter().map(|s| s.key().to_string()).collect()
    };
    assert_eq!(keys(changed.into()), ["port app.admin"]);
    assert_eq!(keys(gone), ["port app.http"]);
}

#[test]
fn a_refreshed_file_keeps_its_comments_and_its_order() {
    let text = "# Ours.\n[networks]\nedge = \"old\"   # the tunnel's # one\n\n[ports.app]\n\
                http = \"0.0.0.0:80\"\n# The end.\n";
    let refreshed = refresh(text, &view(DECIDED)).unwrap();
    assert_eq!(
        refreshed,
        "# Ours.\n[networks]\nedge = \"proxy\"  # the tunnel's # one\n\n[ports.app]\n\
         http = 3456\nadmin = false\n# The end.\n"
    );
    assert_eq!(refresh(&refreshed, &view(DECIDED)).unwrap(), refreshed);
    // A table that is not there is added.
    let added = refresh("[networks]\nedge = \"proxy\"\n", &view(DECIDED)).unwrap();
    assert!(
        added.ends_with("\n[ports.app]\nadmin = false\nhttp = 3456\n"),
        "{added}"
    );
    // A form the lines do not show is left alone.
    let inline = "ports = { app = { http = 1 } }\n[networks]\nedge = \"proxy\"\n";
    let refused = refresh(inline, &view(DECIDED)).unwrap_err();
    assert!(refused.contains("move the file away"), "{refused}");
}

#[test]
fn what_a_text_cannot_say_is_refused_with_its_place() {
    for (text, says) in [
        ("[ports.app]\nhttp = 0\n", "ports.app.http: "),
        ("[ports.app]\nhttp = true\n", "expected 3456"),
        ("[ports.App]\nhttp = 1\n", "ports.App: "),
        ("[ports]\nhttp = 1\n", "ports.http: expected a table"),
        (
            "[networks]\nedge = [\"shop\"]\n",
            "a network of the server, or false",
        ),
        ("[networks.app]\nedge = [\"shop\"]\n", "networks.app: "),
        ("[aliases.app]\nedge = \"shop\"\n", "expected names"),
        ("[aliases.app]\nedge = [\"Shop\"]\n", "aliases.app.edge: "),
        ("[port.app]\nhttp = 1\n", "expected [ports.SERVICE]"),
        ("[ports.app]\nhttp = 1\nhttp = 2\n", "line 3: "),
    ] {
        let refused = parse(text).unwrap_err();
        assert!(refused.contains(says), "{text}: {refused}");
    }
}
