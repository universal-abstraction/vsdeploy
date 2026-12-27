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
        change: SettingsChange::default(),
        base,
        allow_stale: false,
        allow_rolled_back: false,
    };
    let _: RevisionId = output(&deploying.run(push.clone(), Some(&bytes)));
    assert_eq!(deploying.http(id), Some(8081));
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

/// Changing a port must not start code that nobody has tried yet.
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

#[test]
fn a_change_does_not_start_a_release_that_waits() {
    let mut deploying = Deploying::new();
    let old = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, old, Some("8080"));
    deploying.deploy(id, first);
    let new = deploying.publish_of(&other_code("2"));
    let waiting = made(&deploying.configure(id, Some(new), SettingsInput::default()));
    let state = deploying.set(id, "8081");
    let refused = refusal(&state);
    assert!(
        refused.contains("Release 2 waits in Revision #2"),
        "{refused}"
    );
    let settle = Remedy::SettleRevision(RevisionNumber::new(2));
    assert_eq!(remedy(&state), Some(settle));
    // Named, it is what was asked for.
    let change: SettingsChange = [port("8081")].into_iter().collect();
    let both = made(&deploying.configure(id, Some(new), change.into()));
    deploying.deploy(id, both);
    made(&deploying.set(id, "8082"));
    assert_ne!(waiting, both);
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
    prepared(&deploying.prepare(id, revision, none()));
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
