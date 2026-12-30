//! Changes of an Installation without the application's files: its settings
//! and its Release, and what a rollback leaves.
use super::*;
use vsdeploy_domain::{
    ReleaseSequence, RevisionNumber,
    operation::{
        Configured, RemovedRevision,
        command::{InstallationConfigure, RevisionCopy, RevisionRemove},
    },
    release::GitCommit,
    settings::{Commit, Delivery, LastDelivered},
};

/// The fixture's code under another package.
fn other_code(version: &str) -> String {
    MANIFEST.replacen("version = \"", &format!("version = \"{version}."), 1)
}

fn file(host: &str) -> SettingsInput {
    SettingsInput {
        change: SettingsChange::default(),
        file: Some(Delivery {
            values: [port(host)].into_iter().collect(),
            commit: None,
            overwrite: false,
        }),
        seen: None,
    }
}

impl Deploying {
    fn configure(
        &mut self,
        installation: InstallationId,
        release: Option<ReleaseId>,
        settings: SettingsInput,
    ) -> OperationState {
        let request = InstallationConfigure {
            installation,
            release,
            settings,
            allow_rolled_back: false,
        };
        self.run(request, None)
    }
    fn set(&mut self, installation: InstallationId, host: &str) -> OperationState {
        let change: SettingsChange = [port(host)].into_iter().collect();
        self.configure(installation, None, change.into())
    }
    fn roll_back(&mut self, installation: InstallationId, to: RevisionId) -> RevisionId {
        let copy = RevisionCopy {
            installation,
            from: to,
            newest: self.get(installation).newest_number().unwrap(),
        };
        let copied = output(&self.run(copy, None));
        self.deploy_older(installation, copied);
        copied
    }
    /// Deploy a Revision whatever the age of its Release; its Plan as it was
    /// shown before.
    fn deploy_older(
        &mut self,
        installation: InstallationId,
        revision: RevisionId,
    ) -> vsdeploy_protocol::PlanView {
        let plan = prepared(&self.prepare(installation, revision, none()));
        let vsdeploy_protocol::OperationDetail::Prepared(view) = self.detail() else {
            panic!("expected a Plan");
        };
        let _: CheckOutcome = output(&self.check(installation, plan));
        let promote = Promote {
            installation,
            plan,
            allow_downgrade: true,
            restart: none(),
        };
        let _: Promoted = output(&self.run(promote, None));
        *view
    }
    fn http(&self, id: InstallationId) -> Option<u16> {
        let settings = self.settings(id);
        let host = settings.ports().values().flat_map(|ports| ports.values());
        host.map(HostBinding::port).next()
    }
}

fn made(state: &OperationState) -> RevisionId {
    output::<Configured>(state).revision.expect("a Revision")
}

#[test]
fn a_port_changes_without_the_files_and_makes_a_revision() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    let base = deploying.get(id).newest_number();
    let second = made(&deploying.set(id, "8081"));
    let db = deploying.fixture.store.read().unwrap();
    let load = |revision| {
        crate::store::revisions::get(&db, revision)
            .unwrap()
            .unwrap()
    };
    assert!(load(first).same_application(&load(second)));
    drop(db);
    assert_eq!(deploying.http(id), Some(8081));
    // The same value again is no Revision.
    let none = output::<Configured>(&deploying.set(id, "8081"));
    assert_eq!(none.revision, None);
    // Somebody whose files are older than the port pushes them, and the port
    // stays.
    let files = [("settings.json".parse().unwrap(), b"{\"a\": 1}".to_vec())].into();
    let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
    let push = RevisionCreate {
        installation: id,
        release,
        configs: Payload::of(&bytes).unwrap(),
        input: SettingsInput::default(),
        base,
        allow_stale: false,
        allow_rolled_back: false,
    };
    let pushed: RevisionId = output(&deploying.run(push.clone(), Some(&bytes)));
    assert_eq!(deploying.http(id), Some(8081));
    deploying.deploy(id, pushed);
    // Now the files differ from that base.
    assert_eq!(
        remedy(&deploying.run(push, Some(&bytes))),
        Some(Remedy::PullFirst)
    );
}

