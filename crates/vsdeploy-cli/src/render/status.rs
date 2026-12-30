//! `vsd status` of one Installation in `text` and `wide`
//! (docs/contracts/cli-output.md, "Status"): how it is, then only what there
//! is to know or to do.
use super::{
    Render, Style,
    advice::scope,
    details::{exit_sentence, runtime_table},
    operations::{count, release_name, revision_name},
    paint,
    state::{State, keeps_failing},
    symptoms::check_words,
    table::time,
    unfinished,
};
use crate::{commands::status::Status, error::Result};
use vsdeploy_domain::{
    ConfigName, LogicalName,
    installation::{Attention, RunIntent},
    status::{Health, RunState},
};
use vsdeploy_protocol::{RuntimeView, ServiceView, WaitingView};
use vsdeploy_workspace::{
    status::{CopyAnswer, CopySide, RevisionAnswer, ServerSide},
    target::InstallationOn,
};

/// A label and its lines.
type Rows = Vec<(String, Vec<String>)>;

fn row(label: impl Into<String>, line: impl Into<String>) -> (String, Vec<String>) {
    (label.into(), vec![line.into()])
}

/// How many of the last lines of a service that failed are quoted: enough for
/// the message, and `vsd logs` has the rest.
const QUOTED: usize = 3;

/// "Release 4 (1.3.0) · Revision #6"
fn version(revision: &RevisionAnswer, style: &Style<'_>) -> String {
    let label = &revision.label;
    let release = &label.release_label;
    format!(
        "{} · {}",
        release_name(release.sequence, &release.version),
        revision_name(label.number, revision.id, style)
    )
}

/// What is installed, and since when it runs or is stopped.
fn installed(server: &ServerSide, state: &State, style: &Style<'_>) -> Rows {
    let summary = &server.installation.summary;
    let Some(active) = &summary.active else {
        return Vec::new();
    };
    let mut line = format!(
        "{} · {}",
        release_name(active.release_sequence, &active.release_version),
        revision_name(active.revision_number, active.selection.revision(), style)
    );
    // The time is that of the last start that succeeded, so of another
    // version than one that is not ready.
    if let Some(since) = summary.since.filter(|_| !state.not_ready) {
        let word = match summary.run_intent {
            RunIntent::Started => "started",
            RunIntent::Stopped => "stopped",
        };
        line = format!("{line}, {word} {}", time(since, style));
    }
    vec![row("version", line)]
}

/// What is wrong with one service, and the end of what it printed when its
/// deploy failed.
fn trouble(name: &LogicalName, service: &ServiceView, attention: Option<&Attention>) -> Rows {
    let facts = &service.facts;
    let failing = keeps_failing(service) || service.state == RunState::Failed;
    let unhealthy = facts.health == Some(Health::Unhealthy);
    if !failing && !unhealthy {
        return Vec::new();
    }
    let symptom = attention
        .into_iter()
        .flat_map(Attention::symptoms)
        .find(|symptom| symptom.subject == *name);
    // The deploy recorded the check too: the backend may not tell it now.
    let check = facts
        .last_check
        .as_ref()
        .or(symptom.and_then(|symptom| symptom.check.as_ref()))
        .filter(|check| !check.passed());
    let mut said = Vec::new();
    said.extend(facts.last_exit.filter(|_| failing).map(exit_sentence));
    let restarts = facts.restarts.filter(|restarts| *restarts > 0);
    said.extend(restarts.map(|restarts| format!("restarted {}", count(restarts, "time"))));
    let mut lines: Vec<String> = Vec::new();
    if !said.is_empty() {
        lines.push(said.join(", "));
    }
    lines.extend(check.map(|check| format!("health check {}", check_words(check))));
    let printed = symptom.map_or(&[][..], |symptom| &symptom.output);
    lines.extend_from_slice(&printed[printed.len().saturating_sub(QUOTED)..]);
    if lines.is_empty() {
        return Vec::new();
    }
    vec![(name.to_string(), lines)]
}

