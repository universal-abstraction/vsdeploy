use super::*;
use crate::error::CliError;
use vsdeploy_domain::{
    ProjectId, StoreId, Timestamp, Version,
    operation::{AccessClass, CheckPhase, OperationKind, OperationResult, PreparePhase, Scope},
};
use vsdeploy_workspace::{WorkspaceError, operations::OperationAnswer};

fn view(kind: OperationKind) -> OperationView {
    OperationView {
        operation: crate::render::fixed_id::<OperationId>(31),
        kind,
        access: AccessClass::Mutation,
        scope: Scope::project(
            crate::render::fixed_id::<StoreId>(32),
            crate::render::fixed_id::<ProjectId>(33),
        ),
        state: OperationState::Accepted,
        cancel: None,
        notices: Vec::new(),
        server_version: Version::new("0.8.0").unwrap(),
        accepted_at: Timestamp::from_unix_millis(0),
        finished_at: None,
        installation_name: None,
        project_name: None,
        detail: None,
    }
}

fn finish(view: &mut OperationView) {
    view.state = OperationState::Succeeded {
        result: OperationResult::Done,
    };
    view.finished_at = Some(Timestamp::from_unix_millis(3_000));
}

#[test]
fn short_operations_and_recording_alone_stay_quiet() {
    let now = Instant::now();
    for redraw in [false, true] {
        let mut screen = Screen::new(redraw, None, false);
        let mut out = Vec::new();
        let mut op = view(OperationKind::Prepare);
        op.state = OperationState::Running {
            phase: Phase::Prepare(PreparePhase::Rendering),
        };
        screen.update(&op, now, &mut out);
        screen.tick(now + DELAY.checked_sub(FRAME).unwrap(), &mut out);
        finish(&mut op);
        screen.update(&op, now + DELAY.checked_sub(FRAME).unwrap(), &mut out);
        let mut fast = view(OperationKind::InstallationCreate);
        screen.update(&fast, now + DELAY, &mut out);
        fast.state = OperationState::Running {
            phase: Phase::Recording,
        };
        screen.update(&fast, now + 2 * DELAY, &mut out);
        assert!(!screen.needs_tick());
        screen.tick(now + 3 * DELAY, &mut out);
        assert!(out.is_empty(), "{out:?}");
    }
}

#[test]
fn plain_stderr_emits_each_observed_work_phase_once() {
    let mut screen = Screen::new(false, None, true);
    let now = Instant::now();
    let mut out = Vec::new();
    let mut op = view(OperationKind::Prepare);
    screen.update(&op, now, &mut out);
    op.state = OperationState::Running {
        phase: Phase::Prepare(PreparePhase::Rendering),
    };
    screen.update(&op, now + DELAY, &mut out);
    screen.tick(now + DELAY + FRAME, &mut out);
    assert!(!screen.needs_tick());
    op.state = OperationState::Running {
        phase: Phase::Prepare(PreparePhase::CreatingResources),
    };
    screen.update(&op, now + 2 * DELAY, &mut out);
    finish(&mut op);
    screen.update(&op, now + 3 * DELAY, &mut out);
    assert_eq!(out, b"rendering the plan\ncreating resources\n");
}

#[test]
fn redraw_advances_locally_and_preserves_context_only_on_failure() {
    for success in [true, false] {
        let mut screen = Screen::new(true, None, false);
        let mut out = Vec::new();
        let now = Instant::now();
        let mut op = view(OperationKind::Check);
        op.state = OperationState::Running {
            phase: Phase::Check(CheckPhase::RunningChecks),
        };
        screen.update(&op, now, &mut out);
        screen.tick(now + DELAY, &mut out);
        screen.tick(now + DELAY + FRAME, &mut out);
        let frames = String::from_utf8(std::mem::take(&mut out)).unwrap();
        assert!(frames.contains(FRAMES[0]) && frames.contains(FRAMES[1]));
        assert!(frames.contains("running checks  2s"), "{frames:?}");
        screen.end(success, &mut out);
        let expected = if success {
            CLEAR.to_owned()
        } else {
            format!("{CLEAR}  running checks\n")
        };
        assert_eq!(out, expected.as_bytes());
        assert!(!screen.needs_tick());
    }
}

