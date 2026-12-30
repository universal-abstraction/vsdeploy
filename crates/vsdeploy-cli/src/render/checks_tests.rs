//! Every form of a Check's checks (D40, docs/contracts/cli-output.md,
//! "Checks"): none declared, all passed, one failed with its output, cut
//! output, a time limit, a signal, while it runs, and JSON.
use super::{Checks, OUTPUT_LINES};
use crate::render::{Style, fixed_id, operations};
use std::fmt::Write as _;
use vsdeploy_domain::{
    CheckId, InstallationName, LogicalName, OperationId, PlanId, ProjectId, StoreId, Timestamp,
    Version,
    check::{CheckName, CheckResult, CheckRun, CheckRunOutcome},
    operation::{
        AccessClass, CheckOutcome, CheckPhase, OperationKind, OperationResult, OperationState,
        Phase, Scope,
    },
};
use vsdeploy_protocol::{CheckRunsView, CheckView, OperationDetail, OperationView};
use vsdeploy_workspace::{WorkspaceError, deploy::Chain, operations::OperationAnswer};

/// The four checks of the example: config, files, declarations, token.
pub(crate) const DECLARED: [&str; 4] = ["config", "files", "declarations", "token"];

pub(crate) fn name(text: &str) -> CheckName {
    CheckName::new(text).unwrap()
}

pub(crate) fn run(check: &str, outcome: CheckRunOutcome, millis: u64, output: &str) -> CheckRun {
    CheckResult::kept_run(CheckRun {
        name: name(check),
        service: LogicalName::new("app").unwrap(),
        command: vec!["app-check".to_owned(), check.to_owned()],
        outcome,
        duration_ms: millis,
        output: output.to_owned(),
        output_cut: false,
    })
}

fn base(kind: OperationKind) -> OperationView {
    OperationView {
        operation: fixed_id::<OperationId>(31),
        kind,
        access: AccessClass::Mutation,
        scope: Scope::project(fixed_id::<StoreId>(2), fixed_id::<ProjectId>(3)),
        state: OperationState::Accepted,
        cancel: None,
        notices: Vec::new(),
        server_version: Version::new("0.9.0").unwrap(),
        accepted_at: Timestamp::from_unix_millis(0),
        finished_at: None,
        installation_name: Some(InstallationName::new("acceptance").unwrap()),
        project_name: None,
        detail: None,
    }
}

/// A completed Check of `declared` with these runs, taking `millis`.
pub(crate) fn checked(declared: &[&str], runs: Vec<CheckRun>, millis: u64) -> OperationView {
    let mut view = base(OperationKind::Check);
    let check = CheckId::from_operation(view.operation);
    let passed = runs.iter().all(CheckRun::passed);
    view.state = OperationState::Succeeded {
        result: OperationResult::Check(CheckOutcome { check, passed }),
    };
    view.finished_at = Some(Timestamp::from_unix_millis(millis));
    view.detail = Some(Box::new(OperationDetail::Checked(CheckView {
        check,
        plan: fixed_id::<PlanId>(8),
        passed,
        declared: declared.iter().map(|text| name(text)).collect(),
        runs,
        checked_at: Timestamp::from_unix_millis(millis),
    })));
    view
}

/// A Check that runs its check at `index` (from 1), after these runs.
pub(crate) fn running(index: u16, runs: Vec<CheckRun>) -> OperationView {
    let mut view = base(OperationKind::Check);
    let total = u16::try_from(DECLARED.len()).unwrap();
    view.state = OperationState::Running {
        phase: Phase::Check(CheckPhase::RunningCheck {
            index,
            total,
            name: name(DECLARED[usize::from(index) - 1]),
        }),
    };
    view.detail = Some(Box::new(OperationDetail::Checking(CheckRunsView {
        plan: fixed_id::<PlanId>(8),
        declared: DECLARED.iter().map(|text| name(text)).collect(),
        runs,
    })));
    view
}

pub(crate) fn passed(check: &str, millis: u64) -> CheckRun {
    run(check, CheckRunOutcome::Passed, millis, "")
}

/// What a files check prints when a private file is missing.
pub(crate) const MISSING: &str = "credential-master: the file is missing or empty.\n\
    It encrypts the groups' model keys. Create it with:\n\
    \x20 openssl rand -base64 32 | tr '+/' '-_' > .vsd/config/acceptance/credential-master\n\
    then run: vsd config push && vsd deploy\n";

pub(crate) fn files_failed() -> OperationView {
    checked(
        &DECLARED,
        vec![
            passed("config", 800),
            run("files", CheckRunOutcome::Exited { code: 2 }, 600, MISSING),
        ],
        1_400,
    )
}

