use super::*;
use vsdeploy_domain::{
    InstallationId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, StoreId,
};
use vsdeploy_workspace::workdir::context::{InstallationAt, ReleaseAt, RevisionAt};

fn line(words: &str) -> Asked {
    let words: Vec<String> = words.split(' ').map(str::to_owned).collect();
    asked(&crate::help::command(), &words)
}

#[test]
fn the_word_being_typed_is_known_by_the_type_of_its_value() {
    for (words, kind, typed) in [
        ("restart ", Some(Kind::Installation), ""),
        ("restart za", Some(Kind::Installation), "za"),
        ("restart --no-wait -y za", Some(Kind::Installation), "za"),
        ("restart -", None, "-"),
        ("restart app/web ", None, ""),
        ("restart -t ", Some(Kind::Target), ""),
        ("-C shop restart -t bo", Some(Kind::Target), "bo"),
        ("deploy --revision 4 -i bo", Some(Kind::Installation), "bo"),
        ("rollback 4", Some(Kind::Revision), "4"),
        ("deploy --release ", Some(Kind::Release), ""),
        ("operation cancel 3f", Some(Kind::Operation), "3f"),
        ("promote --plan 3f", None, "3f"),
        ("rollback 4 -i ", Some(Kind::Installation), ""),
        ("release ls -p a", Some(Kind::Project), "a"),
        ("release show 4 --project a", Some(Kind::Project), "a"),
        ("installation rm a", Some(Kind::Installation), "a"),
        ("installation create a", None, "a"),
        ("installation set app --port a", None, "a"),
        ("remote show b", Some(Kind::Remote), "b"),
        ("server upgrade b", Some(Kind::Remote), "b"),
        ("context use b", Some(Kind::Target), "b"),
        ("project scaffold d", None, "d"),
        ("config edit ", Some(Kind::Config), ""),
        ("config edit -i web ap", Some(Kind::Config), "ap"),
        ("config edit app.env ", None, ""),
        ("exec ", Some(Kind::Service), ""),
        ("exec -T -i web a", Some(Kind::Service), "a"),
        ("run --timeout 5m a", Some(Kind::Service), "a"),
        ("deploy --restart d", Some(Kind::Service), "d"),
        ("rollback 4 --restart ", Some(Kind::Service), ""),
        ("logs --service a", Some(Kind::Service), "a"),
        ("installation set web --restart ", Some(Kind::Service), ""),
        ("exec -t bo", Some(Kind::Target), "bo"),
        // From here on it is the line of another program.
        ("exec app psql -t ", None, ""),
        ("run app tool -i we", None, "we"),
        ("rel", None, "rel"),
        ("nonsense a", None, "a"),
    ] {
        let asked = line(words);
        assert_eq!((asked.kind, asked.typed.as_str()), (kind, typed), "{words}");
    }
}

#[test]
fn a_value_in_the_word_of_its_option_keeps_the_option() {
    let asked = line("restart --target=bo");
    assert_eq!(
        (asked.typed.as_str(), asked.before.as_str()),
        ("bo", "--target=")
    );
    let asked = line("restart -tbo");
    assert_eq!((asked.typed.as_str(), asked.before.as_str()), ("bo", "-t"));
}

fn project(name: &str, installations: &[&str]) -> KnownProject {
    KnownProject {
        id: ProjectId::generate(),
        name: name.parse().unwrap(),
        installations: installations.iter().map(|it| it.parse().unwrap()).collect(),
    }
}

fn known(stores: Vec<(&str, Vec<KnownProject>)>) -> Known {
    Known {
        remotes: vec!["box".into(), "lab".into()],
        stores: stores
            .into_iter()
            .map(|(target, projects)| KnownStore {
                target: target.parse().unwrap(),
                store: StoreId::generate(),
                projects,
            })
            .collect(),
        own: None,
        variables: (None, None),
        tickets: Vec::new(),
    }
}

fn working(id: ProjectId, entries: Vec<Entry>) -> Own {
    Own {
        id,
        name: Some("app".into()),
        entries,
        services: ["db", "web"].map(|it| it.parse().unwrap()).into(),
        configs: ["app.env", "db-password"]
            .map(|it| it.parse().unwrap())
            .into(),
        copy: WorkingCopy::new("/no/such/project".into(), id).unwrap(),
    }
}

fn offered(known: &Known, words: &str) -> Vec<String> {
    known.candidates(&line(words)).into_iter().collect()
}

#[test]
fn an_address_is_whole_where_the_short_one_leaves_the_store_open() {
    let one = known(vec![("box/main", vec![project("app", &["test", "web"])])]);
    assert_eq!(offered(&one, "stop "), ["app/test", "app/web"]);
    assert_eq!(offered(&one, "stop app/w"), ["app/web"]);
    assert_eq!(offered(&one, "stop box/main/app/w"), ["box/main/app/web"]);
    assert_eq!(offered(&one, "release list -p "), ["app"]);
    let two = known(vec![
        ("box/main", vec![project("app", &["web"])]),
        (
            "lab/main",
            vec![project("app", &["web"]), project("blog", &[])],
        ),
    ]);
    let whole = ["box/main/app/web", "lab/main/app/web"];
    assert_eq!(offered(&two, "stop "), whole);
    // A change refuses the short one.
    assert_eq!(offered(&two, "stop a"), whole);
    assert_eq!(offered(&two, "stop lab/"), ["lab/main/app/web"]);
    assert_eq!(offered(&two, "stop -t lab/main "), ["app/web"]);
    assert_eq!(offered(&two, "stop -t "), ["box/main", "lab/main"]);
    assert_eq!(
        offered(&two, "release list -p b"),
        ["box/main/app", "lab/main/blog"]
    );
    assert_eq!(offered(&two, "remote show l"), ["lab"]);
}

