use super::*;
use crate::store::{
    changes, operations as journal, projects, releases,
    testing::{self as store_testing, Faults, Fixture, PROJECT},
};
use crate::testing::{
    FakeArtifacts, FakeDefinitions, FakeLauncher, FakeQuiescence, FakeWork, FixedClock,
};
use vsdeploy_backend::{BackendError, Launcher};
use vsdeploy_domain::{
    ProjectId, ReleaseId,
    operation::{
        Operation, OperationRequest, OperationResult, OperationState, Phase,
        command::{Cancel, ReleasePublish, ReleaseRemove},
    },
    release::Release,
};
use vsdeploy_protocol::{ChangeCursor, ChangedObject, PageLimit, Submission};

fn version() -> Version {
    Version::new("0.8.0").unwrap()
}

fn pipeline(fixture: &mut Fixture) -> Pipeline<'_> {
    Pipeline::new(&mut fixture.store, &FixedClock, version())
}

fn submission(request: impl Into<OperationRequest>) -> Submission {
    Submission {
        operation: OperationId::generate(),
        expected_project: Some(PROJECT),
        request: request.into(),
    }
}

/// A Release stored the way a publish leaves it.
fn seeded(fixture: &mut Fixture) -> Release {
    let info = fixture.info();
    let mut publish = store_testing::publish(&info);
    let release = store_testing::release(1, &publish);
    let mut running = publish.running::<ReleasePublish>().unwrap();
    running.record().unwrap();
    running
        .succeed(release.id(), Timestamp::from_unix_millis(20))
        .unwrap();
    let mut tx = fixture.store.write().unwrap();
    journal::insert(&mut tx, &publish).unwrap();
    projects::insert(&mut tx, &store_testing::registration()).unwrap();
    store_testing::insert_release(&mut tx, &release).unwrap();
    tx.commit().unwrap();
    release
}

fn launched(pipeline: &mut Pipeline<'_>, submission: &Submission) -> Operation {
    match pipeline.accept(submission).unwrap() {
        Accepted::Launch { operation, lock } => {
            drop(lock);
            operation
        }
        other @ (Accepted::Existing(_) | Accepted::Done(_)) => {
            panic!("expected a launch, got {other:?}")
        }
    }
}

fn run(pipeline: &mut Pipeline<'_>, id: OperationId, artifacts: &FakeArtifacts) -> RunOutcome {
    run_ending(pipeline, id, artifacts, &FakeQuiescence::default()).unwrap()
}

fn run_ending(
    pipeline: &mut Pipeline<'_>,
    id: OperationId,
    artifacts: &FakeArtifacts,
    quiescence: &FakeQuiescence,
) -> Result<RunOutcome, PipelineError> {
    let mut work = FakeWork::default();
    let mut ports = Ports {
        artifacts,
        definitions: &FakeDefinitions::default(),
        quiescence,
        deploy: None,
        work: &mut work,
    };
    pipeline.run(id, &mut ports)
}

fn recover(
    pipeline: &mut Pipeline<'_>,
    launcher: &FakeLauncher,
    quiescence: &FakeQuiescence,
) -> Recovered {
    let mut recovery = Recovery {
        launcher,
        quiescence,
        work_for: &mut |_| Ok(Box::new(FakeWork::default())),
    };
    pipeline.recover(&mut recovery).unwrap()
}

fn state(pipeline: &Pipeline<'_>, id: OperationId) -> Option<OperationState> {
    let snapshot = pipeline.store.read().unwrap();
    journal::get(&snapshot, pipeline.store.info().id, id)
        .unwrap()
        .map(|operation| operation.state().clone())
}

fn changed(pipeline: &Pipeline<'_>) -> Vec<ChangedObject> {
    let snapshot = pipeline.store.read().unwrap();
    let all = PageLimit::new(500).unwrap();
    changes::page(&snapshot, PROJECT, ChangeCursor::START, all)
        .unwrap()
        .records
        .into_iter()
        .map(|record| record.object)
        .collect()
}

