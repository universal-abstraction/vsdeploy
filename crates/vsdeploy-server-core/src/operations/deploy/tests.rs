use super::*;
use crate::store::plans;
use crate::{
    store::testing::{Fixture, PROJECT},
    testing::{FakeArtifacts, FakeDeploy, run_command_with, source_archive_with},
};
use std::collections::BTreeSet;
use vsdeploy_backend::BackendError;
use vsdeploy_domain::operation::{
    Prepared, Promoted, RemovedInstallation, RemovedRelease, RemovedRevision,
};
use vsdeploy_domain::{
    InstallationId, LogicalName, ReleaseId, Remedy, RevisionId,
    config_set::ConfigSet,
    effect::{Action, Cause, Difference, ServiceEffect},
    installation::{Lifecycle, RunIntent},
    once::{OnceEnd, Ran},
    operation::{
        OperationRequest, OperationResult, OperationState,
        command::{InstallationCreate, InstallationRemove, ReleasePublish, RevisionCreate},
    },
    payload::Payload,
    plan::Strategy,
    settings::{HostBinding, InstallationSettings, Setting, SettingsChange, SettingsInput},
};
use vsdeploy_domain::{
    PlanId,
    installation::{Installation, Selection},
    operation::{
        CheckOutcome, Phase, PromotePhase,
        command::{Check as CheckCommand, Prepare, Promote, Restart, Run, Start, Stop},
    },
};

use vsdeploy_protocol::OperationPage;

mod networks;
mod plan_view;
mod settings;

fn none() -> BTreeSet<LogicalName> {
    BTreeSet::new()
}

fn app() -> BTreeSet<LogicalName> {
    [LogicalName::new("app").unwrap()].into()
}

fn db() -> BTreeSet<LogicalName> {
    [LogicalName::new("db").unwrap()].into()
}

const MANIFEST: &str = r#"schema = 4

[project]
name = "fixture"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
pull = "pinned"
memory = "1G"
cpus = 0.5

[services.app]
artifact = "app"
configs = { "settings.json" = "/config/settings.json" }
volumes = { data = "/data" }
ports = { http = 8080 }
depends_on = ["db"]
limits = { memory = "64m" }

[services.db]
on_change = "confirm"
artifact = "app"
limits = { memory = "64m" }

[configs."settings.json"]
example = "deploy/settings.json.example"

[resources.data]
storage = { type = "volume" }

[[checks]]
name = "config"
service = "app"
command = ["check", "config"]

[[checks]]
name = "files"
service = "app"
command = ["check", "files"]

[[checks]]
name = "token"
service = "app"
command = ["check", "token"]
"#;

struct Deploying {
    fixture: Fixture,
    artifacts: FakeArtifacts,
    backend: FakeDeploy,
    /// The operation run last.
    last: Option<vsdeploy_domain::OperationId>,
}
impl Deploying {
    /// What the operation run last came across.
    fn notices(&self) -> Vec<vsdeploy_domain::Notice> {
        let store = &self.fixture.store;
        let snapshot = store.read().unwrap();
        let last = self.last.unwrap();
        let operation = crate::store::operations::get(&snapshot, store.info().id, last);
        operation.unwrap().unwrap().notices().to_vec()
    }
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            artifacts: FakeArtifacts::default(),
            backend: FakeDeploy::default(),
            last: None,
        }
    }
    /// The view of the operation run last, as `Status` answers it.
    fn view(&self) -> vsdeploy_protocol::OperationView {
        let db = self.fixture.store.read().unwrap();
        let store = self.fixture.store.info().id;
        let id = self.last.unwrap();
        let operation = crate::store::operations::get(&db, store, id)
            .unwrap()
            .unwrap();
        crate::queries::operation_view(&db, store, &operation, true).unwrap()
    }
    fn detail(&self) -> vsdeploy_protocol::OperationDetail {
        *self
            .view()
            .detail
            .expect("a succeeded operation has a detail")
    }
    fn run(
        &mut self,
        request: impl Into<OperationRequest>,
        upload: Option<&[u8]>,
    ) -> OperationState {
        let (id, state) = run_command_with(
            &mut self.fixture.store,
            request.into(),
            upload,
            &self.artifacts,
            Some(&self.backend),
        );
        self.last = Some(id);
        state
    }
    fn publish(&mut self) -> ReleaseId {
        self.publish_of(MANIFEST)
    }
    fn publish_of(&mut self, manifest: &str) -> ReleaseId {
        let archive = source_archive_with(
            PROJECT,
            manifest,
            &[("deploy/settings.json.example", b"{}")],
        );
        let request = ReleasePublish {
            project_name: "fixture".parse().unwrap(),
            package: Payload::of(&archive).unwrap(),
            no_cache: false,
        };
        output(&self.run(request, Some(&archive)))
    }
    fn installation(&mut self, name: &str) -> InstallationId {
        output(&self.run(
            InstallationCreate {
                name: name.parse().unwrap(),
                settings: SettingsInput::default(),
            },
            None,
        ))
    }
    fn push(
        &mut self,
        installation: InstallationId,
        release: ReleaseId,
        port: Option<&str>,
    ) -> RevisionId {
        let change = self::port(port.unwrap_or("false"));
        output(&self.push_settings(installation, release, [change].into_iter().collect()))
    }
    fn push_settings(
        &mut self,
        installation: InstallationId,
        release: ReleaseId,
        change: SettingsChange,
    ) -> OperationState {
        let files = [(
            "settings.json".parse().unwrap(),
            b"{\"token\": \"secret\"}".to_vec(),
        )]
        .into();
        self.push_files(installation, release, files, change)
    }
    fn push_files(
        &mut self,
        installation: InstallationId,
        release: ReleaseId,
        files: std::collections::BTreeMap<vsdeploy_domain::ConfigName, Vec<u8>>,
        change: SettingsChange,
    ) -> OperationState {
        let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
        let request = RevisionCreate {
            installation,
            release,
            configs: Payload::of(&bytes).unwrap(),
            input: change.into(),
            base: self.get(installation).newest_number(),
            allow_stale: true,
            allow_rolled_back: false,
        };
        self.run(request, Some(&bytes))
    }
    fn prepare(
        &mut self,
        installation: InstallationId,
        revision: RevisionId,
        restart: BTreeSet<LogicalName>,
    ) -> OperationState {
        let strategy = Strategy::replace(restart);
        self.run(
            Prepare {
                installation,
                revision,
                strategy,
                allow_rolled_back: false,
            },
            None,
        )
    }
    fn check(&mut self, installation: InstallationId, plan: PlanId) -> OperationState {
        self.run(CheckCommand { installation, plan }, None)
    }
    fn promote(
        &mut self,
        installation: InstallationId,
        plan: PlanId,
        restart: BTreeSet<LogicalName>,
    ) -> OperationState {
        self.run(
            Promote {
                installation,
                plan,
                allow_downgrade: false,
                restart,
            },
            None,
        )
    }
    /// Prepare, Check and Promote one Revision; returns its Plan.
    fn deploy(&mut self, installation: InstallationId, revision: RevisionId) -> PlanId {
        let plan = prepared(&self.prepare(installation, revision, none()));
        let checked: CheckOutcome = output(&self.check(installation, plan));
        assert!(checked.passed);
        let _: Promoted = output(&self.promote(installation, plan, none()));
        plan
    }
    fn get(&self, id: InstallationId) -> Installation {
        installations::get(&self.fixture.store.read().unwrap(), id)
            .unwrap()
            .unwrap()
    }
    /// The settings of the newest Revision.
    fn settings(&self, id: InstallationId) -> InstallationSettings {
        let newest = self.get(id).latest_revision().unwrap();
        let db = self.fixture.store.read().unwrap();
        let newest = crate::store::revisions::get(&db, newest).unwrap().unwrap();
        newest.settings().clone()
    }
    fn calls(&self) -> Vec<String> {
        self.backend.calls.borrow_mut().drain(..).collect()
    }
}

/// `app.http` published on `host`, or closed by `false`.
fn port(host: &str) -> Setting {
    Setting::Port {
        service: LogicalName::new("app").unwrap(),
        port: LogicalName::new("http").unwrap(),
        host: host.parse::<HostBinding>().ok(),
    }
}

