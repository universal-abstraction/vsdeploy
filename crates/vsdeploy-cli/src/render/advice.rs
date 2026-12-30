//! What to run after an error: the one place that turns what an error knows
//! into commands. They are written out in full, with `-t` and `-i`: a bare
//! command would take its Target and Installation from the context or the
//! environment, which may name others.
use super::{remedy::Place, unfinished::Unfinished};
use crate::{address::shell, error::CliError};
use vsdeploy_domain::{
    ConfigName, Symptom,
    effect::Action,
    installation::RunIntent,
    operation::{ControlPhase, OperationKind, OperationState, Phase, PromotePhase},
    symptom::{Trouble, listed},
};
use vsdeploy_protocol::{ErrorCode, OperationDetail, OperationView, PlanView, ReplacedPlan};
use vsdeploy_workspace::{
    Stage, WorkspaceError,
    deploy::{Chain, Standing},
    operations::OperationAnswer,
    remote::{RemoteError, RemoteLoadError},
    target::{InstallationOn, Target},
    workdir::copy::CopyError,
};

/// "-i box/main/app/web", which acts there in any directory; "-t box/main
/// -i web" where the Project is not known.
pub(crate) fn scope(on: &InstallationOn) -> String {
    match on.project {
        Some(_) => format!("-i {}", shell(on)),
        None => format!("-t {} -i {}", on.target, on.name),
    }
}

/// [`scope`] of the Installation an operation acts on.
pub(super) fn scope_of(view: &OperationView, target: &Target) -> String {
    InstallationOn::of(view, target)
        .map_or_else(|| format!("-t {target} -i INSTALLATION"), |on| scope(&on))
}

/// The `try`, `then` and `or` lines of an error, and what a command leaves
/// that ended early.
pub(super) fn of(error: &CliError) -> Vec<(&'static str, String)> {
    if let CliError::Project(vsdeploy_project::ProjectError::Configuration(_)) = error {
        let remedy = "complete deploy/project.toml, then vsd project check";
        return vec![("try", remedy.to_owned())];
    }
    if let CliError::Seek(error) = error {
        return error.advice();
    }
    let Some((cause, steps)) = error.cause() else {
        return Vec::new();
    };
    let mut lines = remedy(error, cause);
    lines.extend(after(
        cause,
        (error.chain(), error.withdrawn(), error.standing()),
        steps,
    ));
    // A "no" says it in its own words, and a step that failed says what runs
    // and shows the removal among the steps.
    let told = error.ruled_out().is_some()
        || matches!(
            cause,
            WorkspaceError::NotConfirmed(_) | WorkspaceError::OperationFailed { .. }
        );
    if error.withdrawn() && !told {
        lines.insert(0, ("left", super::unfinished::REMOVED.to_owned()));
    }
    lines
}

/// What the rule that refused says a person can do.
fn remedy(error: &CliError, cause: &WorkspaceError) -> Vec<(&'static str, String)> {
    let Some(remedy) = cause.remedy() else {
        return Vec::new();
    };
    let place = if let WorkspaceError::OperationFailed { operation, target } = cause {
        Place::of(target, operation)
    } else if let Some((target, last)) = error.ruled_out() {
        Place::of(target, last)
    } else if let CliError::Refused { on, .. } = error {
        Place::at((**on).clone())
    } else {
        Place::new(cause.target(), None)
    };
    super::remedy::lines(&remedy, &place)
}

/// The advice for a command that ended before its operation did, by Ctrl-C or
/// a lost connection.
fn ended_early(
    cause: &WorkspaceError,
    chain: Option<Chain>,
    steps: &[OperationAnswer],
) -> Vec<(&'static str, String)> {
    let Some(target) = cause.target() else {
        return Vec::new();
    };
    let ended = Unfinished {
        target,
        chain,
        steps,
    };
    if let WorkspaceError::WaitLost { operation, .. }
    | WorkspaceError::Detached {
        last: Some(operation),
        ..
    } = cause
    {
        let answer = matches!(cause, WorkspaceError::WaitLost { source, .. }
            if matches!(**source, WorkspaceError::Server { .. }));
        ended.accepted(operation, answer)
    } else if let WorkspaceError::SubmissionUnknown { sent, .. }
    | WorkspaceError::SubmissionInterrupted(sent) = cause
    {
        ended.unknown(sent)
    } else if let WorkspaceError::SubmissionNotSent { .. } = cause {
        ended.not_sent()
    } else if let WorkspaceError::Detached { id, .. } = cause {
        vec![("try", format!("vsd operation show {id} --wait"))]
    } else {
        ended.left()
    }
}