fn release_exists(pipeline: &Pipeline<'_>, id: ReleaseId) -> bool {
    releases::get(&pipeline.store.read().unwrap(), id)
        .unwrap()
        .is_some()
}

#[test]
fn an_accepted_operation_is_stored_and_a_resubmission_returns_it() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let before = changed(&pipeline).len();
    let remove = submission(ReleaseRemove {
        release: release.id(),
    });
    let operation = launched(&mut pipeline, &remove);
    assert_eq!(
        state(&pipeline, operation.id()),
        Some(OperationState::Accepted)
    );
    assert_eq!(operation.scope().project_id(), Some(PROJECT));
    assert_eq!(
        changed(&pipeline)[before..],
        [ChangedObject::Operation(operation.id())]
    );

    match pipeline.accept(&remove).unwrap() {
        Accepted::Existing(existing) => assert_eq!(existing, operation),
        other @ (Accepted::Done(_) | Accepted::Launch { .. }) => panic!("{other:?}"),
    }
    let mut other = remove.clone();
    other.expected_project = Some(ProjectId::generate());
    let error = pipeline.accept(&other).unwrap_err();
    assert_eq!(error.code(), ErrorCode::RequestMismatch, "{error}");
}

#[test]
fn acceptance_refuses_before_storing_anything() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let before = changed(&pipeline).len();
    let unknown = submission(ReleaseRemove {
        release: ReleaseId::generate(),
    });
    let mut foreign = submission(ReleaseRemove {
        release: release.id(),
    });
    foreign.expected_project = Some(ProjectId::generate());
    for (submission, code) in [
        (&unknown, ErrorCode::NotFound),
        (&foreign, ErrorCode::ProjectMismatch),
    ] {
        let error = pipeline.accept(submission).unwrap_err();
        assert_eq!(error.code(), code, "{error}");
        assert_eq!(state(&pipeline, submission.operation), None);
        assert!(
            !pipeline
                .store
                .root()
                .workspace(submission.operation)
                .exists()
        );
    }
    assert_eq!(changed(&pipeline).len(), before);
}

/// A host that has the images of `release`, built by its publish.
fn on_host(release: &Release) -> FakeArtifacts {
    let artifacts = FakeArtifacts::default();
    for image in images_of(release) {
        artifacts
            .host
            .borrow_mut()
            .push(vsdeploy_backend::StoredImage {
                image,
                operation: release.created_by(),
            });
    }
    artifacts
}

fn images_of(release: &Release) -> Vec<vsdeploy_domain::Digest> {
    release
        .artifacts()
        .values()
        .map(vsdeploy_domain::release::ArtifactIdentity::image_digest)
        .collect()
}

#[test]
fn a_remove_runs_to_success_and_records_its_effects_with_the_outcome() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let before = changed(&pipeline).len();
    let operation = launched(
        &mut pipeline,
        &submission(ReleaseRemove {
            release: release.id(),
        }),
    );
    let artifacts = on_host(&release);
    let succeeded = OperationState::Succeeded {
        result: OperationResult::ReleaseRemoved(vsdeploy_domain::operation::RemovedRelease {
            release: release.id(),
            sequence: release.sequence(),
            version: release.definition().version().clone(),
            images: 1,
        }),
    };
    assert_eq!(
        run(&mut pipeline, operation.id(), &artifacts),
        RunOutcome::Finished(succeeded.clone())
    );
    assert_eq!(*artifacts.removed.borrow(), images_of(&release));
    let left = artifacts.on_host();
    assert!(left.is_empty(), "{left:?}");
    assert!(!release_exists(&pipeline, release.id()));
    assert!(!pipeline.store.root().workspace(operation.id()).exists());
    let op = ChangedObject::Operation(operation.id());
    let removing = ChangedObject::Release(release.id());
    assert_eq!(
        changed(&pipeline)[before..],
        [op, removing, op, op, op],
        "accepted; deleted; Recording; the outcome"
    );
    assert_eq!(
        run(&mut pipeline, operation.id(), &artifacts),
        RunOutcome::AlreadyFinished(succeeded)
    );
    assert_eq!(artifacts.removed.borrow().len(), 1);
}