#[test]
fn a_taken_port_leaves_no_revision_behind() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let shop = deploying.installation("shop");
    let first = deploying.push(shop, release, Some("8080"));
    deploying.deploy(shop, first);
    let blog = deploying.installation("blog");
    let own = deploying.push(blog, release, Some("9090"));
    let refused = refusal(&deploying.set(blog, "0.0.0.0:8080"));
    assert!(
        refused.contains(
            "127.0.0.1:8080 is already published by Installation shop of Project fixture"
        ),
        "{refused}"
    );
    assert_eq!(deploying.get(blog).latest_revision(), Some(own));
}

/// Two people change the port they both saw; the second one hears of it, also
/// before the first Revision.
#[test]
fn a_change_of_a_value_somebody_else_changed_is_refused() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let seen = |seen: &str, host: &str| SettingsInput {
        change: [port(host)].into_iter().collect(),
        file: None,
        seen: Some([port(seen)].into_iter().collect()),
    };
    output::<Configured>(&deploying.configure(id, None, seen("false", "8080")));
    let refused = refusal(&deploying.configure(id, None, seen("false", "8081")));
    assert!(refused.contains("is 127.0.0.1:8080 now"), "{refused}");
    deploying.push(id, release, Some("8080"));
    made(&deploying.configure(id, None, seen("8080", "8081")));
    let refused = refusal(&deploying.configure(id, None, seen("8080", "8082")));
    assert!(refused.contains("is 127.0.0.1:8081 now"), "{refused}");
    assert_eq!(
        deploying.settings(id).values(),
        [port("8081")].into_iter().collect()
    );
}

/// A change is made over what is installed: what somebody else prepared or
/// pushed and never started does not go along (D66).
#[test]
fn a_change_is_made_over_what_is_installed() {
    let mut deploying = Deploying::new();
    let old = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, old, Some("8080"));
    deploying.deploy(id, first);
    let new = deploying.publish_of(&other_code("2"));
    let files = [("settings.json".parse().unwrap(), b"{\"a\": 1}".to_vec())].into();
    let waiting: RevisionId =
        output(&deploying.push_files(id, new, files, [port("9090")].into_iter().collect()));
    let changed = made(&deploying.set(id, "8081"));
    let db = deploying.fixture.store.read().unwrap();
    let load = |revision| {
        let found = crate::store::revisions::get(&db, revision).unwrap();
        found.unwrap()
    };
    assert!(load(changed).same_application(&load(first)));
    assert_eq!(load(changed).derived_from(), Some(first));
    drop(db);
    assert_eq!(deploying.http(id), Some(8081));
    assert_ne!(waiting, changed);
}

/// The settings a person is shown are the ones their change starts from.
#[test]
fn the_settings_shown_are_the_installed_ones() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    made(&deploying.set(id, "8081"));
    // Nothing differs from what is installed, so nothing is made.
    let same: Configured = output(&deploying.set(id, "8080"));
    assert_eq!(same.revision, None);
    let vsdeploy_protocol::OperationDetail::Settled(view) = deploying.detail() else {
        panic!("the settings now");
    };
    assert_eq!(view.values, [port("8080")].into_iter().collect());
}

/// What a settings file delivered belongs to the Revision it made, until
/// that one is switched to.
#[test]
fn a_file_has_delivered_only_what_was_switched_to() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let commit = |letter: &str| GitCommit::new(&letter.repeat(40)).unwrap();
    let from = |host: &str, letter: &str, last| {
        let mut input = file(host);
        input.file.as_mut().unwrap().commit = Some(Commit {
            id: commit(letter),
            last,
        });
        input
    };
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    let kept = made(&deploying.configure(id, None, from("8080", "a", LastDelivered::None)));
    let plan = prepared(&deploying.prepare(id, kept, none()));
    let delivered = |deploying: &mut Deploying| {
        let settings = deploying.get(id).settings();
        settings.delivered_commit().cloned()
    };
    assert_eq!(delivered(&mut deploying), None, "nobody switched to it");
    // Another try beside it, given up, takes nothing away from the first.
    let other = made(&deploying.set(id, "9090"));
    let remove = RevisionRemove::of(id, other);
    let _: RemovedRevision = output(&deploying.run(remove, None));
    let checked: CheckOutcome = output(&deploying.check(id, plan));
    assert!(checked.passed);
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    assert_eq!(delivered(&mut deploying), Some(commit("a")));
    let next = from("8081", "b", LastDelivered::Included(commit("a")));
    made(&deploying.configure(id, None, next));
}