fn output<T>(state: &OperationState) -> T
where
    T: TryFrom<OperationResult, Error = OperationResult>,
{
    let OperationState::Succeeded { result } = state else {
        panic!("expected a success, got {state:?}");
    };
    T::try_from(result.clone()).unwrap()
}

fn prepared(state: &OperationState) -> PlanId {
    let prepared: Prepared = output(state);
    prepared.plan
}

fn refusal(state: &OperationState) -> String {
    let OperationState::Failed { error, .. } = state else {
        panic!("expected a failure, got {state:?}");
    };
    error.as_str().to_owned()
}

/// What a refusal says a person can do.
fn remedy(state: &OperationState) -> Option<Remedy> {
    let OperationState::Failed { remedy, .. } = state else {
        panic!("expected a failure, got {state:?}");
    };
    remedy.clone()
}

#[test]
fn prepare_check_and_promote_run_the_replace_strategy_in_order() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, Some("8080"));
    let plan = prepared(&deploying.prepare(id, revision, none()));
    assert_eq!(deploying.calls(), ["render", "create data"]);
    let installation = deploying.get(id);
    assert_eq!(installation.prepared().unwrap().plan(), plan);
    assert!(
        installation
            .resources()
            .values()
            .all(vsdeploy_domain::resource::Resource::is_created)
    );
    let stored = plans::get(&deploying.fixture.store.read().unwrap(), plan)
        .unwrap()
        .unwrap();
    assert_eq!(stored.published().len(), 1);
    let checked: CheckOutcome = output(&deploying.check(id, plan));
    assert!(checked.passed);
    // A Check asks the host first: a person hears of a taken port before the
    // question.
    assert_eq!(
        deploying.calls(),
        [
            "listen 127.0.0.1:8080".to_owned(),
            format!("networks of {plan}"),
            format!("altered of {plan}"),
            "verify 1".to_owned(),
            "check with 1 configs".to_owned(),
        ]
    );
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    assert_eq!(
        deploying.calls(),
        [
            "verify 1".to_owned(),
            "listen 127.0.0.1:8080".to_owned(),
            format!("networks of {plan}"),
            format!("altered of {plan}"),
            "autostart false".to_owned(),
            format!("start {plan}"),
            format!("ready {plan}"),
            "autostart true".to_owned(),
        ]
    );
    let installation = deploying.get(id);
    assert_eq!(installation.active().unwrap().plan(), plan);
    assert_eq!(installation.run_intent(), RunIntent::Started);
    assert!(installation.attention().is_none());
}

/// A deploy that changes only the application stops it first and keeps the
/// database (D23).
#[test]
fn a_second_deploy_stops_only_what_changes_and_before_it_starts() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, Some("8080"));
    let plan = deploying.deploy(id, revision);
    deploying.calls();
    let unchanged = deploying.push(id, release, Some("8080"));
    let same = deploying.deploy(id, unchanged);
    assert!(
        deploying.calls().contains(&format!("stop {plan} []")),
        "nothing changed"
    );
    *deploying.backend.application_image.borrow_mut() = b" 2".to_vec();
    let next = deploying.push(id, release, Some("8080"));
    let second = deploying.deploy(id, next);
    let calls = deploying.calls();
    let stop = calls
        .iter()
        .position(|c| c == &format!("stop {same} [app]"))
        .unwrap();
    let start = calls
        .iter()
        .position(|c| c == &format!("start {second}"))
        .unwrap();
    assert!(
        stop < start,
        "old code stops before new code starts: {calls:?}"
    );
}

#[test]
fn a_changed_confirm_service_must_be_named_and_takes_its_dependents_along() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let first = deploying.deploy(id, revision);
    *deploying.backend.dependency_image.borrow_mut() = b"postgres 18".to_vec();
    let refused = refusal(&deploying.prepare(id, revision, none()));
    assert!(
        refused.contains("this deploy would replace db, which project.toml protects"),
        "{refused}"
    );
    let plan = prepared(&deploying.prepare(id, revision, db()));
    let _: CheckOutcome = output(&deploying.check(id, plan));
    let mismatch = refusal(&deploying.promote(id, plan, none()));
    assert!(
        mismatch.contains("prepared with other services allowed to restart"),
        "{mismatch}"
    );
    deploying.calls();
    let _: Promoted = output(&deploying.promote(id, plan, db()));
    assert!(
        deploying
            .calls()
            .contains(&format!("stop {first} [app db]"))
    );
}

#[test]
fn a_promote_that_is_not_ready_keeps_the_new_version_active_with_attention() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, revision, none()));
    let _: CheckOutcome = output(&deploying.check(id, plan));
    deploying.backend.not_ready.set(true);
    let failed = refusal(&deploying.promote(id, plan, none()));
    assert!(failed.contains("app did not start"), "{failed}");
    let installation = deploying.get(id);
    assert_eq!(
        installation.active().unwrap().plan(),
        plan,
        "the Store names what is installed"
    );
    assert_eq!(installation.run_intent(), RunIntent::Started);
    let attention = installation.attention().unwrap();
    assert_eq!(
        attention.phase(),
        Phase::Promote(PromotePhase::WaitingForReadiness)
    );
    assert!(attention.reason().as_str().contains("app did not start"));
    assert_eq!(attention.symptoms()[0].subject.as_str(), "app");
    assert!(!deploying.calls().contains(&"autostart true".to_owned()));
    assert_eq!(
        deploying.trouble(id, revision),
        Some(vsdeploy_domain::symptom::Trouble::DidNotStart)
    );
    // Fixed: a start brings the new version up and clears the attention.
    deploying.backend.not_ready.set(false);
    let started = deploying.run(Start { installation: id }, None);
    assert!(
        matches!(started, OperationState::Succeeded { .. }),
        "{started:?}"
    );
    assert!(deploying.get(id).attention().is_none());
    assert_eq!(deploying.trouble(id, revision), None, "it ran since");
    // It ran, and then the next Promote of it failed.
    deploying.backend.not_ready.set(true);
    let again = prepared(&deploying.prepare(id, revision, none()));
    let _: CheckOutcome = output(&deploying.check(id, again));
    refusal(&deploying.promote(id, again, none()));
    assert_eq!(
        deploying.trouble(id, revision),
        Some(vsdeploy_domain::symptom::Trouble::DidNotStart)
    );
}

impl Deploying {
    /// What the list says kept a Revision from running.
    fn trouble(
        &self,
        installation: InstallationId,
        revision: RevisionId,
    ) -> Option<vsdeploy_domain::symptom::Trouble> {
        use vsdeploy_protocol::{QueryResult, RevisionShow};
        let show = RevisionShow {
            installation,
            revision,
        };
        let answer = crate::queries::answer(&self.fixture.store, Some(PROJECT), &show.into(), None);
        let QueryResult::Revision(entry) = answer.unwrap().result else {
            panic!("expected a Revision");
        };
        entry.trouble
    }
    /// An Installation that runs one version, with a second one prepared and
    /// checked; returns the Plans of both.
    fn next_version(&mut self) -> (InstallationId, PlanId, PlanId) {
        let release = self.publish();
        let id = self.installation("main");
        let first = self.push(id, release, None);
        let running = self.deploy(id, first);
        let second = self.push(id, release, Some("8081"));
        let next = prepared(&self.prepare(id, second, none()));
        let _: CheckOutcome = output(&self.check(id, next));
        self.calls();
        (id, running, next)
    }
    /// Cancel the running operation from another process during the next call
    /// that starts with `call`, which then stops as cancelled.
    fn cancel_during(&self, call: &'static str) {
        use crate::{
            pipeline::Pipeline,
            store::{Store, operations, testing},
            testing::FixedClock,
        };
        let stores = self.fixture.stores();
        self.backend.during(call, move || {
            let mut store = Store::open(&stores, &testing::name()).unwrap();
            let id = store.info().id;
            let unfinished = operations::unfinished(&store.read().unwrap(), id).unwrap();
            let [running] = unfinished.as_slice() else {
                panic!("expected one running operation");
            };
            let cancel = vsdeploy_protocol::Submission {
                operation: vsdeploy_domain::OperationId::generate(),
                step_of: None,
                expected_project: Some(PROJECT),
                request: vsdeploy_domain::operation::command::Cancel {
                    operation: running.id(),
                }
                .into(),
            };
            Pipeline::new(
                &mut store,
                &FixedClock,
                vsdeploy_domain::Version::new("0.8.0").unwrap(),
            )
            .accept(&cancel)
            .unwrap();
            Err(vsdeploy_backend::BackendError::Cancelled)
        });
    }
}