/// The Release is deleted in the transaction that checks its use (D22); a
/// failed native removal fails the operation and leaves its images to the
/// next collection.
#[test]
fn a_native_failure_fails_the_operation_after_the_records_changed() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let operation = launched(
        &mut pipeline,
        &submission(ReleaseRemove {
            release: release.id(),
        }),
    );
    let artifacts = on_host(&release);
    artifacts
        .fail
        .set(Some(BackendError::failed("removing an image")));
    let RunOutcome::Finished(OperationState::Failed { phase, error, .. }) =
        run(&mut pipeline, operation.id(), &artifacts)
    else {
        panic!("expected a failure");
    };
    assert_eq!(phase, None);
    assert_eq!(
        error.as_str(),
        "removing an image failed; see the operation log"
    );
    assert!(!release_exists(&pipeline, release.id()));
    assert_eq!(artifacts.on_host(), images_of(&release));
}

#[test]
fn a_cancel_is_recorded_on_its_target_which_stops_at_its_next_step() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let target = launched(
        &mut pipeline,
        &submission(ReleaseRemove {
            release: release.id(),
        }),
    );
    let cancel = submission(Cancel {
        operation: target.id(),
    });
    let Accepted::Done(done) = pipeline.accept(&cancel).unwrap() else {
        panic!("a Cancel finishes at acceptance");
    };
    assert_eq!(done.scope(), target.scope());
    assert_eq!(done.access(), target.access());
    assert!(matches!(
        pipeline.accept(&cancel).unwrap(),
        Accepted::Existing(_)
    ));

    let artifacts = FakeArtifacts::default();
    let RunOutcome::Finished(OperationState::Failed { error, .. }) =
        run(&mut pipeline, target.id(), &artifacts)
    else {
        panic!("expected the cancelled target to fail");
    };
    assert_eq!(
        error.as_str(),
        format!("cancelled by operation {}", done.id())
    );
    assert!(artifacts.removed.borrow().is_empty());
    assert!(release_exists(&pipeline, release.id()));

    let late = submission(Cancel {
        operation: target.id(),
    });
    assert_eq!(
        pipeline.accept(&late).unwrap_err().code(),
        ErrorCode::Refused
    );
    let unknown = submission(Cancel {
        operation: OperationId::generate(),
    });
    assert_eq!(
        pipeline.accept(&unknown).unwrap_err().code(),
        ErrorCode::NotFound
    );
}

#[test]
fn a_worker_of_another_version_fails_the_operation_without_running_it() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let id = launched(
        &mut pipeline(&mut fixture),
        &submission(ReleaseRemove {
            release: release.id(),
        }),
    )
    .id();
    let mut newer = Pipeline::new(
        &mut fixture.store,
        &FixedClock,
        Version::new("0.9.0").unwrap(),
    );
    let artifacts = FakeArtifacts::default();
    let RunOutcome::Finished(OperationState::Failed {
        phase: None, error, ..
    }) = run(&mut newer, id, &artifacts)
    else {
        panic!("nothing ran, so nothing was interrupted");
    };
    assert_eq!(
        error.as_str(),
        "accepted by vsd-server 0.8.0, this worker is 0.9.0; nothing was run, run the command again"
    );
    assert!(artifacts.removed.borrow().is_empty());
}

#[test]
fn recovery_interrupts_only_operations_nobody_handles() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let launcher = FakeLauncher::default();
    let mut work = FakeWork::default();
    let remove = || {
        submission(ReleaseRemove {
            release: release.id(),
        })
    };
    let abandoned = launched(&mut pipeline, &remove()).id();
    let Accepted::Launch { operation, lock } = pipeline.accept(&remove()).unwrap() else {
        panic!("expected a launch");
    };
    let held = operation.id();
    let unit = launched(&mut pipeline, &remove()).id();
    launcher.launch(unit, &mut work).unwrap();

    let quiescence = FakeQuiescence::default();
    let recovered = recover(&mut pipeline, &launcher, &quiescence);
    assert_eq!(recovered.interrupted, [abandoned]);
    assert_eq!(*quiescence.settled.borrow(), [abandoned]);
    assert_eq!(
        state(&pipeline, abandoned),
        Some(OperationState::Interrupted { phase: None })
    );
    assert_eq!(state(&pipeline, held), Some(OperationState::Accepted));
    assert_eq!(state(&pipeline, unit), Some(OperationState::Accepted));
    assert!(!pipeline.store.root().workspace(abandoned).exists());
    drop(lock);
    let recovered = recover(&mut pipeline, &launcher, &quiescence);
    assert_eq!(recovered.interrupted, [held]);
}

