use super::command::*;
use super::*;
use crate::payload::Payload;
use crate::{
    id::{NetworkId, PlanId, ReleaseId, RevisionId},
    rule::RuleError,
    testing::{PROJECT, at},
    value::{Digest, InstallationName, ProjectName, Timestamp, Version},
};

fn installation() -> InstallationId {
    InstallationId::generate()
}

/// One command of every kind; the Installation commands act on `target`.
fn commands(target: InstallationId) -> Vec<OperationRequest> {
    let mut commands = project_commands();
    commands.push(revision_create(target));
    commands.extend(deploy_commands(target));
    commands
}

fn project_commands() -> Vec<OperationRequest> {
    let package = Payload::of(b"bytes").unwrap();
    let project_name = ProjectName::new("app").unwrap();
    let name = InstallationName::new("main").unwrap();
    let release = ReleaseId::generate();
    vec![
        ReleasePublish {
            project_name,
            package,
            no_cache: false,
        }
        .into(),
        ReleaseRemove { release }.into(),
        InstallationCreate {
            name,
            settings: crate::settings::SettingsInput::default(),
        }
        .into(),
        Cancel {
            operation: OperationId::generate(),
        }
        .into(),
        NetworkCreate {
            name: "edge".parse().unwrap(),
        }
        .into(),
        NetworkRemove {
            network: NetworkId::generate(),
        }
        .into(),
    ]
}

fn revision_create(installation: InstallationId) -> OperationRequest {
    RevisionCreate {
        installation,
        release: ReleaseId::generate(),
        configs: Payload::of(b"configs").unwrap(),
        input: crate::settings::SettingsInput::default(),
        base: None,
        allow_stale: false,
        allow_rolled_back: false,
    }
    .into()
}

fn deploy_commands(installation: InstallationId) -> Vec<OperationRequest> {
    let (revision, plan) = (RevisionId::generate(), PlanId::generate());
    let strategy = crate::plan::Strategy::replace(std::collections::BTreeSet::new());
    vec![
        InstallationRemove { installation }.into(),
        InstallationConfigure {
            installation,
            release: None,
            settings: crate::settings::SettingsInput::default(),
            allow_rolled_back: false,
        }
        .into(),
        RevisionCopy {
            installation,
            from: revision,
            newest: crate::value::RevisionNumber::FIRST,
        }
        .into(),
        RevisionRemove {
            installation,
            revision,
            prepared: false,
        }
        .into(),
        Prepare {
            installation,
            revision,
            strategy,
            allow_rolled_back: false,
        }
        .into(),
        Check { installation, plan }.into(),
        Promote {
            installation,
            plan,
            allow_downgrade: false,
            restart: std::collections::BTreeSet::new(),
        }
        .into(),
        Start { installation }.into(),
        Stop { installation }.into(),
        Restart { installation }.into(),
        Run {
            installation,
            revision: None,
            service: "app".parse().unwrap(),
            command: crate::exec::CommandLine::new(vec!["migrate".to_owned()]).unwrap(),
            limit: crate::once::TimeLimit::from_seconds(60).unwrap(),
        }
        .into(),
    ]
}

fn scope_for(request: &OperationRequest) -> Scope {
    let store = StoreId::generate();
    match request.info().subject() {
        Subject::Store | Subject::Network(_) => Scope::store(store),
        Subject::Installation(id) => Scope::installation(store, PROJECT, id),
        Subject::Project | Subject::Release(_) | Subject::Operation(_) => {
            Scope::project(store, PROJECT)
        }
    }
}

fn new(request: OperationRequest, access: AccessClass) -> NewOperation {
    NewOperation {
        step_of: None,
        id: OperationId::generate(),
        request_digest: Digest::of(b"request"),
        scope: scope_for(&request),
        request,
        access,
        server_version: Version::new("0.8.0-dev").unwrap(),
        accepted_at: at(1),
    }
}

fn accepted<C: Command>(command: C) -> Operation {
    let request: OperationRequest = command.into();
    let access = match request.info().access() {
        Access::Class(class) => class,
        Access::OfSubject => AccessClass::Destructive,
    };
    Operation::accept(new(request, access)).unwrap()
}