/// Every way Ctrl-C ends a command exits with 130, also inside a chain.
#[test]
fn an_interrupted_command_exits_with_130() {
    let id = crate::render::fixed_id::<OperationId>(34);
    let ends: [fn(OperationId) -> WorkspaceError; 4] = [
        |_| WorkspaceError::Interrupted {
            target: "box/main".parse().unwrap(),
        },
        |_| WorkspaceError::UploadInterrupted,
        |id| {
            WorkspaceError::SubmissionInterrupted(vsdeploy_workspace::error::Sent {
                id,
                kind: OperationKind::Prepare,
                target: "box/main".parse().unwrap(),
            })
        },
        |id| WorkspaceError::Detached {
            id,
            target: "box/main".parse().unwrap(),
            last: None,
        },
    ];
    for end in ends {
        let chain = WorkspaceError::ChainStopped {
            chain: Chain::Deploy,
            target: "box/main".parse().unwrap(),
            steps: Vec::new(),
            withdrawn: false,
            standing: None,
            source: Box::new(end(id)),
        };
        for error in [end(id), chain] {
            assert_eq!(
                crate::output::exit_code(&CliError::from(error)),
                std::process::ExitCode::from(130)
            );
        }
    }
}

#[test]
fn a_negative_check_keeps_its_successful_server_state_and_returns_exit_three() {
    use vsdeploy_domain::{CheckId, operation::CheckOutcome};
    use vsdeploy_workspace::operations::into_outcome;
    let mut check = view(OperationKind::Check);
    finish(&mut check);
    check.state = OperationState::Succeeded {
        result: OperationResult::Check(CheckOutcome {
            check: CheckId::from_operation(check.operation),
            passed: false,
        }),
    };
    let answer = OperationAnswer {
        operation: check.clone(),
    };
    let error = into_outcome(&"box/main".parse().unwrap(), answer).unwrap_err();
    assert_eq!(error.code(), "check_failed");
    assert_eq!(error.operation(), Some(&check));
    let chain = CliError::from(WorkspaceError::ChainStopped {
        chain: Chain::Deploy,
        target: "box/main".parse().unwrap(),
        steps: vec![OperationAnswer { operation: check }],
        withdrawn: false,
        standing: None,
        source: Box::new(error),
    });
    assert_eq!(chain.code(), "check_failed");
    assert_eq!(
        crate::output::exit_code(&chain),
        std::process::ExitCode::from(3)
    );
}

#[test]
fn a_finished_deploy_step_is_one_readable_line() {
    use vsdeploy_domain::{
        LogicalName, PlanId, ReleaseId, ReleaseSequence, RevisionId,
        effect::{Action, Cause, Difference, ServiceEffect},
    };
    use vsdeploy_protocol::PlanView;
    let mut screen = Screen::new(false, Some(Chain::Deploy), false);
    let mut op = view(OperationKind::Prepare);
    finish(&mut op);
    let changed = Difference::Changed {
        image: true,
        configuration: false,
        definition: false,
    };
    let effects = [
        ("api", (Action::Replace, changed)),
        ("db", (Action::Keep, Difference::Unchanged)),
    ]
    .into_iter()
    .map(|(name, (action, difference))| {
        let cause = Cause::Difference(difference);
        let name = LogicalName::new(name).unwrap();
        (name, ServiceEffect { action, cause })
    })
    .collect();
    op.detail = Some(Box::new(OperationDetail::Prepared(Box::new(PlanView {
        closed: std::collections::BTreeMap::new(),
        plan: crate::render::fixed_id::<PlanId>(36),
        revision: crate::render::fixed_id::<RevisionId>(37),
        revision_number: vsdeploy_domain::RevisionNumber::FIRST,
        release: crate::render::fixed_id::<ReleaseId>(38),
        release_sequence: ReleaseSequence::new(5),
        release_version: Version::new("1.0.1").unwrap(),
        source: vsdeploy_domain::release::SourceProvenance::Directory,
        baseline: None,
        other_code: None,
        configs: std::collections::BTreeSet::new(),
        volumes: std::collections::BTreeSet::new(),
        prepared_against: None,
        replaces: None,
        reasons: std::collections::BTreeMap::new(),
        copied_from: None,
        effects,
        published: Vec::new(),
        networks: Vec::new(),
        manifest_changes: Vec::new(),
        network_changes: Vec::new(),
        neighbours: std::collections::BTreeMap::new(),
        restart: std::collections::BTreeSet::new(),
        created: Vec::new(),
        displaced: None,
        created_at: Timestamp::from_unix_millis(0),
    }))));
    let mut out = Vec::new();
    screen.update(&op, Instant::now(), &mut out);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "  ✓ prepare  replaces api, keeps db           3.0s\n"
    );
}