/// An operation is interrupted only once nothing of it runs (invariant 10);
/// one that cannot be ended or read keeps the others from nothing.
#[test]
fn an_operation_that_cannot_be_recovered_blocks_no_other() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let [stuck, unreadable, abandoned] = std::array::from_fn(|_| {
        let remove = ReleaseRemove {
            release: release.id(),
        };
        launched(&mut pipeline, &submission(remove)).id()
    });
    let tx = pipeline.store.write().unwrap();
    tx.execute(
        "UPDATE operations SET request = '{}' WHERE id = ?1",
        [unreadable.to_string()],
    )
    .unwrap();
    tx.commit().unwrap();
    let launcher = FakeLauncher::default();
    let quiescence = FakeQuiescence::default();
    quiescence.stuck.borrow_mut().push(stuck);

    let recovered = recover(&mut pipeline, &launcher, &quiescence);
    assert_eq!(recovered.interrupted, [abandoned]);
    assert_eq!(recovered.left.len(), 2, "{recovered:?}");
    assert!(recovered.left[&stuck].contains("ending the build"));
    assert!(recovered.left[&unreadable].contains("invalid"));
    assert_eq!(state(&pipeline, stuck), Some(OperationState::Accepted));

    quiescence.stuck.borrow_mut().clear();
    let recovered = recover(&mut pipeline, &launcher, &quiescence);
    assert_eq!(recovered.interrupted, [stuck]);
}

/// A failed removal of an image, whose leftovers can be ended or not.
fn failed(
    pipeline: &mut Pipeline<'_>,
    release: &Release,
    quiescence: &FakeQuiescence,
) -> (OperationId, Result<RunOutcome, PipelineError>) {
    let remove = ReleaseRemove {
        release: release.id(),
    };
    let id = launched(pipeline, &submission(remove)).id();
    let artifacts = on_host(release);
    let error = BackendError::failed("removing an image");
    artifacts.fail.set(Some(error));
    let ran = run_ending(pipeline, id, &artifacts, quiescence);
    assert!(matches!(
        state(pipeline, id),
        Some(OperationState::Failed { .. })
    ));
    (id, ran)
}

#[test]
fn a_failed_operation_ends_what_it_started() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let quiescence = FakeQuiescence::default();
    let (id, ran) = failed(&mut pipeline, &release, &quiescence);
    ran.unwrap();
    assert_eq!(*quiescence.settled.borrow(), [id]);
    assert!(!pipeline.store.root().workspace(id).exists());
}

/// If what a failed operation started cannot be ended, its outcome is stored
/// all the same, and its workspace makes a later recovery end it.
#[test]
fn what_a_finished_operation_left_is_ended_by_a_later_recovery() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let quiescence = FakeQuiescence::default();
    quiescence.broken.set(true);
    let (id, ran) = failed(&mut pipeline, &release, &quiescence);
    assert!(matches!(ran, Err(PipelineError::Unsettled(_))), "{ran:?}");
    let workspace = pipeline.store.root().workspace(id);
    let launcher = FakeLauncher::default();
    recover(&mut pipeline, &launcher, &quiescence);
    assert!(workspace.exists());

    quiescence.broken.set(false);
    let recovered = recover(&mut pipeline, &launcher, &quiescence);
    assert_eq!(recovered, Recovered::default(), "it had its outcome");
    assert_eq!(*quiescence.settled.borrow(), [id]);
    assert!(!workspace.exists());
}