/// The attention of an Installation is written with the outcome of its
/// Promote: the same phase and reason, whatever ended it.
#[test]
fn a_cancelled_promote_says_in_which_phase_it_stopped_and_who_cancelled_it() {
    for (call, stopped_in) in [
        ("stop", PromotePhase::StoppingApplication),
        ("start", PromotePhase::StartingApplication),
    ] {
        let mut deploying = Deploying::new();
        let (id, running, next) = deploying.next_version();
        deploying.cancel_during(call);
        let state = deploying.promote(id, next, none());
        let OperationState::Failed { phase, error, .. } = &state else {
            panic!("expected a failure, got {state:?}");
        };
        assert_eq!(*phase, Some(Phase::Promote(stopped_in)));
        assert!(
            error.as_str().starts_with("cancelled by operation "),
            "{error}"
        );
        let installation = deploying.get(id);
        let attention = installation.attention().unwrap();
        assert_eq!(attention.phase(), Phase::Promote(stopped_in));
        assert_eq!(attention.reason(), error);
        let active = if call == "stop" { running } else { next };
        assert_eq!(installation.active().unwrap().plan(), active);
    }
}

/// A stop that fails leaves the earlier version selected; a start runs it
/// again and clears the attention.
#[test]
fn a_promote_whose_stop_fails_leaves_the_earlier_version_to_start() {
    let mut deploying = Deploying::new();
    let (id, running, next) = deploying.next_version();
    deploying.backend.during("stop", || {
        Err(vsdeploy_backend::BackendError::failed("no bus"))
    });
    assert!(refusal(&deploying.promote(id, next, none())).contains("no bus"));
    let installation = deploying.get(id);
    assert_eq!(installation.active().unwrap().plan(), running);
    assert_eq!(
        installation.attention().unwrap().phase(),
        Phase::Promote(PromotePhase::StoppingApplication)
    );
    let started: Selection = output(&deploying.run(Start { installation: id }, None));
    assert_eq!(started.plan(), running);
    assert!(deploying.get(id).attention().is_none());
}

/// A network of vsd's name that vsd did not make is found while the running
/// version still runs.
#[test]
fn a_foreign_network_is_found_before_anything_stops() {
    let mut deploying = Deploying::new();
    let (id, running, next) = deploying.next_version();
    let foreign = || Err(BackendError::refused("network edge exists without labels"));
    deploying.backend.during("networks of", foreign);
    let promote = deploying.promote(id, next, none());
    deploying.backend.during("networks of", foreign);
    let restart = deploying.run(Restart { installation: id }, None);
    for state in [promote, restart] {
        assert!(refusal(&state).contains("without labels"), "{state:?}");
    }
    let stopped = |call: &String| call.starts_with("stop") || call.starts_with("autostart");
    assert!(!deploying.calls().iter().any(stopped));
    assert_eq!(deploying.get(id).active().unwrap().plan(), running);
}

/// What a start needs is read before the running version stops.
#[test]
fn unreadable_configuration_is_found_before_anything_stops() {
    let mut deploying = Deploying::new();
    let (id, _, next) = deploying.next_version();
    let configs = deploying.fixture.store.root().installation_configs(id);
    std::fs::rename(&configs, configs.with_extension("away")).unwrap();
    for state in [
        deploying.promote(id, next, none()),
        deploying.run(Restart { installation: id }, None),
    ] {
        assert!(
            matches!(state, OperationState::Failed { phase: None, .. }),
            "{state:?}"
        );
        assert_eq!(
            deploying
                .calls()
                .iter()
                .find(|call| !call.starts_with("verify") && !call.starts_with("networks")),
            None
        );
    }
    let installation = deploying.get(id);
    assert!(installation.attention().is_none());
    assert_eq!(installation.run_intent(), RunIntent::Started);
}

#[test]
fn a_failed_check_or_a_missing_volume_blocks_promote() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, revision, none()));
    deploying.backend.check_fails.set(true);
    let failed: CheckOutcome = output(&deploying.check(id, plan));
    assert!(!failed.passed);
    assert!(refusal(&deploying.promote(id, plan, none())).contains("did not pass"));
    deploying.backend.check_fails.set(false);
    deploying.backend.missing_volumes.set(true);
    assert!(refusal(&deploying.check(id, plan)).contains("missing"));
    assert!(refusal(&deploying.promote(id, plan, none())).contains("missing"));
    assert!(deploying.get(id).attention().is_none(), "nothing stopped");
}

/// Each check's run is recorded as it ends (D40): the Check's record holds
/// every run with its name, the checks after a failed one are only declared,
/// and a Check whose backend broke after its first check still shows that
/// run, cleaned, with the phase of the check it was in.
#[test]
fn a_check_records_each_run_as_it_ends() {
    use vsdeploy_domain::operation::{CheckPhase, Phase};
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, revision, none()));
    deploying.backend.check_fails.set(true);
    let failed: CheckOutcome = output(&deploying.check(id, plan));
    assert!(!failed.passed);
    let vsdeploy_protocol::OperationDetail::Checked(check) = deploying.detail() else {
        panic!("a completed Check has its record");
    };
    let names = |runs: &[vsdeploy_domain::check::CheckRun]| -> Vec<String> {
        runs.iter().map(|run| run.name.to_string()).collect()
    };
    assert_eq!(names(&check.runs), ["config", "files"]);
    let declared: Vec<String> = check.declared.iter().map(ToString::to_string).collect();
    assert_eq!(declared, ["config", "files", "token"]);
    assert_eq!(
        check.runs[1].reason().as_deref(),
        Some("files exited with 2")
    );
    deploying.backend.check_fails.set(false);
    deploying.backend.check_breaks.set(true);
    let broken = deploying.check(id, plan);
    let OperationState::Failed { phase, .. } = broken else {
        panic!("the backend failed: {broken:?}");
    };
    let Some(Phase::Check(CheckPhase::RunningCheck { index, total, name })) = phase else {
        panic!("it failed in the second check: {phase:?}");
    };
    assert_eq!((index, total, name.as_str()), (2, 3, "files"));
    let view = deploying.view();
    let Some(vsdeploy_protocol::OperationDetail::Checking(checking)) = view.detail.as_deref()
    else {
        panic!("a Check without a verdict shows its runs: {view:?}");
    };
    assert_eq!(names(&checking.runs), ["config"]);
    assert_eq!(
        checking.runs[0].output, "config: the example password is refused\n",
        "the output is cleaned"
    );
    assert_eq!(checking.declared.len(), 3);
}

/// The runs of a Check without a verdict stay visible after its Plan and
/// Revision were removed; then only the checks that ran are known.
#[test]
fn a_broken_check_keeps_its_runs_after_its_plan_goes() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, first, none()));
    deploying.backend.check_breaks.set(true);
    let broken = deploying.check(id, plan);
    assert!(
        matches!(broken, OperationState::Failed { .. }),
        "{broken:?}"
    );
    let check = deploying.last.unwrap();
    deploying.backend.check_breaks.set(false);
    let second = deploying.push(id, release, None);
    let next: Prepared = output(&deploying.prepare(id, second, none()));
    assert_eq!(next.displaced.map(|it| it.revision), Some(first));
    let db = deploying.fixture.store.read().unwrap();
    assert!(
        crate::store::plans::get(&db, plan).unwrap().is_none(),
        "the Plan went"
    );
    let store = deploying.fixture.store.info().id;
    let operation = crate::store::operations::get(&db, store, check)
        .unwrap()
        .unwrap();
    let view = crate::queries::operation_view(&db, store, &operation, true).unwrap();
    let Some(vsdeploy_protocol::OperationDetail::Checking(checking)) = view.detail.as_deref()
    else {
        panic!("the runs stay: {view:?}");
    };
    let names: Vec<String> = checking
        .runs
        .iter()
        .map(|run| run.name.to_string())
        .collect();
    assert_eq!(names, ["config"]);
    let declared: Vec<String> = checking.declared.iter().map(ToString::to_string).collect();
    assert_eq!(declared, ["config"], "only the checks that ran are known");
}

