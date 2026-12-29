use crate::{
    pipeline::{Accepted, NotAccepted, Pipeline, Ports, RunOutcome},
    queries::answer,
    store::{
        networks,
        testing::{Fixture, PROJECT},
    },
    testing::{FakeArtifacts, FakeDefinitions, FakeQuiescence, FakeWork, FixedClock},
};
use vsdeploy_domain::{
    NetworkId, NetworkName, OperationId, ProjectId, Version,
    installation::Lifecycle,
    operation::{
        OperationRequest, OperationResult, OperationState, Scope,
        command::{Cancel, InstallationCreate, NetworkCreate, NetworkRemove},
    },
};
use vsdeploy_protocol::{ErrorCode, NetworkList, NetworkShow, PageLimit, QueryResult, Submission};

fn submission(project: Option<ProjectId>, request: impl Into<OperationRequest>) -> Submission {
    Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: project,
        request: request.into(),
    }
}

fn accept(fixture: &mut Fixture, submission: &Submission) -> Result<Accepted, NotAccepted> {
    let version = Version::new("0.9.0").unwrap();
    Pipeline::new(&mut fixture.store, &FixedClock, version).accept(submission)
}

/// Run an accepted operation as its worker would.
fn work(fixture: &mut Fixture, operation: OperationId) -> OperationState {
    let mut ports = Ports {
        artifacts: &FakeArtifacts::default(),
        definitions: &FakeDefinitions::default(),
        quiescence: &FakeQuiescence::default(),
        deploy: None,
        work: &mut FakeWork::default(),
    };
    let version = Version::new("0.9.0").unwrap();
    let mut pipeline = Pipeline::new(&mut fixture.store, &FixedClock, version);
    let RunOutcome::Finished(state) = pipeline.run(operation, &mut ports).unwrap() else {
        panic!("expected a finished run");
    };
    state
}

/// Send a command from outside of any Project and run it.
fn run(fixture: &mut Fixture, request: impl Into<OperationRequest>) -> OperationState {
    let submission = submission(None, request);
    let Accepted::Launch { lock, .. } = accept(fixture, &submission).unwrap() else {
        panic!("expected a launch");
    };
    drop(lock);
    work(fixture, submission.operation)
}

fn create(name: &str) -> NetworkCreate {
    NetworkCreate {
        name: name.parse().unwrap(),
    }
}

fn created(fixture: &mut Fixture, name: &str) -> NetworkId {
    let state = run(fixture, create(name));
    let OperationState::Succeeded {
        result: OperationResult::Network(id),
    } = state
    else {
        panic!("expected a network, got {state:?}");
    };
    id
}

fn failure(state: OperationState) -> String {
    let OperationState::Failed { error, .. } = state else {
        panic!("expected a failure, got {state:?}");
    };
    error.to_string()
}

fn names(fixture: &Fixture, after: Option<&str>, limit: u16) -> (Vec<String>, Option<NetworkName>) {
    let query = NetworkList {
        limit: PageLimit::new(limit).unwrap(),
        after: after.map(|name| name.parse().unwrap()),
    };
    let answered = answer(&fixture.store, None, &query.into(), None).unwrap();
    let QueryResult::Networks(page) = answered.result else {
        panic!("expected networks");
    };
    let names = page.networks.iter().map(|network| network.name.to_string());
    (names.collect(), page.next)
}