fn services(server: &ServerSide) -> Rows {
    let attention = server.installation.summary.attention.as_ref();
    match &server.installation.runtime {
        Some(RuntimeView::Observed { services, .. }) => services
            .iter()
            .flat_map(|(name, service)| trouble(name, service, attention))
            .collect(),
        Some(RuntimeView::NothingActive | RuntimeView::Unavailable { .. }) | None => Vec::new(),
    }
}

/// The addresses its ports are open on.
fn addresses(server: &ServerSide) -> Rows {
    let Some(RuntimeView::Observed { services, .. }) = &server.installation.runtime else {
        return Vec::new();
    };
    let ports = services.values().flat_map(|service| &service.ports);
    let ports: Vec<String> = ports.map(|port| port.binding.to_string()).collect();
    if ports.is_empty() {
        return Vec::new();
    }
    vec![row("address", ports.join(", "))]
}

/// "Release 4 (1.3.0) · Revision #6, prepared 2 hours ago, its check passed".
pub(crate) fn prepared(waits: &WaitingView, style: &Style<'_>) -> String {
    let checked = match waits.checked {
        Some(true) => "its check passed",
        Some(false) => "its check failed",
        None => "not checked",
    };
    format!(
        "{} · {}, prepared {}, {checked}",
        release_name(waits.release_sequence, &waits.release_version),
        revision_name(waits.revision_number, waits.revision, style),
        time(waits.prepared_at, style)
    )
}

/// The prepared version; what was made and never prepared, where nothing is
/// installed; and a Release newer than any of them.
fn waiting(server: &ServerSide, style: &Style<'_>) -> Rows {
    let waits = server.installation.waiting.as_ref();
    let made = server
        .newest_revision
        .as_ref()
        .filter(|_| waits.is_none() && server.installation.summary.active.is_none());
    let release = server.newest_release.as_ref().filter(|release| {
        server.release_waits()
            && waits.is_none_or(|it| it.release != release.id)
            && made.is_none_or(|it| it.label.release != release.id)
    });
    let mut rows = Rows::new();
    rows.extend(waits.map(|it| row("prepared", prepared(it, style))));
    let mut left: Vec<String> = Vec::new();
    left.extend(made.map(|it| version(it, style)));
    left.extend(release.map(|it| release_name(it.label.sequence, &it.label.version)));
    if !left.is_empty() {
        rows.push(("not deployed".to_owned(), left));
    }
    rows
}

/// The Check that keeps the prepared Revision from being deployed.
fn failed_check(server: &ServerSide) -> Rows {
    let Some(check) = &server.installation.failed_check else {
        return Vec::new();
    };
    let Some(run) = check.runs.iter().find(|run| !run.passed()) else {
        return Vec::new();
    };
    let of = server.prepared.as_ref().map_or_else(String::new, |it| {
        format!(" of Revision {}", it.label.number)
    });
    let said = format!("\"{}\"{of} failed: {}", run.name, run.ended());
    vec![row("check", said)]
}

/// What to run now.
fn ways(server: &ServerSide, state: &State, on: Option<&InstallationOn>) -> Rows {
    let Some(on) = on.map(scope) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if state.not_ready && server.installation.fallback.is_some() {
        rows.push(row("go back", format!("vsd rollback {on}")));
    }
    if let Some(waits) = &server.installation.waiting {
        let older = waits.baseline.map_or("", |_| " --allow-downgrade");
        let restarts = unfinished::restarts(&waits.restart);
        let promote = format!("vsd promote {on}{older}{restarts}");
        if waits.checked == Some(true) {
            rows.push(row("switch to it", promote));
        } else {
            rows.push(row("check it", format!("vsd check {on}, then {promote}")));
        }
        if waits.unswitched {
            rows.push(row("drop it", format!("vsd prepare --drop {on}")));
        }
    }
    if state.to_start {
        rows.push(row("start it", format!("vsd start {on}")));
    }
    let summary = &server.installation.summary;
    let forgotten = matches!(
        &server.installation.runtime,
        Some(RuntimeView::Observed {
            autostart: false,
            ..
        })
    );
    if forgotten && summary.run_intent == RunIntent::Started && !state.to_start {
        let until = format!("nothing starts after a reboot until `vsd start {on}`");
        rows.push(row("reboot", until));
    }
    rows
}