/// The operation says which version the command ran in, and it does not run
/// in one that became active after its author looked.
fn a_command_runs_in_the_version_it_named(
    deploying: &mut Deploying,
    run: &Run,
    active: RevisionId,
) {
    let named = |revision| Run {
        revision: Some(revision),
        ..run.clone()
    };
    let _: Ran = output(&deploying.run(named(active), None));
    let vsdeploy_protocol::OperationDetail::Ran(about) = deploying.detail() else {
        panic!("not a run: {:?}", deploying.detail());
    };
    assert_eq!(
        about.revision.map(vsdeploy_domain::RevisionNumber::get),
        Some(1)
    );
    assert_eq!(about.release.sequence.get(), 1);
    let release = deploying.publish();
    let later = deploying.push(run.installation, release, None);
    deploying.calls();
    let refused = refusal(&deploying.run(named(later), None));
    assert!(
        refused.contains("another version became active"),
        "{refused}"
    );
    let calls = deploying.calls();
    assert!(
        !calls.iter().any(|call| call.starts_with("run")),
        "{calls:?}"
    );
}

/// A command that runs once needs an active version, not a running one, and
/// verifies what the container joins; how it ended is the result.
#[test]
fn a_command_runs_once_with_the_active_version() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let run = |service: &str, words: &[&str]| Run {
        installation: id,
        revision: None,
        service: service.parse().unwrap(),
        command: vsdeploy_domain::exec::CommandLine::new(
            words.iter().map(|word| (*word).to_owned()).collect(),
        )
        .unwrap(),
        limit: "1m".parse().unwrap(),
    };
    assert!(refusal(&deploying.run(run("app", &["true"]), None)).contains("no active"));
    let revision = deploying.push(id, release, None);
    let plan = deploying.deploy(id, revision);
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    deploying.calls();
    let ran: Ran = output(&deploying.run(run("app", &["exit", "4"]), None));
    assert_eq!(ran.end, OnceEnd::Exited(4));
    assert_eq!(
        deploying.calls(),
        [
            "verify 1".to_owned(),
            format!("networks of {plan}"),
            "run exit 4 in app".to_owned(),
        ]
    );
    assert!(deploying.view().detail.is_none());
    assert_eq!(deploying.get(id).run_intent(), RunIntent::Stopped);
    let refused = refusal(&deploying.run(run("cache", &["true"]), None));
    assert!(refused.contains("no service cache"), "{refused}");
    a_command_runs_in_the_version_it_named(&mut deploying, &run("app", &["true"]), revision);
    deploying.backend.missing_volumes.set(true);
    deploying.calls();
    deploying.run(run("app", &["true"]), None);
    assert_eq!(deploying.calls(), ["verify 1"], "nothing ran");
}

#[test]
fn start_and_stop_follow_the_active_plan_and_the_run_intent() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    assert!(refusal(&deploying.run(Start { installation: id }, None)).contains("no active"));
    let revision = deploying.push(id, release, None);
    let plan = deploying.deploy(id, revision);
    deploying.calls();
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    assert_eq!(
        deploying.calls(),
        [
            "autostart false".to_owned(),
            format!("stop {plan} [app db]")
        ]
    );
    assert_eq!(deploying.get(id).run_intent(), RunIntent::Stopped);
    let _: Selection = output(&deploying.run(Start { installation: id }, None));
    assert_eq!(
        deploying.calls(),
        [
            "verify 1".to_owned(),
            format!("networks of {plan}"),
            format!("altered of {plan}"),
            format!("start {plan}"),
            format!("ready {plan}"),
            "autostart true".to_owned()
        ]
    );
    assert_eq!(deploying.get(id).run_intent(), RunIntent::Started);
}

/// Somebody edited the unit of a service that runs and that the deploy keeps:
/// it is refused while nothing has stopped and the next boot still starts the
/// application, not when the new version is started.
#[test]
fn a_service_edited_by_hand_is_found_before_a_deploy_stops_anything() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let running = deploying.deploy(id, revision);
    *deploying.backend.application_image.borrow_mut() = b" 2".to_vec();
    let revision = deploying.push(id, release, None);
    let next = prepared(&deploying.prepare(id, revision, none()));
    let _: CheckOutcome = output(&deploying.check(id, next));
    deploying.calls();
    deploying.backend.altered.replace(db());
    for step in [
        deploying.check(id, next),
        deploying.promote(id, next, none()),
    ] {
        let error = refusal(&step);
        assert!(
            error.starts_with("the installed definition of db was changed"),
            "{error}"
        );
        assert_eq!(remedy(&step), Some(Remedy::Restart));
    }
    let calls = deploying.calls();
    assert!(
        !calls.iter().any(|call| ["autostart", "stop", "start"]
            .iter()
            .any(|act| call.starts_with(act))),
        "{calls:?}"
    );
    let installation = deploying.get(id);
    assert_eq!(installation.active().unwrap().plan(), running);
    assert_eq!(installation.run_intent(), RunIntent::Started);
    assert!(installation.attention().is_none(), "nothing is broken");
    // A service the deploy replaces is stopped and installed anew anyway.
    deploying.backend.altered.replace(app());
    let _: Promoted = output(&deploying.promote(id, next, none()));
}

/// A start never replaces the unit of a running service; a restart, which
/// stops everything first, is the way to put it back.
#[test]
fn only_a_restart_puts_back_a_service_edited_by_hand() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    deploying.deploy(id, revision);
    deploying.backend.altered.replace(db());
    deploying.calls();
    let refused = deploying.run(Start { installation: id }, None);
    assert_eq!(remedy(&refused), Some(Remedy::Restart));
    assert!(
        !deploying
            .calls()
            .iter()
            .any(|call| call.starts_with("start"))
    );
    let _: Selection = output(&deploying.run(Restart { installation: id }, None));
}

#[test]
fn restart_stops_then_starts_the_active_plan_and_waits_for_readiness() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    assert!(refusal(&deploying.run(Restart { installation: id }, None)).contains("no active"));
    let revision = deploying.push(id, release, None);
    let plan = deploying.deploy(id, revision);
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    deploying.calls();
    let _: Selection = output(&deploying.run(Restart { installation: id }, None));
    assert_eq!(
        deploying.calls(),
        [
            "verify 1".to_owned(),
            format!("networks of {plan}"),
            format!("stop {plan} [app db]"),
            format!("start {plan}"),
            format!("ready {plan}"),
            "autostart true".to_owned()
        ]
    );
    assert_eq!(deploying.get(id).run_intent(), RunIntent::Started);
}

/// What a stop or start came across stays with the operation, also when it
/// fails afterwards.
#[test]
fn an_operation_keeps_what_it_came_across() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    deploying.deploy(id, revision);
    let app = LogicalName::new("app").unwrap();
    let killed = vsdeploy_domain::Notice::Killed {
        service: app.clone(),
        grace_seconds: 10,
    };
    deploying.backend.killed.borrow_mut().push(killed.clone());
    deploying.run(Stop { installation: id }, None);
    assert_eq!(deploying.notices(), std::slice::from_ref(&killed));
    deploying.backend.not_ready.set(true);
    let restart = deploying.run(Restart { installation: id }, None);
    assert!(matches!(restart, OperationState::Failed { .. }));
    assert_eq!(deploying.notices(), [killed]);
    deploying.backend.not_ready.set(false);
    deploying.backend.already.borrow_mut().insert(app.clone());
    deploying.run(Start { installation: id }, None);
    let ran = vsdeploy_domain::Notice::AlreadyRan {
        services: [app].into(),
    };
    assert_eq!(deploying.notices(), std::slice::from_ref(&ran));
    // Also when the call that noticed it fails.
    let broken = || Err(vsdeploy_backend::BackendError::failed("no bus"));
    deploying.backend.during("start", broken);
    refusal(&deploying.run(Start { installation: id }, None));
    assert_eq!(deploying.notices(), [ran]);
    deploying.backend.during("stop", broken);
    refusal(&deploying.run(Stop { installation: id }, None));
    assert!(matches!(
        deploying.notices()[..],
        [vsdeploy_domain::Notice::Killed { .. }]
    ));
}

