//! How a Revision gets its settings, and the rule for a settings file.
use super::*;
use crate::Remedy;
use crate::{
    RevisionId,
    manifest::{ProjectDefinition, ProjectManifest},
    release::GitCommit,
    testing::{MANIFEST, name},
};

/// The fixture with `app` as given and `db` as it is.
fn project(app: &str) -> ProjectDefinition {
    let text = MANIFEST.replace(
        "depends_on = [\"db\"]\n",
        &format!("depends_on = [\"db\"]\n{app}\n"),
    );
    ProjectManifest::parse(text.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap()
}

fn port(key: &str, host: &str) -> Setting {
    let (service, port) = key.split_once('.').unwrap();
    Setting::Port {
        service: name(service),
        port: name(port),
        host: (host != "false").then(|| host.parse().unwrap()),
    }
}

fn network(network: &str, target: &str) -> Setting {
    Setting::Network {
        network: name(network),
        connection: match target {
            "false" => Connection::Out,
            target => Connection::Network(NetworkName::new(target).unwrap()),
        },
    }
}

fn aliases(key: &str, names: &[&str]) -> Setting {
    let (service, network) = key.split_once('.').unwrap();
    Setting::Aliases {
        service: name(service),
        network: name(network),
        names: Some(names.iter().map(|alias| name(alias)).collect()),
    }
}

fn change<const N: usize>(settings: [Setting; N]) -> SettingsChange {
    settings.into_iter().collect()
}

fn settings<const N: usize>(
    definition: &ProjectDefinition,
    values: [Setting; N],
) -> InstallationSettings {
    InstallationSettings::default()
        .with(&change(values), definition)
        .unwrap()
}

const WEB: &str = "ports = { http = 8080, admin = 9090 }";
const EDGE: &str = "ports = { http = 8080 }\nnetworks = { edge = [\"shop\"] }";

#[test]
fn a_change_touches_only_what_it_names() {
    let web = project(WEB);
    let first = settings(&web, [port("app.http", "8080"), port("app.admin", "9090")]);
    let next = first
        .with(&change([port("app.http", "0.0.0.0:80")]), &web)
        .unwrap();
    assert_eq!(
        next.values(),
        change([port("app.http", "0.0.0.0:80"), port("app.admin", "9090")])
    );
    let closed = next
        .with(&change([port("app.admin", "false")]), &web)
        .unwrap();
    assert_eq!(closed.values(), change([port("app.http", "0.0.0.0:80")]));
    let differences: Vec<String> = first
        .differences(&closed)
        .iter()
        .map(|one| one.key.to_string())
        .collect();
    assert_eq!(differences, ["port app.admin", "port app.http"]);
    assert_eq!(first.differences(&first), []);
}

#[test]
fn unknown_names_and_ports_used_twice_are_refused() {
    let web = project(WEB);
    let none = InstallationSettings::default();
    let refused = |setting| {
        let error = none.with(&change([setting]), &web).unwrap_err();
        error.to_string()
    };
    assert_eq!(
        refused(port("app.htp", "8080")),
        "the Release does not declare port app.htp; it has app.admin, app.http"
    );
    assert_eq!(
        refused(port("app.htp", "false")),
        "the Release does not declare port app.htp; it has app.admin, app.http"
    );
    assert_eq!(
        refused(network("edge", "edge")),
        "the Release does not declare network edge; it has none"
    );
    let edge = none.with(&change([network("edge", "edge")]), &web);
    assert_eq!(
        edge.unwrap_err().remedy(),
        Some(Remedy::DeclareNetwork(name("edge")))
    );
    let twice = change([port("app.http", "8080"), port("app.admin", "0.0.0.0:8080")]);
    assert!(matches!(
        none.with(&twice, &web),
        Err(RuleError::PortTwice(_))
    ));
}

/// Forgetting an answer never means "no network" silently.
#[test]
fn every_declared_network_needs_an_answer() {
    let edge = project(EDGE);
    let error = InstallationSettings::default()
        .with(&SettingsChange::default(), &edge)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the Release needs network edge and nobody said which network of the server it is"
    );
    assert_eq!(
        error.remedy(),
        Some(Remedy::AnswerNetworks(vec![name("edge")]))
    );
    let out = settings(&edge, [network("edge", "false")]);
    assert!(out.membership(&edge).networks.is_empty());
}