#[test]
fn a_word_in_a_project_directory_is_one_of_its_installations() {
    let own = project("app", &["test", "web"]);
    let id = own.id;
    let mut known = known(vec![("box/main", vec![own, project("wiki", &["prod"])])]);
    known.own = Some(working(id, Vec::new()));
    assert_eq!(offered(&known, "stop "), ["test", "web"]);
    assert_eq!(offered(&known, "stop w"), ["web", "wiki/prod"]);
    // These act in the Project of their directory alone.
    assert_eq!(offered(&known, "config apply -i w"), ["web"]);
}

#[test]
fn a_project_no_name_finds_alone_goes_by_its_id() {
    let twins = vec![project("app", &["a"]), project("app", &["b"])];
    let ids: BTreeSet<String> = twins.iter().map(|it| it.id.to_string()).collect();
    let known = known(vec![("box/main", twins)]);
    let offered: BTreeSet<String> = offered(&known, "release list -p ").into_iter().collect();
    assert_eq!(offered, ids);
}

#[test]
fn a_number_is_one_the_journal_has_for_the_place_the_command_acts_on() {
    let app = project("app", &["test", "web"]);
    let id = app.id;
    let mut known = known(vec![("box/main", vec![app]), ("lab/main", Vec::new())]);
    let installations = ["web", "test"].map(|name| InstallationAt {
        id: InstallationId::generate(),
        name: name.parse().unwrap(),
    });
    let entry = |store: usize, installation: usize, release: u64, revision: u64| Entry {
        serial: 1,
        target: known.stores[store].target.clone(),
        store: known.stores[store].store,
        operation: None,
        learned: true,
        installation: Some(installations[installation].clone()),
        release: Some(ReleaseAt {
            id: ReleaseId::generate(),
            number: ReleaseSequence::new(release),
            version: "1.0.0".parse().unwrap(),
        }),
        revision: Some(RevisionAt {
            id: RevisionId::generate(),
            number: RevisionNumber::new(revision),
        }),
    };
    // Another Store has this Target now.
    let replaced = Entry {
        store: StoreId::generate(),
        ..entry(0, 0, 77, 77)
    };
    let entries = vec![
        entry(0, 0, 5, 9),
        entry(0, 1, 5, 3),
        entry(0, 0, 4, 8),
        entry(1, 0, 2, 1),
        replaced,
    ];
    known.own = Some(working(id, entries));
    assert_eq!(offered(&known, "rollback "), ["8", "9"]);
    assert_eq!(offered(&known, "rollback -i test "), ["3"]);
    assert_eq!(offered(&known, "rollback -i app/test "), ["3"]);
    let test = installations[1].id.to_string();
    assert_eq!(offered(&known, &format!("rollback -i {test} ")), ["3"]);
    assert_eq!(
        offered(&known, &format!("rollback -i {} ", &test[..8])),
        ["3"]
    );
    assert_eq!(offered(&known, "release show -p lab/main/app "), ["2"]);
    assert_eq!(offered(&known, "release show -p shop "), [""; 0]);
    assert_eq!(offered(&known, "rollback -i lab/main/app/web "), ["1"]);
    assert_eq!(offered(&known, "rollback -t lab/main "), ["1"]);
    assert_eq!(offered(&known, "rollback -i shop/web "), [""; 0]);
    assert_eq!(offered(&known, "deploy --release "), ["4", "5"]);
    assert_eq!(offered(&known, "deploy --release=5"), ["5"]);
    known.variables = (Some("lab/main".into()), None);
    assert_eq!(offered(&known, "release show "), ["2"]);
    known.own = None;
    assert_eq!(offered(&known, "release show "), [""; 0]);
}

#[test]
fn services_and_configs_are_the_ones_the_directory_s_project_declares() {
    let app = project("app", &["web"]);
    let id = app.id;
    let mut known = known(vec![("box/main", vec![app, project("wiki", &["prod"])])]);
    assert_eq!(offered(&known, "exec "), [""; 0]);
    // No command has run in the directory yet.
    known.own = Some(working(id, Vec::new()));
    assert_eq!(offered(&known, "exec "), ["db", "web"]);
    assert_eq!(offered(&known, "run w"), ["web"]);
    assert_eq!(offered(&known, "deploy --restart=d"), ["db"]);
    assert_eq!(offered(&known, "config edit "), ["app.env", "db-password"]);
    assert_eq!(offered(&known, "config edit a"), ["app.env"]);
    assert_eq!(offered(&known, "exec -i box/main/app/web "), ["db", "web"]);
    // What another Project declares is not known here.
    for line in [
        "exec -i wiki/prod ",
        "logs wiki/prod --service ",
        "installation set wiki/prod --restart ",
    ] {
        assert_eq!(offered(&known, line), [""; 0], "{line}");
    }
    known.variables = (None, Some("wiki/prod".into()));
    assert_eq!(offered(&known, "exec "), [""; 0]);
    assert_eq!(offered(&known, "exec -i web "), ["db", "web"]);
}

#[test]
fn an_address_is_never_read_as_an_entry_of_the_journal() {
    let known = known(vec![("box/main", vec![project("@shop", &["web"])])]);
    for typed in ["", "@", "@sh"] {
        assert_eq!(
            offered(&known, &format!("stop {typed}")),
            ["box/main/@shop/web"]
        );
    }
}