/// What the outcome of an operation did to this machine's state, and what
/// it could not do, is said; a push's own answer already names its Revision.
#[test]
fn local_notes_are_told_unless_the_answer_says_them() {
    let id = crate::render::fixed_id::<OperationId>(70);
    let web = vsdeploy_workspace::target::InstallationOn {
        target: "box/main".parse().unwrap(),
        project: None,
        name: "web".parse().unwrap(),
    };
    let pushed = LocalNote::Pushed {
        copy: web.clone(),
        number: vsdeploy_domain::RevisionNumber::new(3),
    };
    assert_eq!(note_line(id, &pushed), None);
    let followed = LocalNote::Followed {
        copy: web.clone(),
        release: vsdeploy_domain::ReleaseSequence::new(6),
        version: Version::new("1.1.0").unwrap(),
    };
    assert_eq!(
        note_line(id, &followed).unwrap(),
        "The local files of web go with Release 6 (1.1.0) now"
    );
    let open = LocalNote::Placeholders {
        copy: web.clone(),
        left: vec![("app.env".parse().unwrap(), 3)],
    };
    let line = note_line(id, &open).unwrap();
    assert!(line.contains("of web still has the example value CHANGEME: app.env line 3;"));
    let moved = LocalNote::MovedOn {
        copy: web,
        kind: OperationKind::ReleasePublish,
    };
    let line = note_line(id, &moved).unwrap();
    assert!(line.contains("moved on since `release publish`"), "{line}");
    let unapplied = LocalNote::Unapplied {
        reason: "disk full".to_owned(),
    };
    let line = note_line(id, &unapplied).unwrap();
    assert!(line.contains("disk full") && line.contains(&format!("`vsd operation show {id}`")));
}

/// Plain output of a deploy's Check (D40): no spinner and no redraw; a
/// first line once its checks are known, each check once as its run is
/// known, the rest and the step line at the end.
#[test]
fn plain_output_prints_each_check_once_as_it_is_known() {
    use crate::render::checks::tests::{files_failed, passed, running};
    let mut screen = Screen::new(false, Some(Chain::Deploy), false);
    let now = Instant::now();
    let mut out = Vec::new();
    screen.update(&running(1, Vec::new()), now, &mut out);
    assert!(out.is_empty(), "nothing ended yet");
    screen.update(
        &running(2, vec![passed("config", 800)]),
        now + DELAY,
        &mut out,
    );
    screen.update(
        &running(2, vec![passed("config", 800)]),
        now + 2 * DELAY,
        &mut out,
    );
    screen.tick(now + 3 * DELAY, &mut out);
    screen.update(&files_failed(), now + 3 * DELAY, &mut out);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "  · check    runs 4 checks\n\
         \x20            ├ ✓ config                       0.8s\n\
         \x20            ├ ✗ files  exited with 2         0.6s\n\
         \x20            ├ ○ declarations  not run\n\
         \x20            └ ○ token  not run\n\
         \x20 ✗ check    files failed · 2 of 4 ran        1.4s\n"
    );
}

/// Plain output of a Check that ended before it was seen running (the
/// checks finished between two polls): the same order, first line, each
/// check, then the step line.
#[test]
fn plain_output_has_the_same_order_when_the_check_ends_unseen() {
    use crate::render::checks::tests::files_failed;
    let mut screen = Screen::new(false, Some(Chain::Deploy), false);
    let mut out = Vec::new();
    screen.update(&files_failed(), Instant::now(), &mut out);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "  · check    runs 4 checks\n\
         \x20            ├ ✓ config                       0.8s\n\
         \x20            ├ ✗ files  exited with 2         0.6s\n\
         \x20            ├ ○ declarations  not run\n\
         \x20            └ ○ token  not run\n\
         \x20 ✗ check    files failed · 2 of 4 ran        1.4s\n"
    );
}