fn error_of(view: OperationView, chain: bool) -> crate::error::CliError {
    let failed = WorkspaceError::OperationFailed {
        target: "box/main".parse().unwrap(),
        operation: Box::new(view.clone()),
    };
    let error = if chain {
        WorkspaceError::ChainStopped {
            chain: Chain::Deploy,
            target: "box/main".parse().unwrap(),
            steps: vec![OperationAnswer { operation: view }],
            withdrawn: false,
            standing: None,
            source: Box::new(failed),
        }
    } else {
        failed
    };
    crate::error::CliError::from(error)
}

fn standalone(view: &OperationView) -> String {
    use crate::render::Render;
    let answer = vsdeploy_workspace::link::Answer {
        target: "box/main".parse().unwrap(),
        value: OperationAnswer {
            operation: view.clone(),
        },
    };
    answer.text(&Style::new(false)).unwrap()
}

#[test]
fn no_checks_declared_pass_and_say_so() {
    let view = checked(&[], Vec::new(), 10);
    let checks = Checks::of(&view).unwrap();
    assert_eq!(checks.summary().unwrap(), "no checks declared · passed");
    let left = checks.lines(None);
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(
        standalone(&view),
        "Check of Plan a0000008 passed · no checks declared"
    );
}

#[test]
fn passed_checks_are_one_line_each() {
    let view = checked(
        &DECLARED,
        vec![
            passed("config", 800),
            passed("files", 600),
            passed("declarations", 1_700),
            passed("token", 800),
        ],
        3_900,
    );
    let checks = Checks::of(&view).unwrap();
    assert_eq!(checks.summary().unwrap(), "4 checks passed");
    assert_eq!(
        super::tree(13, &checks.lines(None)),
        [
            "             ├ ✓ config                       0.8s",
            "             ├ ✓ files                        0.6s",
            "             ├ ✓ declarations                 1.7s",
            "             └ ✓ token                        0.8s",
        ]
    );
    assert_eq!(
        standalone(&view),
        "Check of Plan a0000008 passed · 4 checks\n\
         \x20 ✓ config                         0.8s\n\
         \x20 ✓ files                          0.6s\n\
         \x20 ✓ declarations                   1.7s\n\
         \x20 ✓ token                          0.8s"
    );
}

/// The failed check says how it ended, the later ones did not run, and the
/// error carries the check's output after its first line, once.
#[test]
fn a_failed_check_shows_how_it_ended_and_its_output() {
    let view = files_failed();
    let checks = Checks::of(&view).unwrap();
    assert_eq!(checks.summary().unwrap(), "files failed · 2 of 4 ran");
    assert_eq!(
        super::tree(13, &checks.lines(None)),
        [
            "             ├ ✓ config                       0.8s",
            "             ├ ✗ files  exited with 2         0.6s",
            "             ├ ○ declarations  not run",
            "             └ ○ token  not run",
        ]
    );
    let line = operations::line(&view, &Style::new(false));
    assert_eq!(
        line,
        "Check of Plan a0000008 failed · files exited with 2 · 2 of 4 checks ran"
    );
    let id = view.operation;
    let text = crate::render::errors::human(&error_of(view.clone(), true));
    assert_eq!(
        text,
        format!(
            "Error [check_failed]: nothing changed on acceptance: check \"files\" failed (exited with 2)\n\
             \x20 credential-master: the file is missing or empty.\n\
             \x20 It encrypts the groups' model keys. Create it with:\n\
             \x20   openssl rand -base64 32 | tr '+/' '-_' > .vsd/config/acceptance/credential-master\n\
             \x20 then run: vsd config push && vsd deploy\n\
             \x20 log        vsd operation log {id}\n"
        )
    );
    // Standalone, nothing listed the checks before: the error does.
    let text = crate::render::errors::human(&error_of(view, false));
    assert!(
        text.starts_with(
            "Error [check_failed]: check \"files\" of acceptance on box/main failed (exited with 2)\n\
             \x20 ✓ config                         0.8s\n\
             \x20 ✗ files  exited with 2           0.6s\n\
             \x20 ○ declarations  not run\n\
             \x20 ○ token  not run\n\
             \x20 credential-master: "
        ),
        "{text}"
    );
}