#[test]
fn removal_takes_the_runtime_then_the_volumes_and_keeps_a_removed_row() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    deploying.deploy(id, revision);
    deploying.calls();
    let removed: RemovedInstallation =
        output(&deploying.run(InstallationRemove { installation: id }, None));
    assert_eq!(
        (removed.name.as_str(), removed.revisions, removed.resources),
        ("main", 1, 1),
        "what went is recorded with the outcome"
    );
    assert_eq!(deploying.calls(), ["remove runtime", "remove 1 volumes"]);
    assert!(matches!(
        deploying.get(id).lifecycle(),
        Lifecycle::Removed { .. }
    ));
    let removed: RemovedRelease = output(&deploying.run(ReleaseRemoveOf(release).command(), None));
    assert_eq!((removed.release, removed.images), (release, 1));
}

#[test]
fn a_host_binding_of_another_installation_is_refused() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let staging = deploying.installation("staging");
    let production = deploying.installation("production");
    let first = deploying.push(staging, release, Some("8080"));
    // Pushed while the port was free.
    let second = deploying.push(production, release, Some("127.0.0.1:8080"));
    deploying.deploy(staging, first);
    let refused = refusal(&deploying.prepare(production, second, none()));
    assert!(
        refused.contains("127.0.0.1:8080 is already published by Installation"),
        "{refused}"
    );
    let every = [port("0.0.0.0:8080")].into_iter().collect();
    let refused = refusal(&deploying.push_settings(production, release, every));
    assert!(refused.contains("127.0.0.1:8080 is already"), "{refused}");
    let other = deploying.push(production, release, Some("8081"));
    let _ = prepared(&deploying.prepare(production, other, none()));
    // One whose removal did not finish still holds its ports.
    deploying.backend.during("remove", || {
        Err(vsdeploy_backend::BackendError::failed("rm"))
    });
    let removal = InstallationRemove {
        installation: staging,
    };
    assert!(refusal(&deploying.run(removal, None)).contains("rm"));
    let refused = refusal(&deploying.prepare(production, second, none()));
    assert!(refused.contains("already published"), "{refused}");
}

/// Two Prepares that look at the same time: the second one to record its Plan
/// finds the port taken.
#[test]
fn a_port_prepared_meanwhile_is_refused_when_the_plan_is_recorded() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let staging = deploying.installation("staging");
    let production = deploying.installation("production");
    let first = deploying.push(staging, release, Some("8080"));
    let second = deploying.push(production, release, Some("8080"));
    let before = deploying.get(staging);
    prepared(&deploying.prepare(staging, first, none()));
    let after = deploying.get(staging);
    let stores = deploying.fixture.stores();
    let record = move |staging: &Installation| {
        use crate::store::{Store, testing::name};
        let mut store = Store::open(&stores, &name()).unwrap();
        let mut tx = store.write().unwrap();
        installations::update(&mut tx, staging).unwrap();
        tx.commit().unwrap();
    };
    record(&before);
    deploying.backend.during("render", move || {
        record(&after);
        Ok(())
    });
    let refused = refusal(&deploying.prepare(production, second, none()));
    let kept = "127.0.0.1:8080 is kept for the prepared version of Installation staging";
    assert!(refused.starts_with(kept), "{refused}");
    assert!(deploying.get(production).prepared().is_none());
}

/// Only what a Promote publishes in addition is tried, and before the old
/// version stops.
#[test]
fn a_port_another_program_holds_is_found_before_anything_stops() {
    let mut deploying = Deploying::new();
    let (id, running, next) = deploying.next_version();
    deploying.backend.during("listen", || {
        Err(vsdeploy_backend::BackendError::refused("in use"))
    });
    assert_eq!(refusal(&deploying.promote(id, next, none())), "in use");
    assert_eq!(deploying.calls(), ["verify 1", "listen 127.0.0.1:8081"]);
    let installation = deploying.get(id);
    assert_eq!(installation.active().unwrap().plan(), running);
    assert!(installation.attention().is_none());
    let _: Promoted = output(&deploying.promote(id, next, none()));
    deploying.calls();
    let same = installation.latest_revision().unwrap();
    let _ = deploying.deploy(id, same);
    let calls = deploying.calls();
    assert!(!calls.iter().any(|c| c.starts_with("listen")), "{calls:?}");
}

/// A Release removal, to show the removed Installation no longer holds it.
struct ReleaseRemoveOf(ReleaseId);
impl ReleaseRemoveOf {
    fn command(self) -> vsdeploy_domain::operation::command::ReleaseRemove {
        vsdeploy_domain::operation::command::ReleaseRemove { release: self.0 }
    }
}

#[test]
fn show_observes_the_active_plan_and_logs_come_as_a_private_download() {
    use crate::queries::{Probe, answer};
    use vsdeploy_protocol::{InstallationSelector, InstallationShow, QueryResult, RuntimeView};
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let show = InstallationShow {
        installation: InstallationSelector::Id(id),
        observe: true,
    };
    let store = |d: &Deploying| answer(&d.fixture.store, Some(PROJECT), &show.clone().into(), None);
    let QueryResult::Installation(detail) = store(&deploying).unwrap().result else {
        panic!("expected a detail");
    };
    assert_eq!(detail.runtime, Some(RuntimeView::NothingActive));
    let revision = deploying.push(id, release, None);
    deploying.deploy(id, revision);
    let mut work = crate::testing::FakeWork::default();
    let mut probe = Probe {
        observation: &deploying.backend,
        logs: &deploying.backend,
        work: &mut work,
    };
    let described = answer(
        &deploying.fixture.store,
        None,
        &vsdeploy_protocol::StoreDescribe {}.into(),
        Some(&mut probe),
    );
    let QueryResult::StoreDescription(described) = described.unwrap().result else {
        panic!("expected a description");
    };
    assert_eq!(described.backend_version, Some("5.4.2".parse().unwrap()));
    assert!(described.free_bytes.is_some());
    let shown = answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &show.clone().into(),
        Some(&mut probe),
    );
    let QueryResult::Installation(detail) = shown.unwrap().result else {
        panic!("expected a detail");
    };
    let Some(RuntimeView::Observed {
        autostart,
        isolated: Some(true),
        unread: None,
        services,
    }) = &detail.runtime
    else {
        panic!("expected an observation, got {:?}", detail.runtime);
    };
    assert!(*autostart);
    assert!(services.values().all(|s| s.current == Some(true)));
    logs_need_the_backend(&deploying, id, &mut probe);
}

/// Logs whose read empties the WAL of the database at this path, which
/// fails while a snapshot is open.
struct Checkpointing(std::path::PathBuf);
impl vsdeploy_backend::Logs for Checkpointing {
    fn read(
        &self,
        _: &vsdeploy_domain::plan::Plan,
        _: &vsdeploy_backend::LogRequest<'_>,
        _: &mut dyn vsdeploy_backend::Work,
    ) -> Result<vsdeploy_backend::LogText, BackendError> {
        let db = rusqlite::Connection::open(&self.0).unwrap();
        db.execute_batch("CREATE TABLE written_meanwhile (x); DROP TABLE written_meanwhile")
            .unwrap();
        let busy: i64 = db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, 0, "a snapshot is open");
        Ok(vsdeploy_backend::LogText {
            text: Vec::new(),
            truncated: false,
            cursor: None,
            lost: false,
        })
    }
}

fn logs_need_the_backend(
    deploying: &Deploying,
    id: InstallationId,
    probe: &mut crate::queries::Probe<'_>,
) {
    use crate::queries::answer;
    use vsdeploy_protocol::{InstallationLogs, LogLines, QueryResult};
    let logs = InstallationLogs {
        installation: id,
        services: std::collections::BTreeSet::new(),
        lines: LogLines::new(5).unwrap(),
        filter: vsdeploy_domain::logs::LogFilter::default(),
        after: None,
    };
    let answered = answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &logs.clone().into(),
        Some(probe),
    )
    .unwrap();
    assert_eq!(answered.download, b"2026-11-16T12:00:00.000Z app 5 lines\n");
    let QueryResult::Logs(download) = answered.result else {
        panic!("expected logs");
    };
    assert_eq!(download.payload.size(), 37);
    // The cursor of the answer, carried back, reads what came after it.
    let cursor = download.cursor.unwrap();
    assert_eq!(cursor.as_str(), "c1");
    let next = InstallationLogs {
        after: Some(cursor),
        ..logs.clone()
    };
    let answered = answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &next.into(),
        Some(probe),
    )
    .unwrap();
    assert_eq!(
        answered.download,
        b"2026-11-16T12:00:01.000Z app after c1\n"
    );
    // The backend may read for long: no snapshot is open meanwhile, which
    // would keep the WAL from being emptied.
    let reader = Checkpointing(deploying.fixture.store.root().path().join("store.sqlite3"));
    let mut reading = crate::queries::Probe {
        observation: probe.observation,
        logs: &reader,
        work: probe.work,
    };
    answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &logs.clone().into(),
        Some(&mut reading),
    )
    .unwrap();
    let without = answer(&deploying.fixture.store, Some(PROJECT), &logs.into(), None);
    assert!(without.is_err(), "logs need the backend");
}