#[test]
fn every_command_declares_its_kind_target_and_access() {
    let target = installation();
    let requests = commands(target);
    let mut kinds: Vec<_> = requests.iter().map(|r| r.info().kind()).collect();
    kinds.dedup();
    assert_eq!(kinds.len(), 18, "one sample per kind");
    for request in &requests {
        let info = request.info();
        match info.kind() {
            OperationKind::ReleasePublish | OperationKind::InstallationCreate => {
                assert_eq!(info.subject(), Subject::Project);
            }
            OperationKind::ReleaseRemove => assert!(matches!(info.subject(), Subject::Release(_))),
            OperationKind::NetworkCreate => assert_eq!(info.subject(), Subject::Store),
            OperationKind::NetworkRemove => assert!(matches!(info.subject(), Subject::Network(_))),
            OperationKind::Cancel => {
                assert!(matches!(info.subject(), Subject::Operation(_)));
                assert_eq!(info.access(), Access::OfSubject);
            }
            OperationKind::InstallationRemove => {
                assert_eq!(info.subject(), Subject::Installation(target));
                assert_eq!(info.access(), Access::Class(AccessClass::Destructive));
            }
            OperationKind::InstallationConfigure
            | OperationKind::RevisionCreate
            | OperationKind::RevisionCopy
            | OperationKind::RevisionRemove
            | OperationKind::Prepare
            | OperationKind::Check
            | OperationKind::Promote
            | OperationKind::Start
            | OperationKind::Stop
            | OperationKind::Restart
            | OperationKind::Run => {
                assert_eq!(info.subject(), Subject::Installation(target));
                assert_eq!(info.access(), Access::Class(AccessClass::Mutation));
            }
        }
        assert!(info.owns_phase(Phase::Recording));
    }
    let uploads = requests
        .iter()
        .filter(|r| r.info().content().is_some())
        .count();
    assert_eq!(uploads, 2, "publish and Draft put carry bytes");
}

#[test]
fn a_promote_that_allows_a_downgrade_or_restarts_named_services_is_destructive() {
    let promote = Promote {
        installation: installation(),
        plan: PlanId::generate(),
        allow_downgrade: true,
        restart: std::collections::BTreeSet::new(),
    };
    assert_eq!(
        Command::access(&promote),
        Access::Class(AccessClass::Destructive)
    );
    let restarting = Promote {
        allow_downgrade: false,
        restart: [crate::value::LogicalName::new("db").unwrap()].into(),
        ..promote
    };
    assert_eq!(
        Command::access(&restarting),
        Access::Class(AccessClass::Destructive)
    );
}

#[test]
fn phases_and_outputs_belong_to_their_command() {
    let promote: OperationRequest = Promote {
        installation: installation(),
        plan: PlanId::generate(),
        allow_downgrade: false,
        restart: std::collections::BTreeSet::new(),
    }
    .into();
    let info = promote.info();
    assert!(info.owns_phase(Phase::Promote(PromotePhase::StoppingApplication)));
    assert!(!info.owns_phase(Phase::Control(ControlPhase::Stopping)));
    assert!(!info.accepts(&OperationResult::Done));
    let stop: OperationRequest = Stop {
        installation: installation(),
    }
    .into();
    assert!(
        stop.info()
            .owns_phase(Phase::Control(ControlPhase::Stopping))
    );
    assert!(stop.info().accepts(&OperationResult::Done));
    let cancel: OperationRequest = Cancel {
        operation: OperationId::generate(),
    }
    .into();
    assert!(
        !cancel
            .info()
            .owns_phase(Phase::Control(ControlPhase::Stopping))
    );
}

#[test]
fn scope_and_access_must_fit_the_command() {
    let target = installation();
    let start: OperationRequest = Start {
        installation: target,
    }
    .into();
    let mut other_installation = new(start.clone(), AccessClass::Mutation);
    other_installation.scope = Scope::installation(StoreId::generate(), PROJECT, installation());
    assert_eq!(
        Operation::accept(other_installation).unwrap_err(),
        RuleError::Scope
    );
    let mut project_scope = new(start.clone(), AccessClass::Mutation);
    project_scope.scope = Scope::project(StoreId::generate(), PROJECT);
    assert_eq!(
        Operation::accept(project_scope).unwrap_err(),
        RuleError::Scope
    );
    assert_eq!(
        Operation::accept(new(start, AccessClass::Read)).unwrap_err(),
        RuleError::InvalidRecord("operation"),
        "the access class follows the command"
    );
    let cancel = Operation::accept(new(
        Cancel {
            operation: OperationId::generate(),
        }
        .into(),
        AccessClass::Destructive,
    ));
    assert_eq!(
        cancel.unwrap().access(),
        AccessClass::Destructive,
        "a Cancel takes its target's class"
    );
}