/// Only a newer version that is installed makes files stale (D29).
#[test]
fn files_are_stale_only_against_what_is_installed() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let base = deploying.get(id).newest_number();
    let push = |deploying: &mut Deploying, text: &str| {
        let files = [("settings.json".parse().unwrap(), text.as_bytes().to_vec())].into();
        let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
        let request = RevisionCreate {
            installation: id,
            release,
            configs: Payload::of(&bytes).unwrap(),
            input: SettingsInput::default(),
            base,
            allow_stale: false,
            allow_rolled_back: false,
        };
        deploying.run(request, Some(&bytes))
    };
    let waits: RevisionId = output(&push(&mut deploying, "{\"a\": 1}"));
    let second: RevisionId = output(&push(&mut deploying, "{\"a\": 2}"));
    assert_ne!(waits, second);
    deploying.deploy(id, second);
    let state = push(&mut deploying, "{\"a\": 3}");
    assert_eq!(remedy(&state), Some(Remedy::PullFirst));
    let refused = refusal(&state);
    assert!(refused.contains("has Revision #3 now"), "{refused}");
}

/// A number says when a Revision was made, not what is in it: one that is
/// newer than the installed one and was made beside it lacks what that one
/// brought (D29).
#[test]
fn files_beside_the_installed_ones_are_stale_whatever_their_number() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let push = |deploying: &mut Deploying, base: u64, text: &str| {
        let files = [("settings.json".parse().unwrap(), text.as_bytes().to_vec())].into();
        let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
        let request = RevisionCreate {
            installation: id,
            release,
            configs: Payload::of(&bytes).unwrap(),
            input: SettingsInput::default(),
            base: Some(RevisionNumber::new(base)),
            allow_stale: false,
            allow_rolled_back: false,
        };
        deploying.run(request, Some(&bytes))
    };
    let theirs: RevisionId = output(&push(&mut deploying, 1, "{\"theirs\": 1}"));
    let _: RevisionId = output(&push(&mut deploying, 1, "{\"mine\": 1}"));
    // Going on from a push that waits is no conflict.
    let _: RevisionId = output(&push(&mut deploying, 3, "{\"mine\": 2}"));
    deploying.deploy(id, theirs);
    let state = push(&mut deploying, 4, "{\"mine\": 3}");
    assert_eq!(remedy(&state), Some(Remedy::PullFirst));
}

/// Schema 17 has the state of the newest Revision and the one before it. When
/// both ran and somebody went back to the first, the file's last word is
/// still the newest one's.
#[test]
fn an_older_record_keeps_the_last_file_of_a_revision_that_ran() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    let second = made(&deploying.set(id, "8081"));
    let state = |id: &str| {
        let id = id.repeat(40);
        format!(r#"{{"values":[],"commit":"{id}","touched":[]}}"#)
    };
    let (now, before) = (state("b"), state("a"));
    let old =
        format!(r#"{{"initial":[],"file":{now},"waiting":[],"before":["{second}",{before},[]]}}"#);
    let delivered = |deploying: &mut Deploying| {
        let tx = deploying.fixture.store.write().unwrap();
        tx.execute(
            "UPDATE installations SET settings = ?2 WHERE id = ?1",
            [id.to_string(), old.clone()],
        )
        .unwrap();
        tx.commit().unwrap();
        let settings = deploying.get(id).settings();
        settings.delivered_commit().map(ToString::to_string)
    };
    deploying.deploy(id, first);
    assert_eq!(
        delivered(&mut deploying),
        Some("a".repeat(40)),
        "it never ran"
    );
    deploying.deploy(id, second);
    deploying.deploy_older(id, first);
    assert_eq!(delivered(&mut deploying), Some("b".repeat(40)));
}

/// What goes with a displaced version: its state, and its files are counted
/// although the backend could not remove its own.
#[test]
fn a_displaced_version_leaves_nothing_in_the_records() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let files = [("settings.json".parse().unwrap(), b"{\"a\": 1}".to_vec())].into();
    let pushed = deploying.push_files(id, release, files, SettingsChange::default());
    let waits: RevisionId = output(&pushed);
    prepared(&deploying.prepare(id, waits, none()));
    let next = made(&deploying.set(id, "8082"));
    let broken = || Err(BackendError::failed("retain"));
    deploying.backend.during("retain", broken);
    let result: Prepared = output(&deploying.prepare(id, next, none()));
    let displaced = result.displaced.expect("the one that waited");
    assert_eq!((displaced.revision, displaced.configs), (waits, 1));
    let kept = serde_json::to_string(&deploying.get(id).to_record().settings).unwrap();
    assert!(!kept.contains(&waits.to_string()), "{kept}");
    assert!(kept.contains(&next.to_string()), "{kept}");
}