#[test]
fn a_service_joins_under_the_projects_names_or_the_installations() {
    let edge = project(EDGE);
    let declared = DeclaredSettings::of(&edge);
    let joined = |settings: &InstallationSettings| {
        let networks = settings.networks(&declared);
        let (target, names) = networks[&name("app")].first_key_value().unwrap();
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        (target.to_string(), names)
    };
    let plain = settings(&edge, [network("edge", "proxy")]);
    assert_eq!(joined(&plain), ("proxy".into(), vec!["shop".into()]));
    let staging = plain
        .with(&change([aliases("app.edge", &["shop-staging"])]), &edge)
        .unwrap();
    assert_eq!(
        joined(&staging),
        ("proxy".into(), vec!["shop-staging".into()])
    );
}

/// A renamed port: it closes only when another one takes its place, or on
/// purpose.
#[test]
fn a_new_release_never_closes_a_port_silently() {
    let old = settings(&project(WEB), [port("app.http", "8080")]);
    let renamed = project("ports = { web = 8080 }");
    let error = old.with(&SettingsChange::default(), &renamed).unwrap_err();
    assert_eq!(
        error.to_string(),
        "port app.http is published on 127.0.0.1:8080, but the Release has no such port (it has \
         app.web); publish another one there, or close it"
    );
    let moving = Remedy::MovePort {
        service: name("app"),
        port: name("http"),
        host: "8080".parse().unwrap(),
    };
    assert_eq!(error.remedy(), Some(moving));
    let moved = old
        .with(&change([port("app.web", "8080")]), &renamed)
        .unwrap();
    assert_eq!(moved.values(), change([port("app.web", "8080")]));
    let closed = old
        .with(&change([port("app.http", "false")]), &renamed)
        .unwrap();
    assert!(closed.values().is_empty());
}

#[test]
fn an_answer_goes_with_the_network_the_release_drops() {
    let joined = settings(
        &project(EDGE),
        [network("edge", "proxy"), aliases("app.edge", &["x"])],
    );
    let without = joined
        .with(&SettingsChange::default(), &project(WEB))
        .unwrap();
    assert!(without.values().is_empty());
}

/// The settings of 0.8.0 had only ports; what is written now has nothing that
/// no published version ever wrote.
#[test]
fn the_stored_form_reads_0_8_0_and_has_no_remnants() {
    let old: InstallationSettings = serde_json::from_str("{\"ports\":{}}").unwrap();
    assert_eq!(old, InstallationSettings::default());
    assert_eq!(
        serde_json::to_string(&old).unwrap(),
        "{\"ports\":{},\"connections\":{},\"aliases\":{}}"
    );
}

/// A change somebody decided on values they saw holds only while the server
/// has those; one without them is what the server shall have, whatever it has.
#[test]
fn a_change_is_refused_when_its_value_changed_since_it_was_seen() {
    let definition = project(EDGE);
    let origin = SettingsOrigin::default();
    let now = settings(
        &definition,
        [port("app.http", "8081"), network("edge", "proxy")],
    );
    let take = |values: SettingsChange, seen: Option<SettingsChange>| {
        let input = SettingsInput {
            change: values,
            file: None,
            seen,
        };
        origin.next(Some(&now), &input, &definition)
    };
    let to_8082 = || change([port("app.http", "8082")]);
    let stale = change([port("app.http", "8080"), network("edge", "proxy")]);
    assert_eq!(
        take(to_8082(), Some(stale.clone()))
            .unwrap_err()
            .to_string(),
        "port app.http was changed meanwhile and is 127.0.0.1:8081 now; nothing was changed, \
         look at it and repeat the command"
    );
    // What was not seen as decided has its default: a closed port.
    assert!(take(to_8082(), Some(SettingsChange::default())).is_err());
    take(to_8082(), Some(now.values())).unwrap();
    take(to_8082(), None).unwrap();
    // Another value that changed is no reason to refuse this one.
    take(change([aliases("app.edge", &["x"])]), Some(stale)).unwrap();
    // A closed port that is written out is the one that is missing.
    let closed = change([port("app.http", "false")]);
    let input = SettingsInput {
        change: to_8082(),
        file: None,
        seen: Some(closed),
    };
    let nothing = InstallationSettings::default();
    let answered = nothing.with(&change([network("edge", "false")]), &definition);
    origin
        .next(Some(&answered.unwrap()), &input, &definition)
        .unwrap();
    // Before the first Revision the values that wait for it count.
    let first = SettingsInput {
        seen: Some(change([port("app.http", "8080")])),
        change: change([port("app.http", "8082"), network("edge", "proxy")]),
        file: None,
    };
    assert!(origin.next(None, &first, &definition).is_err());
}

fn commit(letter: char) -> GitCommit {
    GitCommit::new(&letter.to_string().repeat(40)).unwrap()
}