fn unreachable(stage: Stage, trial: &str) -> Vec<(&'static str, String)> {
    let remedy = match stage {
        Stage::Refused => return Vec::new(),
        Stage::Connecting | Stage::Running => trial.to_owned(),
        Stage::Starting => "vsd doctor -t REMOTE/STORE".to_owned(),
    };
    vec![("try", remedy)]
}

const UNKNOWN_STORE: &str = "vsd store show -t REMOTE/STORE for a Store that exists, \
                             vsd store init REMOTE/STORE for a new one";

/// Edits nobody said what to do with, in a command that asks nobody.
fn unsent(copy: &InstallationOn) -> Vec<(&'static str, String)> {
    let typed = &crate::output::presentation().typed;
    let with = |option: &str| {
        typed
            .allowing(option, copy)
            .unwrap_or_else(|| option.to_owned())
    };
    vec![
        (
            "try",
            format!("{}, which takes them along", with("--with-edits")),
        ),
        (
            "or",
            format!("{}, which leaves them here", with("--allow-unpushed")),
        ),
    ]
}

/// The list with the numbers of the Releases that can go there.
fn releases(on: &InstallationOn) -> String {
    match &on.project {
        Some(project) => {
            let address = shell(format!("{}/{project}", on.target));
            format!("vsd release list -p {address}")
        }
        None => format!("vsd release list -t {}", on.target),
    }
}

/// A value to write, then the same command.
fn example_value(
    on: &InstallationOn,
    files: &[(ConfigName, usize)],
) -> Vec<(&'static str, String)> {
    let file = files.first().map_or("CONFIG", |(file, _)| file.as_str());
    let typed = &crate::output::presentation().typed;
    // `config edit --apply` has no such option, and the edit is saved.
    let meant = typed
        .allowing("--allow-changeme", on)
        .unwrap_or_else(|| format!("vsd config apply {} --allow-changeme", scope(on)));
    vec![
        (
            "try",
            format!(
                "vsd config edit {} {}, then this command again",
                shell(file),
                scope(on)
            ),
        ),
        ("or", format!("{meant}, if the word is meant")),
    ]
}

/// The two ways to say which code a command takes that asks nobody.
fn unnamed_code(on: &InstallationOn) -> Vec<(&'static str, String)> {
    let typed = &crate::output::presentation().typed;
    let with = |option: &str| {
        typed
            .allowing(option, on)
            .unwrap_or_else(|| option.to_owned())
    };
    vec![
        (
            "try",
            format!("{}, which takes the code here", with("--publish --yes")),
        ),
        (
            "or",
            format!(
                "{}, with N from `{}`",
                with("--release N --yes"),
                releases(on)
            ),
        ),
    ]
}

/// Where the Plan is that a Promote names.
fn unnamed_plan(on: &InstallationOn) -> Vec<(&'static str, String)> {
    let shown = format!("vsd installation show {}, then --plan ID", scope(on));
    vec![("try", shown)]
}

/// What a command without the Project's directory can deploy.
fn no_code(on: &InstallationOn) -> Vec<(&'static str, String)> {
    let typed = &crate::output::presentation().typed;
    let release = typed
        .allowing("--release N", on)
        .unwrap_or_else(|| "--release N".to_owned());
    vec![
        ("try", format!("{release}, with N from `{}`", releases(on))),
        (
            "or",
            format!("vsd start {}, which starts what is installed", scope(on)),
        ),
    ]
}

/// The two ways to change an application that is stopped.
fn stopped(on: &InstallationOn) -> Vec<(&'static str, String)> {
    let typed = &crate::output::presentation().typed;
    // `config edit --apply` has no such option, and the edit is saved.
    let held = typed
        .allowing("--no-deploy", on)
        .unwrap_or_else(|| format!("vsd config apply {} --no-deploy", scope(on)));
    vec![
        ("try", format!("{held}, which only prepares it")),
        (
            "or",
            format!("vsd start {}, then this command again", scope(on)),
        ),
    ]
}