/// One request takes files and a settings file, so a deploy of both makes
/// one Revision.
#[test]
fn files_and_a_settings_file_make_one_revision() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let files = [("settings.json".parse().unwrap(), b"{}".to_vec())].into();
    let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
    let request = RevisionCreate {
        installation: id,
        release,
        configs: Payload::of(&bytes).unwrap(),
        input: file("8080"),
        base: None,
        allow_stale: false,
        allow_rolled_back: false,
    };
    let _: RevisionId = output(&deploying.run(request, Some(&bytes)));
    assert_eq!(deploying.http(id), Some(8080));
    // The file delivered its value: said again after a change, it stays.
    made(&deploying.set(id, "8081"));
    let again: Configured = output(&deploying.configure(id, None, file("8080")));
    assert_eq!((again.revision, again.kept.len()), (None, 1));
}

/// One prepared version waits for each Installation. The next one replaces
/// it, and what never started goes with its Revision (D66).
#[test]
fn a_prepared_version_that_never_started_goes_with_the_next_one() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let waits = made(&deploying.set(id, "8081"));
    let plan = prepared(&deploying.prepare(id, waits, none()));
    let checked = deploying.check(id, plan);
    let _: CheckOutcome = output(&checked);
    let check = deploying.last.unwrap();
    let next = made(&deploying.set(id, "8082"));
    // One that cannot be prepared leaves the other where it is.
    let broken = || Err(BackendError::failed("render"));
    deploying.backend.during("render", broken);
    refusal(&deploying.prepare(id, next, none()));
    assert_eq!(deploying.get(id).prepared().map(|it| it.plan()), Some(plan));
    // The same Revision prepared again is not displaced by itself.
    prepared(&deploying.prepare(id, waits, none()));

    let state = deploying.prepare(id, next, none());
    let result: Prepared = output(&state);
    let displaced = result.displaced.expect("the one that waited");
    assert_eq!(displaced.revision, waits);
    let vsdeploy_protocol::OperationDetail::Prepared(view) = deploying.detail() else {
        panic!("expected a Plan");
    };
    assert_eq!(
        view.displaced
            .map(|it| it.revision.map(RevisionNumber::get)),
        Some(Some(2))
    );
    assert_eq!(deploying.get(id).latest_revision(), Some(next));
    let db = deploying.fixture.store.read().unwrap();
    assert!(crate::store::revisions::get(&db, waits).unwrap().is_none());
    drop(db);
    // The history still names it.
    let page = deploying.history(id, 20, None);
    let checked = page
        .operations
        .iter()
        .find(|entry| entry.operation.operation == check);
    let about = checked.and_then(|entry| entry.about.as_ref());
    assert_eq!(
        about.and_then(|it| it.revision).map(RevisionNumber::get),
        Some(2)
    );
}