/// A page continues after a number that no Revision has, as one does whose
/// last Revision was removed since.
#[test]
fn a_page_of_revisions_continues_after_one_that_is_gone() {
    use vsdeploy_domain::RevisionNumber;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revisions = [(); 2].map(|()| deploying.push(id, release, None));
    let db = deploying.fixture.store.read().unwrap();
    let page = |before| {
        let page = crate::store::revisions::page(&db, id, Some(before), 10).unwrap();
        page.iter()
            .map(vsdeploy_domain::revision::Revision::id)
            .collect::<Vec<_>>()
    };
    for beyond in [9, u64::MAX] {
        let all = page(RevisionNumber::new(beyond));
        assert_eq!(all, [revisions[1], revisions[0]]);
    }
    assert_eq!(page(RevisionNumber::new(2)), [revisions[0]]);
}

#[test]
fn revisions_come_newest_first_with_their_place_in_the_installation() {
    use crate::queries::answer;
    use vsdeploy_protocol::{PageLimit, QueryRequest, QueryResult, RevisionList, RevisionShow};
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    let second = deploying.push(id, release, None);
    let ask = |query: QueryRequest| {
        answer(&deploying.fixture.store, Some(PROJECT), &query, None)
            .unwrap()
            .result
    };
    let limit = |n| PageLimit::new(n).unwrap();
    let QueryResult::Revisions(page) = ask(RevisionList {
        installation: id,
        limit: limit(1),
        before: None,
    }
    .into()) else {
        panic!("expected Revisions");
    };
    let newest = &page.revisions[0];
    assert_eq!(newest.revision.id, second);
    assert!(newest.latest && !newest.active && !newest.prepared);
    assert_eq!(page.next, Some(newest.revision.number));
    let QueryResult::Revisions(rest) = ask(RevisionList {
        installation: id,
        limit: limit(10),
        before: page.next,
    }
    .into()) else {
        panic!("expected Revisions");
    };
    let ids: Vec<_> = rest
        .revisions
        .iter()
        .map(|entry| entry.revision.id)
        .collect();
    assert_eq!(ids, [first]);
    assert!(rest.revisions[0].active && !rest.revisions[0].latest);
    assert!(rest.revisions[0].has_run && !newest.has_run);
    assert_eq!(rest.next, None);
    let QueryResult::Revision(shown) = ask(RevisionShow {
        installation: id,
        revision: first,
    }
    .into()) else {
        panic!("expected a Revision");
    };
    assert_eq!(shown.revision.release, release);
    assert_eq!(shown.release_version.as_str(), "1.0.0");
}

#[test]
fn operations_come_newest_first_and_logs_after_an_offset() {
    use crate::queries::answer;
    use vsdeploy_domain::operation::OperationKind;
    use vsdeploy_protocol::{OperationList, PageLimit, QueryRequest, QueryResult};
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    deploying.push(id, release, None);
    let ask = |query: QueryRequest| {
        answer(&deploying.fixture.store, Some(PROJECT), &query, None)
            .unwrap()
            .result
    };
    let limit = |n| PageLimit::new(n).unwrap();
    let QueryResult::Operations(operations) = ask(OperationList {
        installation: Some(id),
        limit: limit(500),
        before: None,
        steps: true,
    }
    .into()) else {
        panic!("expected operations");
    };
    let kinds: Vec<_> = operations
        .operations
        .iter()
        .map(|o| o.operation.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            OperationKind::RevisionCreate,
            OperationKind::Promote,
            OperationKind::Check,
            OperationKind::Prepare,
            OperationKind::RevisionCreate,
        ]
    );
    let QueryResult::Operations(all) = ask(OperationList {
        installation: None,
        limit: limit(500),
        before: None,
        steps: true,
    }
    .into()) else {
        panic!("expected operations");
    };
    assert_eq!(
        all.operations.last().unwrap().operation.kind,
        OperationKind::ReleasePublish
    );
    let prepare = operations.operations[3].operation.operation;
    log_parts_follow_the_offset(&deploying, prepare);
}

/// The history still says which version an operation was about once that
/// version is gone.
#[test]
fn the_history_names_versions_that_were_removed() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.push(id, release, Some("8081"));
    let remove = RevisionRemove {
        installation: id,
        revision: first,
        prepared: false,
    };
    let _ = deploying.run(remove, None);
    let page = deploying.history(id, 10, None);
    assert_eq!(abouts(&page), [(1, None), (2, None), (1, None)]);
}

/// A Plan goes with its Revision: the steps that name only the Plan still say
/// which Revision it was of, and the next deploy which one it replaced.
#[test]
fn the_history_names_the_revisions_of_removed_plans() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    let second = deploying.push(id, release, Some("8081"));
    deploying.deploy(id, second);
    let before = abouts(&deploying.history(id, 10, None));
    let remove = RevisionRemove {
        installation: id,
        revision: first,
        prepared: false,
    };
    let _ = deploying.run(remove, None);
    let after = abouts(&deploying.history(id, 11, None));
    assert_eq!(after[0], (1, None), "the removal");
    assert_eq!(after[1..], before);
    assert!(before.contains(&(2, Some(1))), "{before:?}");
}

/// A command that gets another step between two pages moves up; the second
/// page still goes on where the first ended.
#[test]
fn a_page_goes_on_where_the_last_one_ended_when_a_command_grows() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    deploying.deploy(id, revision);
    let mut accepted = Vec::new();
    for _ in 0..3 {
        deploying.run(Start { installation: id }, None);
        accepted.push(
            deploying.history(id, 1, None).operations[0]
                .operation
                .operation,
        );
    }
    let [old, step, other] = accepted[..] else {
        panic!("expected three operations");
    };
    deploying.belongs_to(step, step);
    let ids = |page: &OperationPage| -> Vec<_> {
        let entries = page.operations.iter();
        entries.map(|entry| entry.operation.operation).collect()
    };
    let first = deploying.history(id, 2, None);
    assert_eq!(ids(&first), [other, step]);
    deploying.run(Start { installation: id }, None);
    let newest = deploying.history(id, 1, None).operations[0]
        .operation
        .operation;
    deploying.belongs_to(newest, step);
    assert_eq!(ids(&deploying.history(id, 1, first.next)), [old]);
    assert_eq!(ids(&deploying.history(id, 3, None)), [newest, other, old]);
}

/// The Revision each entry was about and the one it was to replace.
fn abouts(page: &OperationPage) -> Vec<(u64, Option<u64>)> {
    let entries = page.operations.iter();
    let abouts = entries.map(|entry| entry.about.as_ref().unwrap());
    abouts
        .map(|about| {
            let replaces = about.replaces.map(vsdeploy_domain::RevisionNumber::get);
            (about.revision.unwrap().get(), replaces)
        })
        .collect()
}

impl Deploying {
    /// A page of the history of an Installation.
    fn history(
        &self,
        installation: InstallationId,
        limit: u16,
        before: Option<vsdeploy_domain::OperationId>,
    ) -> OperationPage {
        let list = vsdeploy_protocol::OperationList {
            installation: Some(installation),
            limit: vsdeploy_protocol::PageLimit::new(limit).unwrap(),
            before,
            steps: false,
        };
        let answer = crate::queries::answer(&self.fixture.store, Some(PROJECT), &list.into(), None);
        let vsdeploy_protocol::QueryResult::Operations(page) = answer.unwrap().result else {
            panic!("expected operations");
        };
        page
    }
    /// Make an operation a step of the command that began with `first`.
    fn belongs_to(
        &mut self,
        operation: vsdeploy_domain::OperationId,
        first: vsdeploy_domain::OperationId,
    ) {
        let tx = self.fixture.store.write().unwrap();
        tx.execute(
            "UPDATE operations SET chain = 'Deploy', chain_first = ?2 WHERE id = ?1",
            [operation.to_string(), first.to_string()],
        )
        .unwrap();
        tx.commit().unwrap();
    }
}