/// Long output: the newest lines, and where the rest is.
#[test]
fn cut_output_keeps_the_newest_lines_and_says_where_the_rest_is() {
    let lines = |count: u32, word: &str| {
        (1..=count).fold(String::new(), |mut text, line| {
            let _ = writeln!(text, "{word}{line}");
            text
        })
    };
    let printed = lines(30, "line ");
    let id = fixed_id::<OperationId>(9);
    let failed = run("files", CheckRunOutcome::Exited { code: 1 }, 5, &printed);
    let shown = super::output(&failed, id);
    assert_eq!(shown.len(), OUTPUT_LINES + 1);
    assert_eq!(
        shown[0],
        format!("  … 10 earlier lines: vsd operation log {id}")
    );
    assert_eq!(shown[1], "  line 11");
    assert_eq!(shown[OUTPUT_LINES], "  line 30");
    // More than the record keeps: the first kept line may be partial, and
    // the count is a lower bound.
    let long = lines(2_000, "");
    let cut = run("files", CheckRunOutcome::Exited { code: 1 }, 5, &long);
    assert!(cut.output_cut);
    let shown = super::output(&cut, id);
    assert!(shown[0].starts_with("  … more than "), "{shown:?}");
    assert_eq!(shown.last().unwrap(), "  2000");
    let silent = run("files", CheckRunOutcome::Exited { code: 1 }, 5, "");
    assert_eq!(super::output(&silent, id), ["  files printed nothing"]);
    // An error, then more blank lines than the record keeps.
    let blank = run(
        "files",
        CheckRunOutcome::Exited { code: 1 },
        5,
        &format!("the error\n{}", "\n".repeat(5_000)),
    );
    assert!(blank.output_cut);
    assert_eq!(
        super::output(&blank, id),
        [format!(
            "  files printed only blank lines at its end: vsd operation log {id}"
        )]
    );
}

#[test]
fn a_time_limit_and_a_signal_say_how_the_check_ended() {
    let timed_out = run(
        "declarations",
        CheckRunOutcome::TimedOut,
        60_000,
        "waiting for the database\n",
    );
    let view = checked(
        &DECLARED,
        vec![passed("config", 800), passed("files", 600), timed_out],
        61_400,
    );
    let checks = Checks::of(&view).unwrap();
    let rows = super::tree(13, &checks.lines(None));
    assert_eq!(
        rows[2],
        "             ├ ✗ declarations  timed out after 60s  60.0s"
    );
    let text = crate::render::errors::human(&error_of(view, true));
    assert!(
        text.starts_with(
            "Error [check_failed]: nothing changed on acceptance: check \"declarations\" \
             failed (timed out after 60s)\n  waiting for the database\n"
        ),
        "what it printed before the limit: {text}"
    );
    let signalled = run("declarations", CheckRunOutcome::Signalled, 900, "");
    let view = checked(&DECLARED, vec![passed("config", 800), signalled], 1_700);
    let rows = super::tree(13, &Checks::of(&view).unwrap().lines(None));
    assert_eq!(
        rows[1],
        "             ├ ✗ declarations  ended by a signal (a memory limit?)  0.9s"
    );
}

/// While a check runs: those that ended, and the running one with its
/// seconds; the checks after it are only counted.
#[test]
fn a_running_check_is_marked_and_later_ones_are_counted() {
    let view = running(2, vec![passed("config", 800)]);
    let checks = Checks::of(&view).unwrap();
    assert_eq!(checks.summary().unwrap(), "2/4 files");
    assert_eq!(
        super::tree(13, &checks.lines(Some(('⠋', 3)))),
        [
            "             ├ ✓ config                       0.8s",
            "             └ ⠋ files                          3s",
        ]
    );
    // Plain output knows no frame: only what ended.
    assert_eq!(checks.lines(None).len(), 1);
}

/// Output is the application's: it never moves the cursor or changes
/// colours, on the terminal or in JSON.
#[test]
fn check_output_is_cleaned_for_the_terminal_and_json() {
    let hostile = "\u{1b}[2J\u{1b}[31mred\u{1b}[0m\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{7}\r\n\
                   bell\u{7} back\u{8}space\n";
    let mut failed = run("files", CheckRunOutcome::Exited { code: 1 }, 5, "");
    // As an older server or a record might carry it, uncleaned.
    failed.output = hostile.to_owned();
    let shown = super::output(&failed, fixed_id::<OperationId>(9));
    assert_eq!(shown, ["  redlink", "  bell backspace"]);
    for line in &shown {
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }
    let kept = run("files", CheckRunOutcome::Exited { code: 1 }, 5, hostile);
    let json = serde_json::to_string(&kept).unwrap();
    assert!(
        json.contains(r#""output":"redlink\nbell backspace\n""#),
        "{json}"
    );
    assert!(!json.contains("\\u001b"), "{json}");
}

/// JSON carries the declared checks and every run with its name, the same
/// list the text shows.
#[test]
fn json_carries_the_declared_checks_and_the_named_runs() {
    let json = serde_json::to_string(&files_failed()).unwrap();
    assert!(
        json.contains(r#""declared":["config","files","declarations","token"]"#),
        "{json}"
    );
    assert!(
        json.contains(r#"{"name":"files","service":"app","command":["app-check","files"],"outcome":{"Exited":{"code":2}},"duration_ms":600,"output":"credential-master: "#),
        "{json}"
    );
    assert!(json.contains(r#""output_cut":false"#), "{json}");
    let checking = serde_json::to_string(&running(2, vec![passed("config", 800)])).unwrap();
    assert!(
        checking
            .contains(r#""phase":{"Check":{"RunningCheck":{"index":2,"total":4,"name":"files"}}}"#),
        "{checking}"
    );
    assert!(checking.contains(r#""Checking":{"plan":"#), "{checking}");
}