fn after(
    cause: &WorkspaceError,
    (chain, withdrawn, standing): (Option<Chain>, bool, Option<&Standing>),
    steps: &[OperationAnswer],
) -> Vec<(&'static str, String)> {
    match cause {
        WorkspaceError::Server { code, .. } | WorkspaceError::NotAccepted { code, .. } => {
            not_accepted(cause, *code, (chain, withdrawn), steps)
        }
        WorkspaceError::OtherVersion { .. } => refused(ErrorCode::VersionMismatch),
        WorkspaceError::Remote(RemoteError::UnknownStore(_)) => {
            vec![("try", UNKNOWN_STORE.to_owned())]
        }
        WorkspaceError::Unsent { copy, .. } => unsent(copy),
        WorkspaceError::ExampleValue { on, files } => example_value(on, files),
        WorkspaceError::CodeNotNamed(on) => unnamed_code(on),
        WorkspaceError::NoCodeHere(on) => no_code(on),
        WorkspaceError::PlanNotNamed(on) => unnamed_plan(on),
        WorkspaceError::WouldStart(on) => stopped(on),
        WorkspaceError::Copy(copy) => about_copy(copy),
        WorkspaceError::Unreachable { failure, trial, .. } => unreachable(failure.stage, trial),
        // Nothing is left of the Revision; `of` says so.
        WorkspaceError::Interrupted { .. } if withdrawn => Vec::new(),
        WorkspaceError::WaitLost { .. }
        | WorkspaceError::SubmissionNotSent { .. }
        | WorkspaceError::SubmissionUnknown { .. }
        | WorkspaceError::SubmissionInterrupted(_)
        | WorkspaceError::Detached { .. }
        | WorkspaceError::Interrupted { .. } => ended_early(cause, chain, steps),
        WorkspaceError::OperationFailed { operation, target } => {
            let ended = Unfinished {
                target,
                chain,
                steps,
            };
            failed(operation, &ended, (withdrawn, standing))
        }
        WorkspaceError::Profile(profile) => about_profile(profile),
        // What failed says it all.
        WorkspaceError::Home(_)
        | WorkspaceError::Target(_)
        | WorkspaceError::RemoteName(_)
        | WorkspaceError::Remote(_)
        | WorkspaceError::UserConfig(_)
        | WorkspaceError::Private(_)
        | WorkspaceError::Context(_)
        | WorkspaceError::Ticket { .. }
        | WorkspaceError::TicketElsewhere { .. }
        | WorkspaceError::AmbiguousTicket { .. }
        | WorkspaceError::Io(_)
        | WorkspaceError::LocalIo { .. }
        | WorkspaceError::InvalidId(_)
        | WorkspaceError::InvalidValue(_)
        | WorkspaceError::Input(_)
        | WorkspaceError::Transport(_)
        | WorkspaceError::Lost(_)
        | WorkspaceError::Unanswered { .. }
        | WorkspaceError::UploadInterrupted
        | WorkspaceError::ChainStopped { .. }
        | WorkspaceError::ForeignSubmission { .. }
        | WorkspaceError::Rule(_)
        | WorkspaceError::NotConfirmed(_) => Vec::new(),
    }
}

/// What a refused request says to do, and what the chain it ended left
/// prepared.
fn not_accepted(
    cause: &WorkspaceError,
    code: ErrorCode,
    (chain, withdrawn): (Option<Chain>, bool),
    steps: &[OperationAnswer],
) -> Vec<(&'static str, String)> {
    // A remedy of the server names the operation to wait for.
    let mut lines = if cause.remedy().is_some() {
        Vec::new()
    } else {
        refused(code)
    };
    if let Some(target) = cause.target().filter(|_| !withdrawn) {
        let ended = Unfinished {
            target,
            chain,
            steps,
        };
        lines.extend(ended.waits());
    }
    lines
}

/// The way on after an operation that failed, and what a refused chain left
/// prepared.
fn failed(
    operation: &OperationView,
    ended: &Unfinished<'_>,
    (withdrawn, standing): (bool, Option<&Standing>),
) -> Vec<(&'static str, String)> {
    let mut lines = way_on(operation, ended.target, (ended.steps, standing));
    if operation.state.left_what_runs(operation.kind) && !withdrawn {
        lines.extend(ended.waits());
    }
    lines
}

fn refused(code: ErrorCode) -> Vec<(&'static str, String)> {
    let remedy = match code {
        ErrorCode::VersionMismatch => {
            "vsd version, then upgrade the older side: vsd on this machine, or vsd server upgrade REMOTE"
        }
        ErrorCode::Busy => "vsd operation list, then wait or cancel it",
        ErrorCode::StoreMismatch
        | ErrorCode::InvalidRequest
        | ErrorCode::NotFound
        | ErrorCode::AmbiguousPrefix
        | ErrorCode::ProjectMismatch
        | ErrorCode::Refused
        | ErrorCode::RequestMismatch
        | ErrorCode::AccessDenied
        | ErrorCode::Internal => return Vec::new(),
    };
    vec![("try", remedy.to_owned())]
}