/// On a terminal the Check is redrawn after two seconds: its line with the
/// spinner and the check that runs, the checks that ended and the running
/// one; once it ends, its line and every check under it.
#[test]
fn interactive_output_redraws_the_running_check_and_ends_with_the_list() {
    use crate::render::checks::tests::{DECLARED, checked, passed, running};
    let mut screen = Screen::new(true, Some(Chain::Deploy), false);
    let now = Instant::now();
    let mut out = Vec::new();
    screen.update(&running(1, Vec::new()), now, &mut out);
    assert!(out.is_empty(), "the spinner waits two seconds");
    screen.update(
        &running(2, vec![passed("config", 800)]),
        now + DELAY,
        &mut out,
    );
    let frame = String::from_utf8(std::mem::take(&mut out)).unwrap();
    assert_eq!(
        frame,
        "  ⠋ check    2/4 files\n\
         \x20            ├ ✓ config                       0.8s\n\
         \x20            └ ⠋ files                          0s"
    );
    screen.tick(now + DELAY + Duration::from_secs(3), &mut out);
    let next = String::from_utf8(std::mem::take(&mut out)).unwrap();
    assert!(
        next.starts_with(&format!(
            "{CLEAR}{UP}{CLEAR}{UP}{CLEAR}  ⠙ check    2/4 files\n"
        )),
        "the three lines are replaced: {next:?}"
    );
    assert!(
        next.ends_with("└ ⠙ files                          3s"),
        "{next:?}"
    );
    let all = checked(
        &DECLARED,
        DECLARED.iter().map(|name| passed(name, 800)).collect(),
        3_900,
    );
    screen.update(&all, now + 3 * DELAY, &mut out);
    let end = String::from_utf8(out).unwrap();
    assert_eq!(
        end,
        format!(
            "{CLEAR}{UP}{CLEAR}{UP}{CLEAR}\
             \x20 ✓ check    4 checks passed                  3.9s\n\
             \x20            ├ ✓ config                       0.8s\n\
             \x20            ├ ✓ files                        0.8s\n\
             \x20            ├ ✓ declarations                 0.8s\n\
             \x20            └ ✓ token                        0.8s\n"
        )
    );
}

/// On a terminal narrower than a line, a redrawn line is cut to the
/// width, so clearing a frame clears every row it took.
#[test]
fn redrawn_lines_fit_a_narrow_terminal() {
    use crate::render::checks::tests::{passed, running};
    let mut screen = Screen::new(true, Some(Chain::Deploy), false).columns(Some(30));
    let now = Instant::now();
    let mut out = Vec::new();
    screen.update(&running(1, Vec::new()), now, &mut out);
    screen.update(
        &running(2, vec![passed("config", 800)]),
        now + DELAY,
        &mut out,
    );
    let frame = String::from_utf8(out).unwrap();
    assert_eq!(
        frame,
        "  ⠋ check    2/4 files\n\
         \x20            ├ ✓ config      \n\
         \x20            └ ⠋ files       "
    );
    assert!(
        frame.lines().all(|line| line.chars().count() < 30),
        "{frame}"
    );
    assert_eq!(super::fit("short".to_owned(), None), "short");
}

/// No checks: the stage passes and says so, with no time of its own.
#[test]
fn a_check_without_checks_says_so_in_its_step() {
    use crate::render::checks::tests::checked;
    for redraw in [false, true] {
        let mut screen = Screen::new(redraw, Some(Chain::Deploy), false);
        let mut out = Vec::new();
        screen.update(&checked(&[], Vec::new(), 10), Instant::now(), &mut out);
        assert_eq!(out, "  ✓ check    no checks declared · passed\n".as_bytes());
    }
}

/// `--verbose`: what the passed checks printed follows the step.
#[test]
fn verbose_output_adds_what_passed_checks_printed() {
    use crate::render::checks::tests::{checked, run};
    use vsdeploy_domain::check::CheckRunOutcome;
    let view = checked(
        &["config", "files"],
        vec![
            run(
                "config",
                CheckRunOutcome::Passed,
                800,
                "config: 12 keys ok\n",
            ),
            run("files", CheckRunOutcome::Passed, 600, ""),
        ],
        1_400,
    );
    let mut quiet = Vec::new();
    Screen::new(false, Some(Chain::Deploy), false).update(&view, Instant::now(), &mut quiet);
    assert!(!String::from_utf8(quiet).unwrap().contains("12 keys"));
    let mut out = Vec::new();
    Screen::new(false, Some(Chain::Deploy), false)
        .verbose(true)
        .update(&view, Instant::now(), &mut out);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.ends_with(
            "└ ✓ files                        0.6s\n  ✓ check    2 checks passed                  1.4s\n  output of config:\n    config: 12 keys ok\n"
        ),
        "{text}"
    );
}