fn file<const N: usize>(values: [Setting; N]) -> SettingsInput {
    SettingsInput {
        change: SettingsChange::default(),
        file: Some(Delivery {
            values: change(values),
            commit: None,
            overwrite: false,
        }),
        seen: None,
    }
}

/// An Installation as the file rule sees it.
struct Server {
    definition: ProjectDefinition,
    origin: SettingsOrigin,
    now: InstallationSettings,
}
impl Server {
    fn new(definition: ProjectDefinition) -> Self {
        Self {
            now: InstallationSettings::default(),
            origin: SettingsOrigin::default(),
            definition,
        }
    }
    fn take(&mut self, input: &SettingsInput) -> Result<NextSettings, RuleError> {
        let next = self.origin.next(Some(&self.now), input, &self.definition)?;
        self.install(&next);
        Ok(next)
    }
    fn declared(&self) -> DeclaredSettings {
        DeclaredSettings::of(&self.definition)
    }
    /// A rollback to a Revision with other settings and another Release.
    fn copy(&mut self, settings: InstallationSettings, definition: ProjectDefinition) {
        self.definition = definition;
        self.install(&settings.into());
    }
    /// A Revision with these settings is made and switched to.
    fn install(&mut self, next: &NextSettings) {
        let revision = RevisionId::generate();
        let declared = self.declared();
        self.origin
            .revised((revision, None), Some(&self.now), next, &declared);
        self.origin.switched(revision);
        self.now = next.settings.clone();
    }
    fn release(&mut self, definition: ProjectDefinition) -> Result<(), RuleError> {
        self.definition = definition;
        self.take(&SettingsInput::default()).map(drop)
    }
    fn deliver_all<const N: usize>(&mut self, values: [Setting; N]) -> Result<(), RuleError> {
        self.take(&file(values)).map(drop)
    }
    fn deliver(&mut self, http: &str) -> Result<NextSettings, RuleError> {
        self.take(&file([port("app.http", http)]))
    }
    fn set(&mut self, http: &str) {
        self.take(&change([port("app.http", http)]).into()).unwrap();
    }
    fn http(&self) -> String {
        let host = self.now.binding(&name("app"), &name("http"));
        host.map_or_else(|| "closed".to_owned(), |host| host.port().to_string())
    }
}

#[test]
fn a_file_changes_what_it_gave_before_and_nothing_else() {
    let mut server = Server::new(project(WEB));
    server.deliver("1000").unwrap();
    server.deliver("2000").unwrap();
    assert_eq!(server.http(), "2000");
    // Somebody changes the server; the unchanged file says so and goes on.
    server.set("3000");
    let next = server.deliver("2000").unwrap();
    assert_eq!(server.http(), "3000");
    assert_eq!(
        next.file.unwrap().kept,
        [port("app.http", "2000")],
        "it names the value it does not change"
    );
    // A new value in the file against the one on the server: nobody guesses.
    let refused = server.deliver("4000").unwrap_err().to_string();
    assert!(
        refused
            .contains("port app.http: the file says 127.0.0.1:4000, the server has 127.0.0.1:3000"),
        "{refused}"
    );
    // The file took the server's value over: it leads again.
    server.deliver("3000").unwrap();
    server.deliver("4000").unwrap();
    assert_eq!(server.http(), "4000");
}

#[test]
fn a_value_somebody_took_back_does_not_return_with_a_file() {
    let mut server = Server::new(project(WEB));
    server.deliver("1000").unwrap();
    server.set("2000");
    server.set("1000");
    assert!(server.deliver("2000").is_err());
    let mut input = file([port("app.http", "2000")]);
    input.file.as_mut().unwrap().overwrite = true;
    server.take(&input).unwrap();
    assert_eq!(server.http(), "2000");
}

#[test]
fn the_first_file_does_not_replace_what_was_decided_before() {
    let mut server = Server::new(project(EDGE));
    server
        .take(&change([port("app.http", "1000"), network("edge", "proxy")]).into())
        .unwrap();
    assert!(server.deliver("2000").is_err());
    // The same values are no conflict; a name the Release lacks may be off.
    let same = |more| [port("app.http", "1000"), network("edge", "proxy"), more];
    for mistake in [network("mail", "mail"), port("app.htpp", "3000")] {
        let refused = server.deliver_all(same(mistake)).unwrap_err();
        assert!(matches!(refused, RuleError::SettingNotDeclared { .. }));
    }
    server.deliver_all(same(network("old", "false"))).unwrap();
    server.deliver("2000").unwrap();
}