/// An operation's log comes in parts from an offset, completes once the
/// operation has finished, and an offset past the end answers nothing.
fn log_parts_follow_the_offset(deploying: &Deploying, prepare: vsdeploy_domain::OperationId) {
    use crate::queries::answer;
    use vsdeploy_protocol::{OperationLog, QueryResult};
    let mut log =
        crate::store::logs::OperationLog::open(deploying.fixture.store.root(), prepare).unwrap();
    log.line("rendered the plan");
    log.line("created a volume");
    drop(log);
    let read = |offset| {
        answer(
            &deploying.fixture.store,
            Some(PROJECT),
            &OperationLog {
                operation: prepare,
                offset,
            }
            .into(),
            None,
        )
        .unwrap()
    };
    let whole = read(0);
    let QueryResult::OperationLogPart(part) = &whole.result else {
        panic!("expected a log part");
    };
    assert!(part.complete, "a finished operation's log is complete");
    assert_eq!(part.next, whole.download.len() as u64);
    let text = String::from_utf8(whole.download.clone()).unwrap();
    assert!(
        text.contains(" rendered the plan\n") && text.ends_with(" created a volume\n"),
        "{text}"
    );
    let tail = read(part.next - 1);
    assert_eq!(tail.download, whole.download[whole.download.len() - 1..]);
    let QueryResult::OperationLogPart(beyond) = read(part.next + 100).result else {
        panic!("expected a log part");
    };
    assert_eq!((beyond.offset, beyond.next), (part.next, part.next));
}

#[test]
fn a_revision_that_neither_runs_nor_is_prepared_goes_with_its_plans_checks_and_files() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let remove = |deploying: &mut Deploying, revision| {
        deploying.run(
            RevisionRemove {
                installation: id,
                revision,
                prepared: false,
            },
            None,
        )
    };
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    assert!(refusal(&remove(&mut deploying, first)).contains("is active"));
    let second = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, second, none()));
    assert!(refusal(&remove(&mut deploying, second)).contains("is prepared"));
    // The newest Revision, never prepared, may go; the newest of the others replaces it.
    let third = deploying.push(id, release, None);
    let stale = deploying
        .fixture
        .store
        .root()
        .config(id, vsdeploy_domain::Digest::of(b"old"));
    std::fs::write(&stale, b"old").unwrap();
    deploying.calls();
    let removed: RemovedRevision = output(&remove(&mut deploying, third));
    assert_eq!((removed.revision, removed.configs), (third, 1));
    assert_eq!(removed.release_version.as_str(), "1.0.0");
    assert_eq!(deploying.get(id).latest_revision(), Some(second));
    assert!(!stale.exists(), "a payload no Revision uses goes");
    assert_eq!(deploying.calls(), ["retain 1 configs"]);
    // Once the second runs, the first goes with its Plan and the Check that
    // named it as what ran when the second was checked.
    let _: CheckOutcome = output(&deploying.check(id, plan));
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    let _: RemovedRevision = output(&remove(&mut deploying, first));
    let db = deploying.fixture.store.read().unwrap();
    assert!(revisions::get(&db, first).unwrap().is_none());
    assert_eq!(
        crate::store::checks::of_plan(&db, plan).unwrap().len(),
        0,
        "the Check of the second named the first as running"
    );
    drop(db);
    assert_eq!(deploying.get(id).active().unwrap().revision(), second);
    let again = crate::testing::refused(
        &mut deploying.fixture.store,
        RevisionRemove {
            installation: id,
            revision: first,
            prepared: false,
        }
        .into(),
        None,
    );
    assert_eq!(
        again.to_string(),
        format!("Revision {first} of Installation {id} not found")
    );
}

/// D25: an operation answers with what it did, built from the records: the
/// Release with who made each image, the pushed Revision with its changes,
/// the Plan with what it will do to each service, each check with its output.
#[test]
fn publish_push_prepare_and_check_answer_with_their_objects() {
    use vsdeploy_protocol::OperationDetail;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let publish = deploying.last.unwrap();
    let OperationDetail::Published(published) = deploying.detail() else {
        panic!("a publish shows its Release");
    };
    assert_eq!(published.summary.id, release);
    assert!(published.artifacts.values().all(|a| a.made_by == publish));
    let id = deploying.installation("main");
    let OperationDetail::InstallationCreated(created) = deploying.detail() else {
        panic!("a create shows the Installation");
    };
    assert_eq!(created.name.as_str(), "main");
    let first = deploying.push(id, release, Some("8080"));
    let second = deploying.push(id, release, Some("8081"));
    let OperationDetail::RevisionCreated(pushed) = deploying.detail() else {
        panic!("a push shows its Revision");
    };
    let changes = pushed.changes.unwrap();
    assert_eq!(changes.base, first);
    assert!(changes.settings.len() == 1 && changes.changed.is_empty());
    let plan = prepared(&deploying.prepare(id, second, none()));
    let OperationDetail::Prepared(view) = deploying.detail() else {
        panic!("a prepare shows its Plan");
    };
    assert_eq!(view.plan, plan);
    assert!(view.effects.values().all(|effect| *effect == NEW));
    assert_eq!(view.created, [LogicalName::new("data").unwrap()]);
    deploying.backend.check_fails.set(true);
    let _: CheckOutcome = output(&deploying.check(id, plan));
    let vsdeploy_protocol::OperationDetail::Checked(check) = deploying.detail() else {
        panic!("a check shows its runs");
    };
    assert!(!check.passed);
    assert!(
        check.runs[0].output.contains("example password"),
        "{check:?}"
    );
    assert_eq!(deploying.view().installation_name.unwrap().as_str(), "main");
    assert!(deploying.view().project_name.is_some());
}

/// What a first deploy does to every service.
const NEW: ServiceEffect = ServiceEffect {
    action: Action::Start,
    cause: Cause::Difference(Difference::New),
};

/// D25: a Promote answers with what runs and what happened to each service;
/// the Release records its start; a stop answers with the stopped Installation.
#[test]
fn promote_and_stop_answer_with_what_runs() {
    use vsdeploy_protocol::OperationDetail;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, Some("8081"));
    deploying.deploy(id, first);
    let OperationDetail::Started {
        installation,
        effects,
    } = deploying.detail()
    else {
        panic!("a promote shows what runs");
    };
    assert_eq!(installation.active.unwrap().selection.revision(), first);
    assert!(installation.since.is_some());
    assert!(effects.values().all(|effect| *effect == NEW));
    let db = deploying.fixture.store.read().unwrap();
    let started = crate::store::releases::last_start(&db, release).unwrap();
    assert!(started.is_some(), "the Release records its start");
    drop(db);
    // Only the application changes: the database keeps running.
    *deploying.backend.application_image.borrow_mut() = b" 2".to_vec();
    let second = deploying.push(id, release, Some("8081"));
    deploying.deploy(id, second);
    let OperationDetail::Started { effects, .. } = deploying.detail() else {
        panic!("a promote shows what runs");
    };
    let app = effects[&LogicalName::new("app").unwrap()];
    let image = Difference::Changed {
        image: true,
        configuration: false,
        definition: false,
    };
    assert_eq!(
        (app.action, app.cause),
        (Action::Replace, Cause::Difference(image))
    );
    let db = effects[&LogicalName::new("db").unwrap()];
    assert_eq!(db.action, Action::Keep);
    // A restart does to every service what was asked.
    let _: Selection = output(&deploying.run(Restart { installation: id }, None));
    let OperationDetail::Started { effects, .. } = deploying.detail() else {
        panic!("a restart shows what runs");
    };
    let asked = ServiceEffect::requested(Action::Restart);
    assert!(effects.len() == 2 && effects.values().all(|effect| *effect == asked));
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    let OperationDetail::Stopped(stopped) = deploying.detail() else {
        panic!("a stop shows the Installation");
    };
    assert_eq!(stopped.run_intent, RunIntent::Stopped);
}