#[test]
fn a_resubmission_must_carry_the_same_request_digest() {
    let operation = accepted(Stop {
        installation: installation(),
    });
    assert!(operation.check_resubmission(Digest::of(b"request")).is_ok());
    assert_eq!(
        operation
            .check_resubmission(Digest::of(b"other"))
            .unwrap_err(),
        RuleError::RequestMismatch(operation.id())
    );
}

#[test]
fn handlers_work_through_the_typed_view_of_their_command() {
    let mut operation = accepted(Check {
        installation: installation(),
        plan: PlanId::generate(),
    });
    assert!(matches!(
        operation.running::<Promote>(),
        Err(RuleError::KindMismatch)
    ));
    let mut running = operation.running::<Check>().unwrap();
    running.enter(CheckPhase::RunningChecks).unwrap();
    running.record().unwrap();
    let outcome = CheckOutcome {
        check: CheckId::from_operation(OperationId::generate()),
        passed: true,
    };
    running.succeed(outcome, at(3)).unwrap();
    assert_eq!(
        operation.state(),
        &OperationState::Succeeded {
            result: OperationResult::Check(outcome)
        }
    );
    assert_eq!(operation.finished_at(), Some(at(3)));
    assert_eq!(
        CheckOutcome::try_from(OperationResult::Check(outcome)),
        Ok(outcome)
    );
    assert!(crate::operation::Prepared::try_from(OperationResult::Check(outcome)).is_err());
}

#[test]
fn finished_operations_never_change_again() {
    let mut operation = accepted(Restart {
        installation: installation(),
    });
    operation
        .running::<Restart>()
        .unwrap()
        .enter(ControlPhase::Stopping)
        .unwrap();
    let reason = Reason::new("unit failed").unwrap();
    operation
        .fail(
            reason.clone(),
            Some(crate::Remedy::PullFirst),
            Vec::new(),
            at(4),
        )
        .unwrap();
    assert_eq!(
        operation.state(),
        &OperationState::Failed {
            phase: Some(Phase::Control(ControlPhase::Stopping)),
            error: reason.clone(),
            remedy: Some(crate::Remedy::PullFirst),
            symptoms: Vec::new(),
        }
    );
    let id = operation.id();
    assert_eq!(
        operation
            .running::<Restart>()
            .unwrap()
            .record()
            .unwrap_err(),
        RuleError::Transition(id)
    );
    assert_eq!(
        operation.fail(reason, None, Vec::new(), at(5)).unwrap_err(),
        RuleError::Transition(id)
    );
    assert_eq!(
        operation.interrupt(at(5)).unwrap_err(),
        RuleError::Transition(id)
    );
    assert_eq!(
        operation.mark_unknown(at(5)).unwrap_err(),
        RuleError::Transition(id)
    );
}

#[test]
fn only_an_unfinished_operation_takes_a_cancel_request_and_keeps_the_first() {
    let mut operation = accepted(Restart {
        installation: installation(),
    });
    let (first, second) = (OperationId::generate(), OperationId::generate());
    let own = operation.id();
    assert_eq!(
        operation.request_cancel(own, at(1)).unwrap_err(),
        RuleError::Transition(own)
    );
    operation.request_cancel(first, at(2)).unwrap();
    operation.request_cancel(second, at(3)).unwrap();
    let request = CancelRequest {
        by: first,
        at: at(2),
    };
    assert_eq!(operation.cancel_request(), Some(request));
    let mut record = operation.to_record();
    assert!(Operation::restore(record.clone()).is_ok());
    record.cancel = Some(CancelRequest { by: own, at: at(2) });
    assert!(Operation::restore(record).is_err());

    operation.interrupt(at(4)).unwrap();
    assert_eq!(
        operation.request_cancel(second, at(5)).unwrap_err(),
        RuleError::Transition(own)
    );
    assert_eq!(operation.cancel_request(), Some(request));
}

