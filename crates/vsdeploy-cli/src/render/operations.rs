//! Operations in `text` and `wide`: one line per finished operation, naming
//! what it made or changed (docs/contracts/cli-output.md, "Operations").
use super::Style;
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    LogicalName, NetworkName, Notice, ReleaseSequence, RevisionId, RevisionNumber, Version,
    attachment::NetworkChangeKind,
    check::CheckRun,
    effect::{Action, Cause, Difference, Effects, ServiceEffect},
    network::NetworkMember,
    operation::{CheckOutcome, OperationKind, OperationResult, OperationState},
    plan::PublishedPort,
    settings::{Setting, SettingDifference},
};
use vsdeploy_protocol::{
    CancelledOperation, CheckView, InstallationSummary, OperationDetail, OperationView, PlanView,
    ReleaseDetail, RevisionEntry,
};
use vsdeploy_workspace::{
    operations::outcome_text,
    releases::{self, ArtifactOrigin},
    target::Target,
};

pub(crate) use vsdeploy_workspace::operations::command_name;

/// A completed Check by its recorded outcome, the operation's result: whether
/// it passed, the Check it recorded, and the runs its detail holds when the
/// server sent them. `None` for any other operation or state: only a
/// completed Check has a verdict.
fn completed_check(view: &OperationView) -> Option<(CheckOutcome, Option<&CheckView>)> {
    let OperationState::Succeeded {
        result: OperationResult::Check(outcome),
    } = &view.state
    else {
        return None;
    };
    let detail = match view.detail.as_deref() {
        Some(OperationDetail::Checked(check)) => Some(check),
        Some(_) | None => None,
    };
    Some((*outcome, detail))
}

/// Why a completed Check did not pass: the check that ended it and how
/// ("files exited with 2"), when the runs are known. `None` when it passed
/// or is no completed Check.
pub(crate) fn failed_check(view: &OperationView) -> Option<String> {
    let (outcome, detail) = completed_check(view)?;
    if outcome.passed {
        return None;
    }
    let reason = detail.and_then(|check| check.runs.iter().find_map(CheckRun::reason));
    Some(reason.unwrap_or_else(|| "a check did not pass".to_owned()))
}

/// What a Check found, for its step line: "4 checks passed", "files failed
/// · 2 of 4 ran", "no checks declared · passed" (D40). `None` for any other
/// operation, and for a Check without a verdict.
pub(crate) fn check_findings(view: &OperationView) -> Option<String> {
    let (outcome, detail) = completed_check(view)?;
    let summary = super::checks::Checks::of(view).and_then(|checks| checks.summary());
    match (summary, detail) {
        (Some(summary), Some(_)) => Some(summary),
        _ if outcome.passed => Some("passed".to_owned()),
        _ => failed_check(view),
    }
}

/// The result line of a completed Check: "Check of Plan 1a2b3c4d passed · 4
/// checks", "Check of Plan 1a2b3c4d failed · files exited with 2 · 2 of 4
/// checks ran", "Check of Plan 1a2b3c4d passed · no checks declared".
fn checked(
    view: &OperationView,
    outcome: CheckOutcome,
    detail: Option<&CheckView>,
    style: &Style<'_>,
) -> String {
    let subject = detail.map_or_else(
        || format!("Check {}", style.id(outcome.check)),
        |check| format!("Check of Plan {}", style.id(check.plan)),
    );
    let Some(check) = detail else {
        let verdict = if outcome.passed {
            "passed"
        } else {
            "failed · a check did not pass"
        };
        return format!("{subject} {verdict}");
    };
    let ran = u64::try_from(check.runs.len()).unwrap_or(u64::MAX);
    if outcome.passed {
        if check.runs.is_empty() {
            return format!("{subject} passed · no checks declared");
        }
        return format!("{subject} passed · {}", count(ran, "check"));
    }
    let reason = failed_check(view).unwrap_or_else(|| "a check did not pass".to_owned());
    let total = check.declared.len().max(check.runs.len());
    format!("{subject} failed · {reason} · {ran} of {total} checks ran")
}

/// The lines of a Check's checks under its result: one per declared check
/// (D40); none for any other operation or a Check that declares none.
pub(crate) fn check_lines(view: &OperationView) -> Vec<String> {
    super::checks::Checks::of(view).map_or_else(Vec::new, |checks| {
        super::checks::listed(&checks.lines(None))
    })
}