/// The version that waits says what it is, since when, and what its newest
/// Check found.
#[test]
fn a_waiting_version_is_shown_with_its_check() {
    use vsdeploy_protocol::{InstallationSelector, InstallationShow, QueryResult};
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let show = InstallationShow {
        installation: InstallationSelector::Id(id),
        observe: false,
    };
    let waiting = |deploying: &Deploying| {
        let store = &deploying.fixture.store;
        let answer = crate::queries::answer(store, Some(PROJECT), &show.clone().into(), None);
        let QueryResult::Installation(detail) = answer.unwrap().result else {
            panic!("expected a detail");
        };
        detail.waiting
    };
    assert_eq!(waiting(&deploying), None);
    let next = made(&deploying.set(id, "8081"));
    let plan = prepared(&deploying.prepare(id, next, none()));
    let waits = waiting(&deploying).expect("the prepared one");
    assert_eq!((waits.revision, waits.plan), (next, plan));
    assert_eq!(waits.revision_number.get(), 2);
    assert!(waits.unswitched);
    assert_eq!(waits.checked, None);
    let _: CheckOutcome = output(&deploying.check(id, plan));
    assert_eq!(waiting(&deploying).unwrap().checked, Some(true));
    // What is made over a version that did not start is told so.
    deploying.backend.not_ready.set(true);
    refusal(&deploying.promote(id, plan, none()));
    assert_eq!(waiting(&deploying), None);
    let over = made(&deploying.set(id, "8082"));
    prepared(&deploying.prepare(id, over, none()));
    let vsdeploy_protocol::OperationDetail::Prepared(view) = deploying.detail() else {
        panic!("expected a Plan");
    };
    let replaces = view.replaces.unwrap();
    assert_eq!(replaces.revision_number.get(), 2);
    assert!(!replaces.came_up);
    // To stop it does not bring it up; to start it does.
    let came_up = |deploying: &mut Deploying| {
        prepared(&deploying.prepare(id, over, none()));
        let vsdeploy_protocol::OperationDetail::Prepared(view) = deploying.detail() else {
            panic!("expected a Plan");
        };
        view.replaces.unwrap().came_up
    };
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    assert!(!came_up(&mut deploying));
    deploying.backend.not_ready.set(false);
    let _: vsdeploy_domain::installation::Selection =
        output(&deploying.run(Start { installation: id }, None));
    assert!(came_up(&mut deploying));
}

/// `prepare --drop` was asked about a version that waited: when somebody
/// switched to it meanwhile it belongs to the history.
#[test]
fn a_version_somebody_switched_to_is_not_dropped() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let waits = made(&deploying.set(id, "8081"));
    let drop = RevisionRemove {
        installation: id,
        revision: waits,
        prepared: true,
        unswitched: true,
    };
    let refused = |deploying: &mut Deploying| refusal(&deploying.run(drop, None));
    assert!(refused(&mut deploying).contains("no longer the prepared version"));
    deploying.deploy(id, waits);
    let next = made(&deploying.set(id, "8082"));
    deploying.deploy(id, next);
    assert!(refused(&mut deploying).contains("no longer the prepared version"));
    let last = made(&deploying.set(id, "8083"));
    prepared(&deploying.prepare(id, last, none()));
    let drop = RevisionRemove {
        revision: last,
        ..drop
    };
    let _: RemovedRevision = output(&deploying.run(drop, None));
    assert_eq!(deploying.get(id).prepared(), None);
}

/// A version that was started stays, however it went: somebody can look at
/// it and go back to it.
#[test]
fn a_prepared_version_that_was_started_stays() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8080"));
    deploying.deploy(id, first);
    let bad = made(&deploying.set(id, "8081"));
    let plan = prepared(&deploying.prepare(id, bad, none()));
    let _: CheckOutcome = output(&deploying.check(id, plan));
    deploying.backend.not_ready.set(true);
    refusal(&deploying.promote(id, plan, none()));
    deploying.backend.not_ready.set(false);
    deploying.roll_back(id, first);
    // Both are prepared again and displaced.
    prepared(&deploying.prepare(id, bad, none()));
    prepared(&deploying.prepare(id, first, none()));
    let last = made(&deploying.set(id, "8082"));
    let result: Prepared = output(&deploying.prepare(id, last, none()));
    assert_eq!(result.displaced, None);
    let db = deploying.fixture.store.read().unwrap();
    for stays in [first, bad] {
        assert!(crate::store::revisions::get(&db, stays).unwrap().is_some());
    }
}

