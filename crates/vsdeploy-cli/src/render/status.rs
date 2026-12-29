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
};
use crate::{commands::status::Status, error::Result};
use vsdeploy_domain::{
    LogicalName,
    installation::{Attention, RunIntent},
    status::{Health, RunState},
};
use vsdeploy_protocol::{RuntimeView, ServiceView};
use vsdeploy_workspace::{
    status::{CopyAnswer, CopySide, RevisionAnswer, ServerSide, Unpushed},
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

/// What waits for a deploy: the newest Revision, and a Release newer than
/// that Revision's.
fn waiting(server: &ServerSide, style: &Style<'_>) -> Rows {
    let revision = server
        .newest_revision
        .as_ref()
        .filter(|_| server.revision_waits());
    let release = server.newest_release.as_ref().filter(|release| {
        server.release_waits() && revision.is_none_or(|it| it.label.release != release.id)
    });
    let mut waits: Vec<String> = Vec::new();
    waits.extend(revision.map(|it| version(it, style)));
    waits.extend(release.map(|it| release_name(it.label.sequence, &it.label.version)));
    if waits.is_empty() {
        Vec::new()
    } else {
        vec![("not deployed".to_owned(), waits)]
    }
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

fn unpushed(changes: &Unpushed) -> String {
    let files = changes.files.iter().map(ToString::to_string);
    let release = changes.release.then(|| "the Release".to_owned());
    let parts: Vec<String> = files.chain(release).collect();
    if parts.is_empty() {
        "nothing to push".to_owned()
    } else {
        format!("{} not pushed", parts.join(", "))
    }
}

fn present(copy: &CopyAnswer, on: Option<&InstallationOn>, style: &Style<'_>) -> Rows {
    let mut line = unpushed(&copy.unpushed);
    if style.wide || on.is_none() {
        let release = copy.release_label.as_ref().map_or_else(
            || format!("Release {}", style.id(copy.release)),
            |label| release_name(label.sequence, &label.version),
        );
        let base = copy.base.map_or_else(
            || "based on no Revision".to_owned(),
            |number| format!("based on Revision {number}"),
        );
        line = format!("{line} · {base}, for {release}");
    }
    let mut rows = vec![row("local files", line)];
    let waits = !copy.unpushed.files.is_empty() || copy.unpushed.release;
    if copy.outdated == Some(true) {
        rows.push(row(
            "outdated",
            "the server has a newer Revision with other files or another Release, so `vsd config push` is refused; see `vsd revision list`",
        ));
    } else if let (true, Some(on)) = (waits, on) {
        rows.push(row("push them", format!("vsd config push {}", scope(on))));
    }
    rows.extend(copy.awaits.iter().map(|operation| {
        let id = style.id(operation);
        row(
            "still running",
            format!("operation {id}, sent from here, will change the local files"),
        )
    }));
    rows
}

fn copy_rows(status: &Status, style: &Style<'_>) -> Rows {
    let one = |text: String| vec![row("local files", text)];
    match &status.copy {
        None => one("not looked for: only the server knows which Installation this is".to_owned()),
        Some(CopySide::Absent) => one("none in this directory".to_owned()),
        Some(CopySide::Unusable { reason }) => one(format!("cannot be used: {reason}")),
        Some(CopySide::Present(copy)) => present(copy, status.on.as_ref(), style),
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
            rows.extend(copy_rows(self, style));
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