#[test]
fn an_older_commit_changes_nothing() {
    let mut server = Server::new(project(WEB));
    let mut deliver = |http: &str, id: char, last: LastDelivered| {
        let mut input = file([port("app.http", http)]);
        input.file.as_mut().unwrap().commit = Some(Commit {
            id: commit(id),
            last,
        });
        server.take(&input).map(|_| server.http())
    };
    deliver("1000", 'a', LastDelivered::None).unwrap();
    deliver("2000", 'b', LastDelivered::Included(commit('a'))).unwrap();
    assert_eq!(
        deliver("1000", 'a', LastDelivered::NotIncluded(commit('b'))),
        Err(RuleError::OlderFile(Some(commit('b'))))
    );
    assert_eq!(
        deliver("3000", 'c', LastDelivered::Unknown(commit('b'))),
        Err(RuleError::DeliveredCommitUnknown(commit('b')))
    );
    // A shallow clone whose file says nothing new needs no history.
    deliver("2000", 'c', LastDelivered::Unknown(commit('b'))).unwrap();
    // The server moved between the look and the command.
    assert_eq!(
        deliver("3000", 'c', LastDelivered::Included(commit('a'))),
        Err(RuleError::FileDeliveredMeanwhile)
    );
    let now = deliver("3000", 'c', LastDelivered::Included(commit('b')));
    assert_eq!(now, Ok("3000".to_owned()));
}

/// A deploy somebody declined takes its Revision back: the file has not
/// delivered it.
#[test]
fn a_removed_revision_takes_its_delivery_along() {
    let mut server = Server::new(project(WEB));
    server.deliver("1000").unwrap();
    let before = server.now.clone();
    let id = RevisionId::generate();
    let next = server
        .origin
        .next(
            Some(&before),
            &file([port("app.http", "2000")]),
            &server.definition,
        )
        .unwrap();
    let declared = server.declared();
    server
        .origin
        .revised((id, None), Some(&before), &next, &declared);
    server.origin.removed(id, &next.settings, false);
    server.deliver("2000").unwrap();
    assert_eq!(server.http(), "2000");
}

/// A rollback goes back whole; the fixed Release after it does not ask again
/// for what the one before was told.
#[test]
fn what_an_older_release_does_not_have_waits_for_the_next_that_does() {
    const OLD: &str = "ports = { http = 8080 }";
    const NEW: &str = "ports = { http = 8080, admin = 9090 }\nnetworks = { edge = [\"shop\"] }";
    let mut server = Server::new(project(OLD));
    server.set("1000");
    let old = server.now.clone();
    server.definition = project(NEW);
    let news = [
        port("app.admin", "2000"),
        network("edge", "proxy"),
        aliases("app.edge", &["blog"]),
    ];
    server.take(&change(news.clone()).into()).unwrap();
    let new = server.now.clone();
    server.copy(old.clone(), project(OLD));
    assert_eq!(server.now, old);
    server.set("1001");
    server.release(project(NEW)).unwrap();
    assert_eq!(
        server.now,
        new.with(&change([port("app.http", "1001")]), &project(NEW))
            .unwrap()
    );

    // The same with a file, whose value is still the server's.
    server.deliver_all(news.clone()).unwrap();
    server.copy(old, project(OLD));
    server.definition = project(NEW);
    server.deliver_all(news).unwrap();
    assert_eq!(server.now, new);

    // Closed by the one who brought a Release without it: it stays closed.
    server.definition = project(OLD);
    server
        .take(&change([port("app.admin", "false")]).into())
        .unwrap();
    server.release(project(NEW)).unwrap();
    assert_eq!(server.now.binding(&name("app"), &name("admin")), None);
}

/// A service was renamed, the rollback brought the old name back on another
/// port: the file with the fix is enough, whatever it says about the old one.
#[test]
fn a_file_alone_leads_out_of_a_rollback_over_a_rename() {
    const OLD: &str = "ports = { web = 8080 }";
    const NEW: &str = "ports = { front = 8080 }";
    let rolled_back = || {
        let mut server = Server::new(project(OLD));
        server.deliver_all([port("app.web", "3500")]).unwrap();
        let old = server.now.clone();
        server.definition = project(NEW);
        let renamed = [port("app.front", "3540"), port("app.web", "false")];
        server.deliver_all(renamed).unwrap();
        server.copy(old, project(OLD));
        server.definition = project(NEW);
        server
    };
    for (front, file) in [
        ("3540", vec![port("app.front", "3540")]),
        ("3500", vec![port("app.front", "3500")]),
        ("3999", vec![port("app.front", "3999")]),
        (
            "3540",
            vec![port("app.front", "3540"), port("app.web", "false")],
        ),
    ] {
        let mut server = rolled_back();
        let input = SettingsInput {
            change: SettingsChange::default(),
            file: Some(Delivery {
                values: file.into_iter().collect(),
                commit: None,
                overwrite: false,
            }),
            seen: None,
        };
        server.take(&input).unwrap();
        assert_eq!(server.now.values(), change([port("app.front", front)]));
    }
}