/// Andrew's rule: a rollback returns one Revision whole. What it leaves
/// comes back only on purpose, under any number, also a Release that
/// `rollback N` passes over.
#[test]
fn code_a_rollback_left_is_not_deployed_by_the_way() {
    let mut deploying = Deploying::new();
    let good = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, good, Some("8080"));
    deploying.deploy(id, first);
    let mut left = Vec::new();
    for version in ["2", "3"] {
        let release = deploying.publish_of(&other_code(version));
        let revision = made(&deploying.configure(id, Some(release), SettingsInput::default()));
        deploying.deploy(id, revision);
        left.push((release, revision));
    }
    let port_change = made(&deploying.set(id, "8081"));
    deploying.deploy(id, port_change);
    deploying.roll_back(id, first);
    assert_eq!(deploying.http(id), Some(8080), "the whole Revision");
    for (release, revision) in &left {
        let again = deploying.configure(id, Some(*release), SettingsInput::default());
        assert_eq!(remedy(&again), Some(Remedy::AllowRolledBack));
        let refused = refusal(&deploying.prepare(id, *revision, none()));
        assert!(refused.contains("went back from the code"), "{refused}");
    }
    // A change of the port goes on with the code that runs.
    made(&deploying.set(id, "8083"));
    // Rolling back to one of them names it.
    deploying.roll_back(id, left[0].1);
    made(&deploying.set(id, "8084"));
    refusal(&deploying.configure(id, Some(left[1].0), SettingsInput::default()));
    let allowed = InstallationConfigure {
        installation: id,
        release: Some(left[1].0),
        settings: SettingsInput::default(),
        allow_rolled_back: true,
    };
    let revision = made(&deploying.run(allowed, None));
    // Allowed once is not forgotten: it still went back until it runs.
    refusal(&deploying.prepare(id, revision, none()));
    let prepare = |allow_rolled_back| Prepare {
        installation: id,
        revision,
        strategy: Strategy::replace(none()),
        allow_rolled_back,
    };
    let plan = prepared(&deploying.run(prepare(true), None));
    let checked: CheckOutcome = output(&deploying.check(id, plan));
    assert!(checked.passed);
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    prepared(&deploying.run(prepare(false), None));
}

/// A push for the code that was left names the Release that is deployed: most
/// often a person changed a setting and not the code.
#[test]
fn a_push_after_a_rollback_is_shown_the_release_that_is_deployed() {
    let mut deploying = Deploying::new();
    let good = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, good, Some("8080"));
    deploying.deploy(id, first);
    let bad = deploying.publish_of(&other_code("2"));
    let second = deploying.push(id, bad, Some("8080"));
    deploying.deploy(id, second);
    deploying.roll_back(id, first);
    let refused = deploying.push_settings(id, bad, SettingsChange::default());
    assert_eq!(
        remedy(&refused),
        Some(Remedy::PushForRelease(ReleaseSequence::FIRST))
    );
    deploying.push(id, good, Some("8080"));
}

/// Older code put back by `deploy --release N --allow-downgrade` guards
/// against the code it replaces as a rollback does, and going forward again
/// takes the guard away without putting one on the older code.
#[test]
fn code_a_downgrade_left_is_not_deployed_by_the_way() {
    let mut deploying = Deploying::new();
    let good = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, good, Some("8080"));
    deploying.deploy(id, first);
    let bad = deploying.publish_of(&other_code("2"));
    let second = made(&deploying.configure(id, Some(bad), SettingsInput::default()));
    deploying.deploy(id, second);
    let port_change = made(&deploying.set(id, "8081"));
    deploying.deploy(id, port_change);

    let back = made(&deploying.configure(id, Some(good), SettingsInput::default()));
    let view = deploying.deploy_older(id, back);
    assert_eq!(view.baseline.map(ReleaseSequence::get), Some(2));
    assert_eq!(deploying.http(id), Some(8081), "the values of now");
    let refused = deploying.configure(id, Some(bad), SettingsInput::default());
    assert_eq!(remedy(&refused), Some(Remedy::AllowRolledBack));

    deploying.roll_back(id, second);
    made(&deploying.configure(id, Some(good), SettingsInput::default()));
}