/// The word of an action, as planned and as done. With [`why`], the only
/// place that words the effects of a deploy in a line (D37): no strategy logic here.
pub(super) fn verb(action: Action, done: bool) -> &'static str {
    match (action, done) {
        (Action::Replace, false) => "replaces",
        (Action::Replace, true) => "replaced",
        (Action::Restart, false) => "restarts",
        (Action::Restart, true) => "restarted",
        (Action::Start, false) => "starts",
        (Action::Start, true) => "started",
        (Action::Stop, false) => "stops",
        (Action::Stop, true) => "stopped",
        (Action::Keep, false) => "keeps",
        (Action::Keep, true) => "kept",
    }
}

/// Why a service is not simply kept, where the reason says more than the
/// action does.
fn why(cause: Cause) -> Option<String> {
    match cause {
        Cause::Difference(Difference::Changed {
            image,
            configuration,
            definition,
        }) => {
            let parts: Vec<&str> = [
                ("image", image),
                ("configuration", configuration),
                ("definition", definition),
            ]
            .into_iter()
            .filter_map(|(part, changed)| changed.then_some(part))
            .collect();
            Some(parts.join(" and "))
        }
        Cause::Dependency => Some("a service it depends on changes".to_owned()),
        Cause::Difference(Difference::New) => Some("new".to_owned()),
        Cause::Difference(Difference::Dropped) => Some("dropped by the Release".to_owned()),
        Cause::Difference(Difference::Unchanged) | Cause::Requested => None,
    }
}

/// What a deploy does to each service ("replaces api, keeps db"), or once it
/// ran, what it did ("replaced api, kept db"); `reasons` adds why to each
/// service ("replaces api (image)").
pub(crate) fn effects(effects: &Effects, done: bool, reasons: bool) -> String {
    /// The actions in the order they are told.
    const ORDER: [Action; 5] = [
        Action::Replace,
        Action::Restart,
        Action::Start,
        Action::Stop,
        Action::Keep,
    ];
    let service = |name: &LogicalName, effect: &ServiceEffect| match why(effect.cause) {
        Some(reason) if reasons => format!("{name} ({reason})"),
        Some(_) | None => name.to_string(),
    };
    let parts: Vec<String> = ORDER
        .into_iter()
        .filter_map(|action| {
            let names: Vec<String> = effects
                .iter()
                .filter(|(_, effect)| effect.action == action)
                .map(|(name, effect)| service(name, effect))
                .collect();
            (!names.is_empty()).then(|| format!("{} {}", verb(action, done), names.join(", ")))
        })
        .collect();
    if parts.is_empty() {
        "no services".to_owned()
    } else {
        parts.join(", ")
    }
}

/// What a finished command did to each service, and which it found running.
pub(crate) fn went(view: &OperationView, done: &Effects, reasons: bool) -> String {
    let ran: BTreeSet<&LogicalName> = view
        .notices
        .iter()
        .flat_map(|notice| match notice {
            Notice::AlreadyRan { services } => services.iter().collect(),
            Notice::Killed { .. } => Vec::new(),
        })
        .collect();
    if ran.is_empty() {
        return effects(done, true, reasons);
    }
    let mut acted = done.clone();
    acted.retain(|name, _| !ran.contains(name));
    let names: Vec<&str> = ran.iter().map(|name| name.as_str()).collect();
    let ran = format!("already running: {}", names.join(", "));
    if acted.is_empty() {
        ran
    } else {
        format!("{} · {ran}", effects(&acted, true, reasons))
    }
}

/// What an operation came across that a person may want to act on, a line
/// each.
pub(crate) fn notice_lines(view: &OperationView) -> Vec<String> {
    let notices = view.notices.iter();
    notices
        .filter_map(|notice| match notice {
            Notice::Killed {
                service,
                grace_seconds,
            } => Some(format!(
                "! {service} did not stop by itself and was killed after {grace_seconds}s; handle SIGTERM or set RunInit"
            )),
            Notice::AlreadyRan { .. } => None,
        })
        .collect()
}