fn about_profile(error: &RemoteLoadError) -> Vec<(&'static str, String)> {
    let remedy = match error {
        RemoteLoadError::Missing(_) => {
            "vsd remote list for the profiles there are, vsd remote example for one to start from"
        }
        RemoteLoadError::Read { .. }
        | RemoteLoadError::Decode { .. }
        | RemoteLoadError::Name { .. }
        | RemoteLoadError::Canonicalize { .. } => return Vec::new(),
    };
    vec![("try", remedy.to_owned())]
}

fn about_copy(error: &CopyError) -> Vec<(&'static str, String)> {
    match error {
        CopyError::Edited { .. } => vec![(
            "try",
            "--discard-local, which replaces them and keeps what they were beside the others"
                .to_owned(),
        )],
        CopyError::ChangedOnServer { copy, files } => {
            let file = files.first().map_or("CONFIG", ConfigName::as_str);
            let on = scope(copy);
            vec![(
                "try",
                format!(
                    "vsd config pull {file} {on} --discard-local, which takes the server's and keeps \
                     yours beside it, then vsd config edit {file} {on}"
                ),
            )]
        }
        CopyError::ReplacedWhileEdited { copy, file } => vec![(
            "try",
            format!(
                "vsd config edit {file} {}, and look at what it is now",
                scope(copy)
            ),
        )],
        CopyError::Foreign { .. }
        | CopyError::Private(_)
        | CopyError::Invalid { .. }
        | CopyError::OldSettings { .. }
        | CopyError::OtherInstallation { .. }
        | CopyError::Io { .. } => Vec::new(),
    }
}

/// What an operation that did not finish left on its Installation, and how to
/// go on: a Promote or restart stops the application before it starts it, so
/// where it ended decides what is there now.
fn way_on(
    view: &OperationView,
    target: &Target,
    (steps, standing): (&[OperationAnswer], Option<&Standing>),
) -> Vec<(&'static str, String)> {
    let (OperationState::Failed {
        phase: Some(phase), ..
    }
    | OperationState::Interrupted { phase: Some(phase) }) = &view.state
    else {
        return Vec::new();
    };
    let on = scope_of(view, target);
    let before = Before::of(steps);
    match (phase, view.kind) {
        (Phase::Promote(PromotePhase::StoppingApplication), _) => match before {
            Before::Nothing => vec![("now", "nothing is installed yet, no service was started".to_owned())],
            Before::AVersion | Before::Stopped | Before::Unknown => vec![
                ("go back", format!("vsd start {on}")),
                (
                    "now",
                    "what ran before is still installed; the services this deploy changes are stopped or stopping, and a reboot starts nothing"
                        .to_owned(),
                ),
            ],
        },
        (
            Phase::Promote(PromotePhase::StartingApplication | PromotePhase::WaitingForReadiness),
            _,
        ) => after_the_switch(&on, before, (&view.state, steps, standing)),
        (Phase::Promote(PromotePhase::EnablingAutostart), _) => vec![
            ("try", format!("vsd start {on}")),
            (
                "now",
                "the new version runs and became ready, but a reboot starts nothing".to_owned(),
            ),
        ],
        (Phase::Control(ControlPhase::Stopping), OperationKind::Restart) => vec![
            ("try", format!("vsd start {on}")),
            ("now", "the application is stopped or stopping".to_owned()),
        ],
        (Phase::Control(ControlPhase::Stopping), OperationKind::Stop) => vec![
            ("try", format!("vsd stop {on}")),
            ("or", format!("vsd start {on}")),
            ("now", "a part of the application may still run".to_owned()),
        ],
        _ => Vec::new(),
    }
}