/// A rollback decides about no single value: the file it left behind still
/// brings nothing new, and the next value of the file replaces what came
/// back. What a person set before stays theirs.
#[test]
fn a_file_goes_on_after_a_rollback() {
    let mut server = Server::new(project(WEB));
    server.deliver("1000").unwrap();
    let old = server.now.clone();
    server.deliver("2000").unwrap();
    server.copy(old, project(WEB));
    let next = server.deliver("2000").unwrap();
    assert_eq!(next.file.unwrap().kept, [port("app.http", "2000")]);
    assert_eq!(server.http(), "1000");
    server.deliver("3000").unwrap();
    assert_eq!(server.http(), "3000");

    server.set("4000");
    let own = server.now.clone();
    server.set("5000");
    server.copy(own, project(WEB));
    assert!(server.deliver("6000").is_err());
}

#[test]
fn the_values_of_the_start_wait_for_the_first_revision() {
    let edge = project(EDGE);
    let mut origin = SettingsOrigin::default();
    let mut input = file([network("edge", "proxy"), port("app.http", "1000")]);
    input.change = change([port("app.http", "3000")]);
    let next = origin.next(None, &input, &edge).unwrap();
    origin.begin(&next);
    let first = origin.next(None, &SettingsInput::default(), &edge).unwrap();
    assert_eq!(
        first.settings.values(),
        change([port("app.http", "3000"), network("edge", "proxy")])
    );
    // A Release without the network asks for nothing.
    let other = origin.next(None, &SettingsInput::default(), &project(WEB));
    assert!(matches!(other, Err(RuleError::SettingNotDeclared { .. })));
    let out: SettingsInput = change([network("edge", "false")]).into();
    let next = origin.next(None, &out, &edge).unwrap();
    origin.begin(&next);
    origin
        .next(None, &SettingsInput::default(), &project(WEB))
        .unwrap();
    // The last Revision goes: its values are the start again.
    origin.removed(RevisionId::generate(), &first.settings, true);
    assert_eq!(*origin.initial(), first.settings.values());
}

#[test]
fn a_change_travels_with_each_value_once() {
    let one = change([port("app.http", "1000"), network("edge", "false")]);
    let json = serde_json::to_string(&one).unwrap();
    assert_eq!(serde_json::from_str::<SettingsChange>(&json).unwrap(), one);
    let twice = [port("app.http", "1"), port("app.http", "2")];
    let json = serde_json::to_string(&twice).unwrap();
    assert!(serde_json::from_str::<SettingsChange>(&json).is_err());
}

/// A record of 0.9.0 has the state of the newest Revision and the one before
/// it. Whether the newest is installed says which one is the Installation's.
#[test]
fn a_record_of_an_older_store_keeps_what_the_file_delivered() {
    let newest = RevisionId::generate();
    let values = |host: &str| serde_json::to_string(&change([port("app.http", host)])).unwrap();
    let state = |host| {
        let values = values(host);
        format!(r#"{{"values":{values},"commit":null,"touched":[]}}"#)
    };
    let (now, before) = (state("2000"), state("1000"));
    let old =
        format!(r#"{{"initial":[],"file":{now},"waiting":[],"before":["{newest}",{before},[]]}}"#);
    let says = |origin: &SettingsOrigin, host| {
        let server = InstallationSettings::default();
        let server = server.with(&change([port("app.http", "3000")]), &project(WEB));
        let input = file([port("app.http", host)]);
        let next = origin.next(Some(&server.unwrap()), &input, &project(WEB));
        next.unwrap().file.unwrap().kept.len()
    };
    let read = || serde_json::from_str::<SettingsOrigin>(&old).unwrap();
    let installed = read().upgraded(Some(newest));
    assert_eq!(says(&installed, "2000"), 1, "the file said so last");
    let mut waits = read().upgraded(Some(RevisionId::generate()));
    assert_eq!(says(&waits.of(None), "1000"), 1);
    assert_eq!(says(&waits.of(Some(newest)), "2000"), 1);
    assert!(waits.unswitched(newest));
    let written = serde_json::to_string(&waits).unwrap();
    assert_eq!(
        serde_json::from_str::<SettingsOrigin>(&written).unwrap(),
        waits
    );
    waits.switched(newest);
    assert_eq!(says(&waits, "2000"), 1);
}