/// "1 volume", "3 volumes".
pub(crate) fn count(count: impl Into<u64>, word: &str) -> String {
    let count = count.into();
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

/// "Release 5 (1.0.1)".
pub(crate) fn release_name(sequence: ReleaseSequence, version: &Version) -> String {
    format!("Release {}", release_number(sequence, version))
}

/// "5 (1.0.1)", where the word Release stands next to it already.
pub(super) fn release_number(sequence: ReleaseSequence, version: &Version) -> String {
    format!("{sequence} ({version})")
}

/// "Revision #3"; `wide` adds the ID.
pub(crate) fn revision_name(number: RevisionNumber, id: RevisionId, style: &Style<'_>) -> String {
    if style.wide {
        format!("Revision {number} ({id})")
    } else {
        format!("Revision {number}")
    }
}

/// The line of one operation: what it made or changed once it succeeded,
/// otherwise its command, ID and state.
pub(crate) fn line(view: &OperationView, style: &Style<'_>) -> String {
    let OperationState::Succeeded { result } = &view.state else {
        return format!(
            "{} {} {}",
            command_name(view.kind),
            style.id(view.operation),
            outcome_text(&view.state)
        );
    };
    if let Some((outcome, detail)) = completed_check(view) {
        return checked(view, outcome, detail, style);
    }
    match view.detail.as_deref() {
        Some(detail) => detailed(view, (result, detail), style),
        None => told(view, result, style),
    }
}

fn detailed(
    view: &OperationView,
    (result, detail): (&OperationResult, &OperationDetail),
    style: &Style<'_>,
) -> String {
    match detail {
        OperationDetail::Published(release) => published(release, style),
        OperationDetail::InstallationCreated(installation) => format!(
            "Installation {} created{} · {}",
            installation.name,
            style.on_target(),
            style.id(installation.id)
        ),
        OperationDetail::NetworkCreated(network) => {
            format!("Network {} created{}", network.name, style.on_target())
        }
        OperationDetail::RevisionCreated(entry) => revision_created(view, entry, style),
        OperationDetail::Settled(settings) => {
            let values = super::details::settings(settings);
            format!(
                "{}: {}",
                installation(view),
                joined_or(&values, "nothing to set")
            )
        }
        OperationDetail::Prepared(plan) => prepared(view, plan, style),
        OperationDetail::Checked(check) => {
            let outcome = CheckOutcome {
                check: check.check,
                passed: check.passed,
            };
            checked(view, outcome, Some(check), style)
        }
        OperationDetail::Checking(_) => format!(
            "{} {} {}",
            command_name(view.kind),
            style.id(view.operation),
            outcome_text(&view.state)
        ),
        OperationDetail::Started {
            installation,
            effects,
        } => {
            let line = started(installation, None, style);
            format!("{line} · {}", went(view, effects, style.wide))
        }
        OperationDetail::Stopped(installation) => format!("{} stopped", installation.name),
        OperationDetail::Cancelled(operation) => cancelled(operation, style),
        OperationDetail::Ran(_) => told(view, result, style),
        OperationDetail::Gone => format!(
            "{} succeeded; what it made was removed since",
            command_name(view.kind)
        ),
    }
}

fn cancelled(operation: &CancelledOperation, style: &Style<'_>) -> String {
    // They stop the application before they start it.
    let stops = matches!(
        operation.kind,
        OperationKind::Promote | OperationKind::Restart
    );
    let left = if stops {
        ", which may leave the application stopped"
    } else {
        ""
    };
    format!(
        "Cancel recorded for {} {}; it stops at its next step{left}",
        command_name(operation.kind),
        style.id(operation.operation)
    )
}

/// What runs on an Installation: "staging runs Revision #3 · Release 5
/// (1.0.1)", with what each service went through when known.
pub(crate) fn started(
    installation: &InstallationSummary,
    done: Option<&Effects>,
    style: &Style<'_>,
) -> String {
    let Some(active) = &installation.active else {
        return format!("{} runs nothing", installation.name);
    };
    let mut line = format!(
        "{} runs {} · {}",
        installation.name,
        revision_name(active.revision_number, active.selection.revision(), style),
        release_name(active.release_sequence, &active.release_version)
    );
    if let Some(done) = done {
        line.push_str(" · ");
        line.push_str(&effects(done, true, style.wide));
    }
    line
}

/// After a Promote of an earlier Revision by name (`deploy --revision`) the
/// newest Revision is still the later one, which a plain `deploy` takes: the
/// command that makes what runs the newest (D36). `None` when what runs is
/// the newest, as after `vsd rollback`.
pub(crate) fn continuation(
    view: &OperationView,
    target: &Target,
    style: &Style<'_>,
) -> Option<String> {
    // Only a Promote chose what runs; a start or restart of an older
    // Revision while a newer one waits to be deployed is no rollback.
    let (OperationKind::Promote, Some(OperationDetail::Started { installation, .. })) =
        (view.kind, view.detail.as_deref())
    else {
        return None;
    };
    let active = installation.active.as_ref()?;
    let latest = installation.latest_revision?;
    let running = active.selection.revision();
    if latest == running || !matches!(view.state, OperationState::Succeeded { .. }) {
        return None;
    }
    let name = &installation.name;
    let number = active.revision_number;
    Some(format!(
        "The newest Revision of {name} is still {}, which a plain `vsd deploy` deploys. \
         To continue from Revision {number}, make a copy of it the newest:\n  \
         vsd revision copy {} {}",
        style.id(latest),
        number.get(),
        super::advice::scope_of(view, target),
    ))
}

fn published(release: &ReleaseDetail, style: &Style<'_>) -> String {
    let summary = &release.summary;
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (name, artifact) in &release.artifacts {
        let how = match releases::origin_of(summary, artifact) {
            ArtifactOrigin::Reused => "reused",
            ArtifactOrigin::Pulled => "pulled",
            ArtifactOrigin::Built => "built",
        };
        groups.entry(how).or_default().push(name.to_string());
    }
    let mut parts = vec![
        format!(
            "{} published{}",
            release_name(summary.sequence, &summary.version),
            style.on_target()
        ),
        style.id(summary.id),
    ];
    parts.extend(
        groups
            .into_iter()
            .map(|(how, names)| format!("{how} {}", names.join(", "))),
    );
    parts.join(" · ")
}

/// One that came with files names them; a copy names the Revision it repeats (D36).
fn revision_created(view: &OperationView, entry: &RevisionEntry, style: &Style<'_>) -> String {
    let revision = &entry.revision;
    let name = revision_name(revision.number, revision.id, style);
    let release = release_name(entry.release_sequence, &entry.release_version);
    if let Some(source) = revision.copied_from {
        return format!(
            "{name} created on {} as a copy of Revision {} · {release}",
            installation(view),
            source.number
        );
    }
    if view.kind == OperationKind::InstallationConfigure {
        let changes = entry.changes.iter();
        let differences: Vec<String> = changes
            .flat_map(|changes| &changes.settings)
            .map(difference)
            .collect();
        let mut parts = vec![format!("{name} made for {}", installation(view)), release];
        parts.extend(differences);
        return parts.join(" · ");
    }
    let configs = if revision.configs.is_empty() {
        "no configs".to_owned()
    } else {
        let names: Vec<String> = revision.configs.iter().map(ToString::to_string).collect();
        names.join(", ")
    };
    let made = format!("{name} made for {}", installation(view));
    [made, release, configs].join(" · ")
}

/// "port app.http: 127.0.0.1:3456 → 127.0.0.1:3457".
pub(super) fn difference(difference: &SettingDifference) -> String {
    let value = |setting: &Option<Setting>| {
        setting
            .as_ref()
            .map_or_else(|| "-".to_owned(), Setting::value)
    };
    format!(
        "{}: {} → {}",
        difference.key,
        value(&difference.before),
        value(&difference.after)
    )
}

fn joined_or(values: &[String], none: &str) -> String {
    if values.is_empty() {
        none.to_owned()
    } else {
        values.join(", ")
    }
}

/// What a Plan changes about the networks of the Store.
fn network_lines(plan: &PlanView) -> Vec<String> {
    let changes = plan.network_changes.iter().map(|change| {
        let (service, network) = (&change.service, &change.network);
        match &change.kind {
            NetworkChangeKind::Joins { aliases } => {
                format!(
                    "{service} joins {}{}",
                    member(network, aliases),
                    next_to(plan.neighbours.get(network).map_or(&[], Vec::as_slice))
                )
            }
            NetworkChangeKind::Leaves { aliases } if aliases.is_empty() => {
                format!("{service} leaves {network}")
            }
            NetworkChangeKind::Leaves { aliases } => {
                format!("{service} leaves {network} ({})", listed(aliases))
            }
            NetworkChangeKind::Renamed { from, to } => format!(
                "{service} on {network} is {} instead of {}",
                named(to),
                named(from)
            ),
        }
    });
    changes.collect()
}

/// "edge as shop, cart", or "edge" for a member without a name.
pub(super) fn member(network: &NetworkName, aliases: &BTreeSet<LogicalName>) -> String {
    if aliases.is_empty() {
        network.to_string()
    } else {
        format!("{network} as {}", listed(aliases))
    }
}

fn named(aliases: &BTreeSet<LogicalName>) -> String {
    if aliases.is_empty() {
        "without a name".to_owned()
    } else {
        listed(aliases)
    }
}

pub(super) fn listed(names: impl IntoIterator<Item = impl ToString>) -> String {
    let names: Vec<String> = names.into_iter().map(|name| name.to_string()).collect();
    names.join(", ")
}

/// Who a service that joins a network meets there: all reach every port of
/// each other.
fn next_to(members: &[NetworkMember]) -> String {
    if members.is_empty() {
        return String::new();
    }
    let who = members.iter().map(|member| {
        format!(
            "{} of {}/{}",
            member.service, member.project, member.installation_name
        )
    });
    format!(" (with {})", listed(who))
}

/// "publishes 127.0.0.1:8080, 0.0.0.0:9090 (open to other hosts)"; `None`
/// without a published port.
fn publishes(ports: &[PublishedPort]) -> Option<String> {
    let bindings: Vec<String> = ports
        .iter()
        .map(|port| {
            let open = if port.binding.is_local() {
                ""
            } else {
                " (open to other hosts)"
            };
            format!("{}{open}", port.binding)
        })
        .collect();
    (!bindings.is_empty()).then(|| format!("publishes {}", bindings.join(", ")))
}

/// The version that waited and was removed for this one.
pub(crate) fn displaced(plan: &PlanView) -> Option<String> {
    let waited = plan.displaced.as_ref()?;
    let name = waited.revision.map_or_else(
        || release_name(waited.release.sequence, &waited.release.version),
        |number| format!("Revision {number}"),
    );
    Some(format!("removed {name}, which never started"))
}

fn prepared(view: &OperationView, plan: &PlanView, style: &Style<'_>) -> String {
    let mut parts = vec![
        format!(
            "Plan {} prepared for {}",
            style.id(plan.plan),
            installation(view)
        ),
        revision_name(plan.revision_number, plan.revision, style),
        release_name(plan.release_sequence, &plan.release_version),
        effects(&plan.effects, false, style.wide),
    ];
    parts.extend(publishes(&plan.published));
    parts.extend(network_lines(plan));
    if !plan.created.is_empty() {
        let names: Vec<String> = plan.created.iter().map(ToString::to_string).collect();
        parts.push(format!("created volumes {}", names.join(", ")));
    }
    parts.extend(displaced(plan));
    parts.join(" · ")
}

/// What the result says by itself: what a removal removed, because the object
/// is gone, and how a command ended.
fn told(view: &OperationView, result: &OperationResult, style: &Style<'_>) -> String {
    match result {
        OperationResult::ReleaseRemoved(release) => format!(
            "{} removed · {} freed",
            release_name(release.sequence, &release.version),
            count(release.images, "image")
        ),
        OperationResult::RevisionRemoved(revision) => format!(
            "Revision {} of {} removed · {}",
            revision
                .number
                .map_or_else(|| style.id(revision.revision), |number| number.to_string()),
            installation(view),
            release_name(revision.release_sequence, &revision.release_version)
        ),
        OperationResult::InstallationRemoved(removed) => format!(
            "Installation {} removed · {}, {}",
            removed.name,
            count(removed.revisions, "Revision"),
            count(removed.resources, "volume")
        ),
        OperationResult::NetworkRemoved(removed) => {
            format!("Network {} removed{}", removed.name, style.on_target())
        }
        OperationResult::Ran(ran) => {
            let version = match view.detail.as_deref() {
                Some(OperationDetail::Ran(about)) => format!(
                    ", {},",
                    release_name(about.release.sequence, &about.release.version)
                ),
                Some(_) | None => String::new(),
            };
            format!(
                "The command in {} of {}{version} {}",
                ran.service,
                installation(view),
                ran.end
            )
        }
        OperationResult::Release(_)
        | OperationResult::Network(_)
        | OperationResult::Installation(_)
        | OperationResult::Revision(_)
        | OperationResult::Configured(_)
        | OperationResult::Prepared(_)
        | OperationResult::Check(_)
        | OperationResult::Selection(_)
        | OperationResult::Promoted(_)
        | OperationResult::Done => format!(
            "{} {} succeeded",
            command_name(view.kind),
            style.id(view.operation)
        ),
    }
}

/// The Installation an operation acts on, by name when the server sent it.
fn installation(view: &OperationView) -> String {
    view.installation_name
        .as_ref()
        .map_or_else(|| "the Installation".to_owned(), ToString::to_string)
}