#[test]
fn an_interrupted_operation_keeps_the_phase_it_was_in() {
    let mut promote = accepted(Promote {
        installation: installation(),
        plan: PlanId::generate(),
        allow_downgrade: false,
        restart: std::collections::BTreeSet::new(),
    });
    promote
        .running::<Promote>()
        .unwrap()
        .enter(PromotePhase::StartingApplication)
        .unwrap();
    promote.interrupt(at(6)).unwrap();
    assert_eq!(
        promote.state(),
        &OperationState::Interrupted {
            phase: Some(Phase::Promote(PromotePhase::StartingApplication))
        }
    );
    let mut waiting = accepted(Stop {
        installation: installation(),
    });
    waiting.interrupt(at(6)).unwrap();
    assert_eq!(
        waiting.state(),
        &OperationState::Interrupted { phase: None }
    );
    let mut unknown = accepted(Stop {
        installation: installation(),
    });
    unknown.running::<Stop>().unwrap().record().unwrap();
    unknown.mark_unknown(at(7)).unwrap();
    assert_eq!(
        unknown.state(),
        &OperationState::Unknown {
            phase: Some(Phase::Recording)
        }
    );
    assert_eq!(Phase::Recording.step_kind(), StepKind::Repeatable);
}

#[test]
fn stored_operations_must_be_consistent_with_their_command() {
    let operation = accepted(Restart {
        installation: installation(),
    });
    let record = operation.to_record();
    assert_eq!(Operation::restore(record.clone()).unwrap(), operation);
    let invalid = |state: OperationState, finished_at: Option<Timestamp>| {
        let mut record = record.clone();
        record.state = state;
        record.finished_at = finished_at;
        Operation::restore(record).unwrap_err()
    };
    let expected = RuleError::InvalidRecord("operation");
    let promote_phase = Phase::Promote(PromotePhase::StartingApplication);
    assert_eq!(
        invalid(
            OperationState::Running {
                phase: promote_phase
            },
            None
        ),
        expected
    );
    let plan = OperationResult::Prepared(crate::operation::Prepared {
        plan: PlanId::generate(),
        created: Vec::new(),
        displaced: None,
    });
    assert_eq!(
        invalid(OperationState::Succeeded { result: plan }, Some(at(2))),
        expected
    );
    let done = OperationState::Succeeded {
        result: OperationResult::Done,
    };
    assert_eq!(
        invalid(done, None),
        expected,
        "a finished operation has a finish time"
    );
    assert_eq!(invalid(OperationState::Accepted, Some(at(2))), expected);
}

#[test]
fn an_operation_on_the_store_has_no_project_and_is_open_to_every_one() {
    let store = StoreId::generate();
    let of_store = Scope::store(store);
    let of_project = Scope::project(store, PROJECT);
    assert_eq!(of_store.project_id(), None);
    for expected in [None, Some(PROJECT), Some(ProjectId::generate())] {
        assert!(of_store.open_to(expected));
        assert_eq!(of_project.open_to(expected), expected == Some(PROJECT));
    }
    let create = NetworkCreate {
        name: "edge".parse().unwrap(),
    };
    let mut misplaced = new(create.into(), AccessClass::Mutation);
    misplaced.scope = of_project;
    assert_eq!(Operation::accept(misplaced).unwrap_err(), RuleError::Scope);
}

#[test]
fn a_scope_is_written_flat_and_an_installation_needs_its_project() {
    let (store, target) = (StoreId::generate(), installation());
    for scope in [
        Scope::store(store),
        Scope::project(store, PROJECT),
        Scope::installation(store, PROJECT, target),
    ] {
        let json = serde_json::to_value(scope).unwrap();
        assert_eq!(json["store"], serde_json::json!(store));
        assert_eq!(json["project"], serde_json::json!(scope.project_id()));
        assert_eq!(
            json["installation"],
            serde_json::json!(scope.installation_id())
        );
        assert_eq!(serde_json::from_value::<Scope>(json).unwrap(), scope);
    }
    let homeless = serde_json::json!({"store": store, "project": null, "installation": target});
    assert!(serde_json::from_value::<Scope>(homeless).is_err());
}