/// Once the old version stopped, a Promote makes the new one the installed
/// version before it starts it (domain, "Promote records its intent").
fn after_the_switch(
    on: &str,
    before: Before,
    (state, steps, standing): (&OperationState, &[OperationAnswer], Option<&Standing>),
) -> Vec<(&'static str, String)> {
    let back = format!("vsd rollback {on}{}", restarts(steps));
    let fix = "fix the code and deploy again".to_owned();
    let mut lines = match before {
        Before::Nothing => vec![("try", fix)],
        // A version was installed, but none ever became ready.
        Before::AVersion | Before::Stopped if standing.is_some_and(|now| now.back.is_none()) => {
            vec![("try", fix)]
        }
        Before::AVersion | Before::Stopped => vec![("go back", back), ("or", fix)],
        Before::Unknown => vec![
            ("go back", format!("{back}, if a version ran before")),
            ("or", fix),
        ],
    };
    // A database or another host was away: the version itself is good.
    let start = format!("vsd start {on}, if the cause was outside of it and is gone");
    lines.push(("or", start));
    let mut now: Vec<String> = down_and_up(state, steps, standing);
    now.push(format!(
        "nothing starts after a reboot until `vsd start {on}`"
    ));
    lines.push(("now", now.join("; ")));
    lines
}

/// "api is down, db and worker run": the services that did not come up, those
/// that came up and did not stay, and those the deploy did not touch, unless
/// they do not run either.
fn down_and_up(
    state: &OperationState,
    steps: &[OperationAnswer],
    standing: Option<&Standing>,
) -> Vec<String> {
    let OperationState::Failed { symptoms, .. } = state else {
        return Vec::new();
    };
    // One that ended may have been started again.
    let unsteady = |it: &&Symptom| it.trouble == Trouble::DidNotKeepRunning;
    let (ended, down): (Vec<&Symptom>, Vec<&Symptom>) = symptoms.iter().partition(unsteady);
    let ended: Vec<&str> = ended.iter().map(|it| it.subject.as_str()).collect();
    let down: Vec<&str> = down.iter().map(|it| it.subject.as_str()).collect();
    let kept: Vec<&str> = prepared(steps)
        .into_iter()
        .flat_map(|plan| &plan.effects)
        .filter(|(_, effect)| effect.action == Action::Keep)
        .filter(|(name, _)| standing.is_none_or(|now| !now.down.contains(*name)))
        .map(|(name, _)| name.as_str())
        .filter(|name| !symptoms.iter().any(|it| it.subject.as_str() == *name))
        .collect();
    let said: Vec<String> = [
        (down, "is down", "are down"),
        (ended, "did not keep running", "did not keep running"),
        (kept, "runs", "run"),
    ]
    .into_iter()
    .filter(|(names, ..)| !names.is_empty())
    .map(|(names, one, many)| {
        let verb = if names.len() == 1 { one } else { many };
        format!("{} {verb}", listed(&names))
    })
    .collect();
    if said.is_empty() {
        said
    } else {
        vec![said.join(", ")]
    }
}

/// The Plan the steps of a chain prepared.
fn prepared(steps: &[OperationAnswer]) -> Option<&PlanView> {
    steps
        .iter()
        .find_map(|step| match step.operation.detail.as_deref() {
            Some(OperationDetail::Prepared(plan)) => Some(&**plan),
            Some(_) | None => None,
        })
}

/// The `--restart` options for the services the Plan of the steps was allowed
/// to replace and did: the way back replaces them again.
fn restarts(steps: &[OperationAnswer]) -> String {
    let Some(plan) = prepared(steps) else {
        return String::new();
    };
    let kept = |name| {
        plan.effects
            .get(name)
            .is_some_and(|effect| effect.action == Action::Keep)
    };
    let replaced = plan.restart.iter().filter(|name| !kept(*name));
    replaced.fold(String::new(), |words, name| {
        format!("{words} --restart {name}")
    })
}