/// A list observes every listed Installation in one look at the backend, and
/// a show that only needs the records observes
/// nothing.
#[test]
fn a_list_observes_its_installations_together_and_records_alone_observe_nothing() {
    use crate::queries::{Probe, answer};
    use vsdeploy_protocol::{
        InstallationList, InstallationSelector, InstallationShow, PageLimit, QueryResult,
    };
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    for name in ["main", "second"] {
        let id = deploying.installation(name);
        let revision = deploying.push(id, release, None);
        deploying.deploy(id, revision);
    }
    let idle = deploying.installation("idle");
    deploying.calls();
    let mut work = crate::testing::FakeWork::default();
    let mut probe = Probe {
        observation: &deploying.backend,
        logs: &deploying.backend,
        work: &mut work,
    };
    let list = InstallationList {
        limit: PageLimit::new(20).unwrap(),
        after: None,
    };
    let listed = answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &list.into(),
        Some(&mut probe),
    );
    let QueryResult::Installations(page) = listed.unwrap().result else {
        panic!("a list answers with a page");
    };
    assert_eq!(page.installations.len(), 3);
    assert_eq!(deploying.calls(), ["observe 2 plans"]);
    let records = InstallationShow {
        installation: InstallationSelector::Id(idle),
        observe: false,
    };
    let mut probe = Probe {
        observation: &deploying.backend,
        logs: &deploying.backend,
        work: &mut work,
    };
    let shown = answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &records.into(),
        Some(&mut probe),
    );
    let QueryResult::Installation(detail) = shown.unwrap().result else {
        panic!("a show answers with a detail");
    };
    assert_eq!(detail.runtime, None);
    let left = deploying.calls();
    assert!(left.is_empty(), "{left:?}");
}

/// D37: what a Prepare and a Promote say they do is their own record, so it
/// stays the same when the Revision they were compared with is removed.
#[test]
fn the_effects_of_a_deploy_stay_when_what_it_was_compared_with_is_removed() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    use vsdeploy_protocol::OperationDetail;
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, release, None);
    deploying.deploy(id, first);
    *deploying.backend.application_image.borrow_mut() = b" 2".to_vec();
    let second = deploying.push(id, release, None);
    let plan = prepared(&deploying.prepare(id, second, none()));
    let prepare = deploying.last;
    let _: CheckOutcome = output(&deploying.check(id, plan));
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    let promote = deploying.last;
    let effects = |deploying: &mut Deploying, operation| {
        deploying.last = operation;
        match deploying.detail() {
            OperationDetail::Prepared(view) => view.effects,
            OperationDetail::Started { effects, .. } => effects,
            other @ (OperationDetail::Published(_)
            | OperationDetail::InstallationCreated(_)
            | OperationDetail::RevisionCreated(_)
            | OperationDetail::Settled(_)
            | OperationDetail::Checked(_)
            | OperationDetail::Checking(_)
            | OperationDetail::Stopped(_)
            | OperationDetail::Cancelled(_)
            | OperationDetail::NetworkCreated(_)
            | OperationDetail::Ran(_)
            | OperationDetail::Gone) => panic!("neither a Plan nor what runs: {other:?}"),
        }
    };
    let before = [prepare, promote].map(|operation| effects(&mut deploying, operation));
    let name = |text: &str| LogicalName::new(text).unwrap();
    assert_eq!(before[0], before[1], "a Promote does what its Plan said");
    assert_eq!(before[0][&name("app")].action, Action::Replace);
    assert_eq!(before[0][&name("db")].action, Action::Keep);
    let removal = RevisionRemove {
        installation: id,
        revision: first,
        prepared: false,
    };
    let removed = deploying.run(removal, None);
    assert!(
        matches!(removed, OperationState::Succeeded { .. }),
        "{removed:?}"
    );
    let after = [prepare, promote].map(|operation| effects(&mut deploying, operation));
    assert_eq!(after, before);
}

/// The Revision that ran before the active one, as `rollback` asks for it.
fn previous_revision(deploying: &Deploying, id: InstallationId) -> RevisionId {
    use vsdeploy_protocol::{
        InstallationSelector, QueryResult,
        selector::{Lookup, Resolve, RevisionLookup},
    };
    let previous = Resolve {
        lookups: vec![Lookup::Revision {
            installation: InstallationSelector::Id(id),
            revision: RevisionLookup::Previous,
        }],
    };
    let answered = crate::queries::answer(
        &deploying.fixture.store,
        Some(PROJECT),
        &previous.into(),
        None,
    );
    let QueryResult::Resolved(resolved) = answered.unwrap().result else {
        panic!("a resolution answers with what it found");
    };
    let vsdeploy_domain::Reference::Revision { revision, .. } = resolved.found[0].reference else {
        panic!("a Revision lookup finds a Revision");
    };
    revision
}

/// The host's clock may be set back between two runs: what ran before what is
/// active is told by the order of the operations, not by their times.
#[test]
fn the_previous_revision_does_not_depend_on_the_clock() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revisions = [None, Some("8081"), Some("8082")].map(|port| {
        let revision = deploying.push(id, release, port);
        deploying.deploy(id, revision);
        revision
    });
    let last = deploying.last.unwrap().to_string();
    let tx = deploying.fixture.store.write().unwrap();
    tx.execute(
        "UPDATE operations SET finished_at = 1 WHERE id = ?1",
        [last],
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(previous_revision(&deploying, id), revisions[1]);
}

/// D36: going back deploys a copy of the earlier Revision as the newest. Its
/// Promote must allow the downgrade, which becomes the baseline, so the next
/// deploy forward needs no override; "the previous Revision" is then the one
/// that ran before the copy.
#[test]
fn a_rollback_deploys_a_copy_and_moves_the_baseline() {
    use vsdeploy_domain::{ReleaseSequence, RevisionNumber, operation::command::RevisionCopy};
    use vsdeploy_protocol::OperationDetail;
    let mut deploying = Deploying::new();
    let (old, new) = (deploying.publish(), deploying.publish());
    let id = deploying.installation("main");
    let first = deploying.push(id, old, None);
    deploying.deploy(id, first);
    let second = deploying.push(id, new, None);
    deploying.deploy(id, second);
    assert_eq!(deploying.get(id).baseline(), Some(ReleaseSequence::new(2)));

    let copy = RevisionCopy {
        installation: id,
        from: first,
        newest: RevisionNumber::new(2),
    };
    let copied: RevisionId = output(&deploying.run(copy, None));
    let OperationDetail::RevisionCreated(entry) = deploying.detail() else {
        panic!("a copy shows its Revision");
    };
    let source = entry.revision.copied_from.unwrap();
    assert_eq!((source.revision, source.number.get()), (first, 1));
    assert!(entry.latest && !entry.has_run);

    let plan = prepared(&deploying.prepare(id, copied, none()));
    let checked: CheckOutcome = output(&deploying.check(id, plan));
    assert!(checked.passed);
    let refused = refusal(&deploying.promote(id, plan, none()));
    assert!(
        refused.contains("Release 1 is older than Release 2, the Installation's baseline"),
        "{refused}"
    );
    let allowed = Promote {
        installation: id,
        plan,
        allow_downgrade: true,
        restart: none(),
    };
    // A downgrade that does not become ready leaves the baseline: the old
    // version is not the line to compare with until it runs.
    deploying.backend.not_ready.set(true);
    let failed = deploying.run(allowed.clone(), None);
    assert!(
        matches!(failed, OperationState::Failed { .. }),
        "{failed:?}"
    );
    assert_eq!(deploying.get(id).baseline(), Some(ReleaseSequence::new(2)));
    deploying.backend.not_ready.set(false);
    let plan = prepared(&deploying.prepare(id, copied, none()));
    let checked: CheckOutcome = output(&deploying.check(id, plan));
    assert!(checked.passed);
    let allowed = Promote { plan, ..allowed };
    let _: Promoted = output(&deploying.run(allowed, None));
    let installation = deploying.get(id);
    assert_eq!(installation.baseline(), Some(ReleaseSequence::FIRST));
    assert_eq!(installation.active().map(|s| s.revision()), Some(copied));
    assert_eq!(installation.latest_revision(), Some(copied));

    assert_eq!(previous_revision(&deploying, id), second);

    let third = deploying.push(id, new, None);
    deploying.deploy(id, third);
    assert_eq!(deploying.get(id).baseline(), Some(ReleaseSequence::new(2)));
}