/// A session killed between creating a workspace and storing its operation
/// leaves a directory nobody else would remove.
#[test]
fn recovery_removes_the_workspace_of_an_unknown_operation() {
    let mut fixture = Fixture::new();
    let mut pipeline = pipeline(&mut fixture);
    let root = pipeline.store.root().clone();
    let [unknown, handled] = [OperationId::generate(), OperationId::generate()];
    drop(WorkspaceLock::acquire(&root, unknown).unwrap());
    let _lock = WorkspaceLock::acquire(&root, handled).unwrap();
    let quiescence = FakeQuiescence::default();
    recover(&mut pipeline, &FakeLauncher::default(), &quiescence);
    assert!(!root.workspace(unknown).exists());
    assert!(root.workspace(handled).exists());
}

#[test]
fn a_worker_that_finds_a_started_operation_interrupts_it() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let operation = launched(
        &mut pipeline,
        &submission(ReleaseRemove {
            release: release.id(),
        }),
    );
    let mut tx = pipeline.store.write().unwrap();
    let mut started = journal::get(&tx, tx.store_id(), operation.id())
        .unwrap()
        .unwrap();
    started
        .running::<ReleaseRemove>()
        .unwrap()
        .record()
        .unwrap();
    journal::save_state(&mut tx, &started).unwrap();
    tx.commit().unwrap();
    assert_eq!(
        run(&mut pipeline, operation.id(), &FakeArtifacts::default()),
        RunOutcome::Finished(OperationState::Interrupted {
            phase: Some(Phase::Recording)
        })
    );
}

/// Whoever finishes an operation, its workspace goes: it may hold secrets.
#[test]
fn no_workspace_stays_after_an_outcome() {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    let mut pipeline = pipeline(&mut fixture);
    let request = submission(ReleaseRemove {
        release: release.id(),
    });
    let id = launched(&mut pipeline, &request).id();
    let workspace = pipeline.store.root().workspace(id);
    assert!(workspace.exists());
    pipeline.fail_unlaunched(id, "no user manager").unwrap();
    assert!(!workspace.exists());
    assert!(matches!(
        run(&mut pipeline, id, &FakeArtifacts::default()),
        RunOutcome::AlreadyFinished(OperationState::Failed { .. })
    ));
    assert!(!workspace.exists());
}

/// The outcome after an injected fault and the recovery that follows it.
fn remove_with(faults: Faults) -> (Option<OperationState>, bool, bool) {
    let mut fixture = Fixture::new();
    let release = seeded(&mut fixture);
    fixture.store.faults = faults;
    let mut pipeline = pipeline(&mut fixture);
    let remove = submission(ReleaseRemove {
        release: release.id(),
    });
    if let Ok(Accepted::Launch { lock, .. }) = pipeline.accept(&remove) {
        drop(lock);
        let mut work = FakeWork::default();
        let artifacts = FakeArtifacts::default();
        let mut ports = Ports {
            artifacts: &artifacts,
            definitions: &FakeDefinitions::default(),
            quiescence: &FakeQuiescence::default(),
            deploy: None,
            work: &mut work,
        };
        let _ = pipeline.run(remove.operation, &mut ports);
    }
    pipeline.store.faults = Faults::default();
    recover(
        &mut pipeline,
        &FakeLauncher::default(),
        &FakeQuiescence::default(),
    );
    let removed = !release_exists(&pipeline, release.id());
    let snapshot = pipeline.store.read().unwrap();
    let all = PageLimit::new(500).unwrap();
    // The deletion announces the Release once.
    let announced = changes::page(&snapshot, PROJECT, ChangeCursor::START, all)
        .unwrap()
        .records
        .iter()
        .filter(|record| {
            record.operation == remove.operation
                && record.object == ChangedObject::Release(release.id())
        })
        .count()
        == 1;
    drop(snapshot);
    (state(&pipeline, remove.operation), removed, announced)
}

/// Commits of a remove: 1 acceptance, 2 the deletion with its use check,
/// 3 Recording, 4 the outcome. The Release is gone exactly when commit 2 is
/// durable after a launched acceptance.
fn deletion_is_durable(faults: &Faults) -> bool {
    let reached = |commit| faults.crash_after.is_none_or(|after| after >= commit);
    let accepted = reached(1) && !matches!(faults.unknown_at, Some((1, _)));
    accepted && reached(2) && faults.unknown_at != Some((2, false))
}