/// Whether the Installation ran a version when its Plan was prepared, as the
/// steps of a chain tell; a Promote on its own does not say.
#[derive(Clone, Copy)]
pub(super) enum Before {
    Nothing,
    AVersion,
    /// A version that was stopped.
    Stopped,
    Unknown,
}
impl Before {
    pub(super) fn of(steps: &[OperationAnswer]) -> Self {
        let Some(plan) = prepared(steps) else {
            return Self::Unknown;
        };
        let stopped = |replaces: &ReplacedPlan| replaces.run_intent == RunIntent::Stopped;
        match (plan.prepared_against, &plan.replaces) {
            (None, _) => Self::Nothing,
            (Some(_), Some(replaces)) if stopped(replaces) => Self::Stopped,
            (Some(_), _) => Self::AVersion,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::OperationId;

    fn on() -> InstallationOn {
        InstallationOn {
            target: "box/main".parse().unwrap(),
            project: None,
            name: "web".parse().unwrap(),
        }
    }

    /// The name of a config may have a space, and `config edit --apply` has no
    /// option that takes the word.
    #[test]
    fn an_example_value_is_answered_with_commands_that_run() {
        let files = [("app settings.json".parse().unwrap(), 1)];
        let lines = example_value(&on(), &files);
        let expected = [
            "vsd config edit 'app settings.json' -t box/main -i web, then this command again",
            "vsd config apply -t box/main -i web --allow-changeme, if the word is meant",
        ];
        let lines: Vec<String> = lines.into_iter().map(|(_, line)| line).collect();
        assert_eq!(lines, expected);
    }

    /// The operation that keeps an Installation busy may be of another
    /// machine, so its commands name the Store, also inside a chain.
    #[test]
    fn a_busy_installation_is_waited_for_where_it_is() {
        let id = crate::render::fixed_id::<OperationId>(63);
        let refused = || WorkspaceError::NotAccepted {
            target: on().target,
            code: ErrorCode::Busy,
            message: "web is busy".to_owned(),
            remedy: Some(Box::new(vsdeploy_domain::Remedy::WaitFor(id))),
        };
        let stopped = WorkspaceError::ChainStopped {
            chain: Chain::Deploy,
            target: on().target,
            steps: Vec::new(),
            withdrawn: false,
            standing: None,
            source: Box::new(refused()),
        };
        for error in [refused(), stopped] {
            let lines = of(&CliError::from(error));
            assert_eq!(
                lines[..2],
                [
                    (
                        "wait",
                        format!("vsd operation show {id} --wait -t box/main")
                    ),
                    ("or", format!("vsd operation cancel {id} -t box/main")),
                ]
            );
        }
    }

    /// The server answered that it cannot record how the operation ended, so
    /// nothing says that it goes on there.
    #[test]
    fn a_wait_the_server_ended_does_not_say_that_the_operation_goes_on() {
        let left = |source: WorkspaceError| {
            let operation = Box::new(crate::render::tests::promote_accepted());
            let lost = WorkspaceError::WaitLost {
                target: on().target,
                operation,
                source: Box::new(source),
            };
            let stopped = WorkspaceError::ChainStopped {
                chain: Chain::Deploy,
                target: on().target,
                steps: Vec::new(),
                withdrawn: false,
                standing: None,
                source: Box::new(lost),
            };
            let lines = of(&CliError::from(stopped));
            lines.into_iter().find(|(label, _)| *label == "left")
        };
        let answered = left(WorkspaceError::Server {
            code: ErrorCode::Internal,
            message: "its worker on the server is gone".to_owned(),
            candidates: Vec::new(),
            remedy: None,
        });
        let untold = "the Promote was started, and the server cannot say whether it goes on";
        assert_eq!(answered.unwrap().1, untold);
        let lost = left(WorkspaceError::Transport("the connection was lost".into()));
        assert_eq!(
            lost.unwrap().1,
            "the Promote was started and goes on at the server"
        );
    }

    /// Advice names Target and Installation: run as printed, it acts on
    /// what the error is about and not on the context's.
    #[test]
    fn advice_names_where_it_acts() {
        let id = crate::render::fixed_id::<vsdeploy_domain::OperationId>(63);
        let files = vec!["app.env".parse().unwrap()];
        let changed = WorkspaceError::Copy(CopyError::ChangedOnServer {
            copy: Box::new(on()),
            files: files.clone(),
        });
        let unsent = WorkspaceError::Unsent {
            copy: Box::new(on()),
            files,
        };
        let stopped = WorkspaceError::WouldStart(Box::new(on()));
        for (error, wanted) in [
            (unsent, "--with-edits, which takes them along".to_owned()),
            (
                stopped,
                "vsd config apply -t box/main -i web --no-deploy, which only prepares it".to_owned(),
            ),
            (
                changed,
                "vsd config pull app.env -t box/main -i web --discard-local, which takes the \
                 server's and keeps yours beside it, then vsd config edit app.env -t box/main -i web"
                    .to_owned(),
            ),
            (
                WorkspaceError::SubmissionInterrupted(vsdeploy_workspace::error::Sent {
                    id,
                    kind: OperationKind::Start,
                    target: on().target,
                }),
                format!("vsd operation show {id} --wait"),
            ),
        ] {
            assert_eq!(of(&error.into())[0], ("try", wanted));
        }
    }
}