/// A rollback to the code that runs already names the Revision that ran last
/// with other code; the target stays the one that was asked for.
#[test]
fn a_rollback_to_the_same_code_names_the_other_one() {
    let mut deploying = Deploying::new();
    let good = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, good, Some("8080"));
    deploying.deploy(id, first);
    let bad = deploying.publish_of(&other_code("2"));
    let second = made(&deploying.configure(id, Some(bad), SettingsInput::default()));
    let view = deploying.deploy_older(id, second);
    assert_eq!((view.other_code, view.baseline), (None, None));
    let third = made(&deploying.set(id, "8081"));
    let view = deploying.deploy_older(id, third);
    assert_eq!(
        view.other_code, None,
        "a change of a port goes back nowhere"
    );
    let copy = RevisionCopy {
        installation: id,
        from: second,
        newest: deploying.get(id).newest_number().unwrap(),
    };
    let copied = output(&deploying.run(copy, None));
    let view = deploying.deploy_older(id, copied);
    assert_eq!(view.other_code.map(RevisionNumber::get), Some(1));
}

#[test]
fn a_declined_change_leaves_nothing() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    let declined = made(&deploying.configure(id, None, file("8080")));
    prepared(&deploying.prepare(id, declined, none()));
    let remove = |prepared| RevisionRemove {
        installation: id,
        revision: declined,
        prepared,
        unswitched: false,
    };
    assert!(refusal(&deploying.run(remove(false), None)).contains("prepared"));
    let _: RemovedRevision = output(&deploying.run(remove(true), None));
    let installation = deploying.get(id);
    assert_eq!(installation.latest_revision(), Some(first));
    assert_eq!(installation.prepared(), None);
    // The file has not delivered its value: the next time it does.
    made(&deploying.configure(id, None, file("8080")));
    assert_eq!(deploying.http(id), Some(8080));
}

#[test]
fn the_settings_of_the_start_wait_for_the_first_push() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let create = |name: &str, settings: SettingsInput| InstallationCreate {
        name: name.parse().unwrap(),
        settings,
    };
    let unknown = Setting::Port {
        service: "app".parse().unwrap(),
        port: "htp".parse().unwrap(),
        host: Some("8080".parse().unwrap()),
    };
    let unknown: SettingsChange = [unknown].into_iter().collect();
    let refused = refusal(&deploying.run(create("main", unknown.into()), None));
    assert!(
        refused.contains("does not declare port app.htp"),
        "{refused}"
    );
    let id: InstallationId = output(&deploying.run(create("main", file("8080")), None));
    let settled: Configured = output(&deploying.set(id, "8081"));
    assert_eq!(settled.revision, None);
    let vsdeploy_protocol::OperationDetail::Settled(view) = deploying.detail() else {
        panic!("the settings now");
    };
    assert_eq!(view.values, [port("8081")].into_iter().collect());
    assert_eq!(
        view.release.map(vsdeploy_domain::ReleaseSequence::get),
        Some(1)
    );
    // The config file it needs is still missing.
    let early = deploying.configure(id, Some(release), SettingsInput::default());
    assert!(refusal(&early).contains("settings.json is missing"));
    deploying.push_settings(id, release, SettingsChange::default());
    assert_eq!(deploying.http(id), Some(8081));
}

/// The commit of the last file is the Installation's, and an old job does
/// not put its values back.
#[test]
fn a_file_from_an_older_commit_is_refused() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    deploying.push(id, release, None);
    let commit = |letter: &str| GitCommit::new(&letter.repeat(40)).unwrap();
    let from = |host: &str, letter: &str, last| {
        let mut input = file(host);
        input.file.as_mut().unwrap().commit = Some(Commit {
            id: commit(letter),
            last,
        });
        input
    };
    made(&deploying.configure(id, None, from("8080", "a", LastDelivered::None)));
    made(&deploying.configure(
        id,
        None,
        from("8081", "b", LastDelivered::Included(commit("a"))),
    ));
    let old = from("8080", "a", LastDelivered::NotIncluded(commit("b")));
    let refused = refusal(&deploying.configure(id, None, old));
    assert!(refused.contains("a newer settings file"), "{refused}");
    // The same value from a later commit makes no Revision and is remembered.
    let same = from("8081", "c", LastDelivered::Included(commit("b")));
    let none: Configured = output(&deploying.configure(id, None, same));
    assert_eq!(none.revision, None);
    assert_eq!(
        deploying.get(id).settings().delivered_commit(),
        Some(&commit("c"))
    );
}