/// The server's version, when it is not this client's.
fn server_version(server: &ServerSide, status: &Status, style: &Style<'_>) -> Rows {
    let own = env!("CARGO_PKG_VERSION");
    let theirs = &server.version;
    if theirs.as_str() == own {
        return if style.wide {
            vec![row("server", format!("vsd-server {theirs}"))]
        } else {
            Vec::new()
        };
    }
    let remote = status.target.remote();
    vec![row(
        "server",
        format!("vsd-server {theirs}, and this vsd is {own}: vsd server upgrade {remote}"),
    )]
}

/// The config files here, next to the installed ones.
fn present(copy: &CopyAnswer, (on, active): (Option<&InstallationOn>, bool)) -> Rows {
    let names = |files: &[ConfigName]| {
        let names: Vec<&str> = files.iter().map(ConfigName::as_str).collect();
        names.join(", ")
    };
    let Some(compared) = &copy.compared else {
        return vec![row("local files", names(&copy.files))];
    };
    let command = |command: &str| match on {
        Some(on) => format!("vsd config {command} {}", scope(on)),
        None => format!("vsd config {command}"),
    };
    let mut rows = Rows::new();
    if !compared.edited.is_empty() {
        let line = format!("{}, edited and not installed", names(&compared.edited));
        rows.push(row("local files", line));
        // The first version is a deploy: there is no code to keep yet.
        let send = match on {
            Some(on) if !active => format!("vsd deploy {}", scope(on)),
            Some(_) | None => command("apply"),
        };
        rows.push(row("send them", send));
    }
    if !compared.conflicts.is_empty() {
        let line = format!(
            "{}, edited here and changed on the server since",
            names(&compared.conflicts)
        );
        rows.push(row("local files", line));
        let pulls = compared.conflicts.iter();
        let pulls = pulls.map(|file| command(&format!("pull {file}")));
        rows.push(("take the server's".to_owned(), pulls.collect()));
    }
    if rows.is_empty() {
        rows.push(row("local files", "no edits"));
    }
    rows
}

fn copy_rows(status: &Status) -> Rows {
    let server = status.server.as_ref();
    let active = server.is_none_or(|it| it.installation.summary.active.is_some());
    let one = |text: String| vec![row("local files", text)];
    match &status.copy {
        None => one("not looked for: only the server knows which Installation this is".to_owned()),
        Some(CopySide::Absent) => one("none in this directory".to_owned()),
        Some(CopySide::Unusable { reason }) => one(format!("cannot be used: {reason}")),
        Some(CopySide::Present(copy)) => present(copy, (status.on.as_ref(), active)),
    }
}

/// The header, then each label with its lines under each other.
fn page(header: String, rows: &Rows) -> String {
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0);
    let mut lines = vec![header];
    for (label, said) in rows {
        for (index, line) in said.iter().enumerate() {
            let label = if index == 0 { label } else { "" };
            lines.push(format!("  {label:<width$}  {line}"));
        }
    }
    lines.join("\n")
}

impl Render for Status {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let (said, mut rows) = if let Some(server) = &self.server {
            let runtime = server.installation.runtime.as_ref();
            let state = State::of(
                &server.installation.summary,
                runtime.unwrap_or(&RuntimeView::NothingActive),
            );
            let mut rows = installed(server, &state, style);
            rows.extend(services(server));
            rows.extend(addresses(server));
            rows.extend(waiting(server, style));
            rows.extend(failed_check(server));
            rows.extend(ways(server, &state, self.on.as_ref()));
            rows.extend(server_version(server, self, style));
            (state.line(style.color), rows)
        } else {
            // The reason is the command's error, on standard error.
            let code = self.server_error.as_ref().map_or("unknown", |it| &it.code);
            let word = paint::warning("unknown", style.color);
            let said = format!("{word}: the server did not answer ({code})");
            (said, Rows::new())
        };
        if self.own {
            rows.extend(copy_rows(self));
        }
        let text = page(format!("{}  {said}", self.place), &rows);
        let server = self.server.as_ref().filter(|_| self.detailed);
        let runtime = server.and_then(|server| server.installation.runtime.as_ref());
        Ok(match runtime {
            Some(runtime) => format!("{text}\n\n{}", runtime_table(runtime, style)?),
            None => text,
        })
    }
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