#[test]
fn every_commit_point_leaves_one_consistent_outcome() {
    let mut cases = Vec::new();
    for point in 0..=5 {
        cases.push(Faults {
            crash_after: Some(point),
            ..Faults::default()
        });
        for durable in [false, true] {
            cases.push(Faults {
                unknown_at: Some((point + 1, durable)),
                ..Faults::default()
            });
        }
    }
    for faults in cases {
        let label = format!("{faults:?}");
        let deleted = deletion_is_durable(&faults);
        let (state, removed, announced) = remove_with(faults);
        assert_eq!(removed, announced, "{label}");
        assert_eq!(removed, deleted, "{label}");
        match state {
            Some(OperationState::Succeeded { .. }) => assert!(removed, "{label}"),
            // `None`: acceptance itself did not commit, nothing was stored.
            None => assert!(!removed, "{label}"),
            Some(
                OperationState::Failed { .. }
                | OperationState::Interrupted { .. }
                | OperationState::Unknown { .. },
            ) => {}
            Some(other @ (OperationState::Accepted | OperationState::Running { .. })) => {
                panic!("{label}: left unfinished as {other:?}")
            }
        }
    }
}

#[test]
fn an_unknown_commit_outcome_is_reported_as_unknown_never_as_failed() {
    // Commit 4 is the final one of a remove: accept, deletion, Recording,
    // outcome.
    let (state, removed, _) = remove_with(Faults {
        unknown_at: Some((4, false)),
        ..Faults::default()
    });
    assert_eq!(
        state,
        Some(OperationState::Unknown {
            phase: Some(Phase::Recording)
        })
    );
    assert!(removed, "the deletion committed before the outcome");
    let (state, removed, _) = remove_with(Faults {
        unknown_at: Some((4, true)),
        ..Faults::default()
    });
    assert!(matches!(state, Some(OperationState::Succeeded { .. })));
    assert!(removed);
}

#[test]
fn error_codes_are_mapped_in_one_place() {
    let id = OperationId::generate();
    assert_eq!(PipelineError::Finished(id).code(), ErrorCode::Refused);
    assert_eq!(
        PipelineError::Store(crate::store::StoreError::Busy(
            vsdeploy_domain::InstallationId::generate()
        ))
        .code(),
        ErrorCode::Busy
    );
    assert_eq!(
        PipelineError::Rule(RuleError::Scope).code(),
        ErrorCode::Refused
    );
}

#[test]
fn a_phase_is_a_commit_point_where_a_cancel_request_stops_the_handler() {
    use vsdeploy_domain::operation::PublishPhase;
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let publish = store_testing::publish(&info);
    let mut tx = fixture.store.write().unwrap();
    journal::insert(&mut tx, &publish).unwrap();
    tx.commit().unwrap();
    let mut pipeline = pipeline(&mut fixture);
    let id = publish.id();
    {
        let mut steps = Steps::<ReleasePublish>::new(&mut pipeline, id);
        steps.enter(PublishPhase::ReceivingSources).unwrap();
        steps.stop_if_cancelled().unwrap();
    }
    assert_eq!(
        state(&pipeline, id),
        Some(OperationState::Running {
            phase: Phase::Publish(PublishPhase::ReceivingSources)
        })
    );
    let cancel = submission(Cancel { operation: id });
    assert!(matches!(
        pipeline.accept(&cancel).unwrap(),
        Accepted::Done(_)
    ));

    {
        let mut steps = Steps::<ReleasePublish>::new(&mut pipeline, id);
        for stopped in [
            steps.stop_if_cancelled(),
            steps.enter(PublishPhase::BuildingImages),
        ] {
            assert!(matches!(stopped, Err(StepError::Cancelled)), "{stopped:?}");
        }
    }
    assert_eq!(
        state(&pipeline, id),
        Some(OperationState::Running {
            phase: Phase::Publish(PublishPhase::ReceivingSources)
        })
    );
}