#[test]
fn a_network_belongs_to_the_store_and_needs_no_project() {
    let mut fixture = Fixture::new();
    for name in ["edge", "backend", "metrics"] {
        created(&mut fixture, name);
    }
    let (first, next) = names(&fixture, None, 2);
    assert_eq!(first, ["backend", "edge"]);
    assert_eq!(next.as_ref().map(NetworkName::as_str), Some("edge"));
    assert_eq!(names(&fixture, Some("edge"), 2).0, ["metrics"]);

    // Another Project of the same Store finds it as well.
    let show = NetworkShow {
        name: "edge".parse().unwrap(),
    };
    for project in [None, Some(PROJECT), Some(ProjectId::generate())] {
        answer(&fixture.store, project, &show.clone().into(), None).unwrap();
    }
    let missing = NetworkShow {
        name: "other".parse().unwrap(),
    };
    let error = answer(&fixture.store, None, &missing.into(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[test]
fn a_creation_sent_again_answers_with_the_first_one() {
    let mut fixture = Fixture::new();
    let submission = submission(None, create("edge"));
    let Accepted::Launch { lock, .. } = accept(&mut fixture, &submission).unwrap() else {
        panic!("expected a launch");
    };
    drop(lock);
    let first = work(&mut fixture, submission.operation);
    let Accepted::Existing(again) = accept(&mut fixture, &submission).unwrap() else {
        panic!("expected the recorded operation");
    };
    assert_eq!(again.state(), &first);
    assert_eq!(again.scope(), Scope::store(fixture.store.info().id));
    assert_eq!(names(&fixture, None, 10).0, ["edge"]);
}

#[test]
fn a_name_is_taken_until_its_network_is_removed() {
    let mut fixture = Fixture::new();
    let first = created(&mut fixture, "edge");
    let error = failure(run(&mut fixture, create("edge")));
    assert!(error.contains("edge"), "{error}");
    let removed = run(&mut fixture, NetworkRemove { network: first });
    assert!(
        matches!(&removed, OperationState::Succeeded { result: OperationResult::NetworkRemoved(network) } if network.name.as_str() == "edge"),
        "{removed:?}"
    );
    assert_eq!(names(&fixture, None, 10).0.len(), 0);
    assert_ne!(created(&mut fixture, "edge"), first);
    failure(run(&mut fixture, NetworkRemove { network: first }));
}

#[test]
fn an_interrupted_removal_is_finished_by_a_repeat() {
    let mut fixture = Fixture::new();
    let id = created(&mut fixture, "edge");
    // As if a removal stopped right after recording `Deleting`.
    let mut network = networks::get(&fixture.store.read().unwrap(), id)
        .unwrap()
        .unwrap();
    network
        .begin_removal(Vec::new(), network.created_by())
        .unwrap();
    let mut tx = fixture.store.write().unwrap();
    networks::update(&mut tx, &network).unwrap();
    tx.commit().unwrap();
    // It still holds its name.
    failure(run(&mut fixture, create("edge")));
    let state = run(&mut fixture, NetworkRemove { network: id });
    assert!(
        matches!(state, OperationState::Succeeded { .. }),
        "{state:?}"
    );
    let network = networks::get(&fixture.store.read().unwrap(), id).unwrap();
    assert!(matches!(
        network.unwrap().lifecycle(),
        Lifecycle::Removed { .. }
    ));
}

#[test]
fn a_removal_waits_for_the_one_that_runs() {
    let mut fixture = Fixture::new();
    let id = created(&mut fixture, "edge");
    let running = submission(None, NetworkRemove { network: id });
    accept(&mut fixture, &running).unwrap();
    let mut network = networks::get(&fixture.store.read().unwrap(), id)
        .unwrap()
        .unwrap();
    network
        .begin_removal(Vec::new(), running.operation)
        .unwrap();
    let mut tx = fixture.store.write().unwrap();
    networks::update(&mut tx, &network).unwrap();
    tx.commit().unwrap();
    let error = failure(run(&mut fixture, NetworkRemove { network: id }));
    assert!(error.contains(&running.operation.to_string()), "{error}");
}

#[test]
fn a_cancel_of_a_store_operation_needs_no_project() {
    let mut fixture = Fixture::new();
    let target = submission(None, create("edge"));
    accept(&mut fixture, &target).unwrap();
    let cancel = submission(
        None,
        Cancel {
            operation: target.operation,
        },
    );
    let Accepted::Done(done) = accept(&mut fixture, &cancel).unwrap() else {
        panic!("a Cancel finishes at acceptance");
    };
    assert_eq!(done.scope(), Scope::store(fixture.store.info().id));
    let error = failure(work(&mut fixture, target.operation));
    assert!(error.contains("cancelled"), "{error}");
}

#[test]
fn an_object_of_a_project_is_not_reached_without_it() {
    let mut fixture = Fixture::new();
    let project_command = submission(
        None,
        InstallationCreate {
            name: "main".parse().unwrap(),
            settings: vsdeploy_domain::settings::SettingsInput::default(),
        },
    );
    let error = accept(&mut fixture, &project_command).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidRequest);
    assert!(error.to_string().contains("names no Project"), "{error}");
}
