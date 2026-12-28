//! Lists in `text` and `wide`: a table, newest first
//! (docs/contracts/cli-output.md, "Lists").
use super::{
    Style,
    operations::{command_name, release_name},
    table::{Column, NONE, table, text, time, took, wide},
};
use crate::error::Result;
use vsdeploy_domain::{
    exec::{Exec, ExecEnd},
    installation::{Lifecycle, RunIntent},
    operation::{AccessClass, OperationState},
    release::SourceProvenance,
};
use vsdeploy_protocol::{
    ExecPage, InstallationEntry, InstallationPage, InstallationSummary, NetworkPage,
    NetworkSummary, ReleasePage, ReleaseSummary, ReleaseUseKind, RevisionEntry, RevisionPage,
    RuntimeView,
};
use vsdeploy_workspace::{
    history::{HistoryEntry, OperationHistory},
    operations::{failed_command, negative_check},
    ticket::{Ticket, TicketState},
};

fn joined<T: ToString>(items: &[T]) -> String {
    if items.is_empty() {
        return NONE.to_owned();
    }
    let names: Vec<String> = items.iter().map(ToString::to_string).collect();
    names.join(", ")
}

const RELEASES: &[Column<ReleaseSummary>] = &[
    text("SEQ", |row, _| row.sequence.to_string()),
    text("RELEASE", |row, style| style.id(row.id)),
    text("VERSION", |row, _| row.version.to_string()),
    text("SOURCE", |row, style| match &row.source {
        SourceProvenance::Directory => "directory".to_owned(),
        SourceProvenance::Git { commit } if style.wide => format!("git {commit}"),
        SourceProvenance::Git { commit } => {
            let mut short = commit.to_string();
            short.truncate(12);
            format!("git {short}")
        }
    }),
    text("PUBLISHED", |row, style| time(row.created_at, style)),
    text("IN USE", |row, _| {
        let uses: Vec<String> = row
            .used_by
            .iter()
            .map(|used| match used.how {
                ReleaseUseKind::Active => format!("{} (active)", used.name),
                ReleaseUseKind::Prepared => format!("{} (prepared)", used.name),
                ReleaseUseKind::Revision => format!("{} (revision)", used.name),
            })
            .collect();
        joined(&uses)
    }),
    wide("PACKAGE", |row, _| row.package.to_string()),
    wide("CREATED BY", |row, style| style.id(row.created_by)),
    wide("ARTIFACTS", |row, _| joined(&row.artifacts)),
];

pub(super) fn releases(page: &ReleasePage, style: &Style<'_>) -> Result<String> {
    table(&page.releases, RELEASES, style)
}

/// What runs, as the backend observed it when the server answered: never
/// the last requested intent (D30).
pub(super) fn observed(runtime: &RuntimeView) -> String {
    runtime.condition().to_string()
}

/// What the last start, stop or Promote asked for.
pub(super) fn wanted(summary: &InstallationSummary) -> &'static str {
    match (&summary.lifecycle, summary.run_intent) {
        (Lifecycle::Deleting { .. }, _) => "removal",
        (Lifecycle::Removed { .. }, _) => "removed",
        (Lifecycle::Active, _) if summary.active.is_none() => "-",
        (Lifecycle::Active, RunIntent::Started) => "started",
        (Lifecycle::Active, RunIntent::Stopped) => "stopped",
    }
}

const INSTALLATIONS: &[Column<InstallationEntry>] = &[
    text("NAME", |row, _| row.summary.name.to_string()),
    text("ACTIVE", |row, _| {
        row.summary.active.as_ref().map_or_else(
            || NONE.to_owned(),
            |active| {
                format!(
                    "Revision {} · {}",
                    active.revision_number,
                    release_name(active.release_sequence, &active.release_version)
                )
            },
        )
    }),
    text("STATE", |row, _| observed(&row.runtime)),
    text("WANTED", |row, _| wanted(&row.summary).to_owned()),
    text("SINCE", |row, style| {
        row.summary
            .since
            .map_or_else(|| NONE.to_owned(), |since| time(since, style))
    }),
    text("ATTENTION", |row, style| {
        row.summary.attention.as_ref().map_or_else(
            || NONE.to_owned(),
            |attention| {
                if style.wide {
                    attention.reason().to_string()
                } else if attention.not_ready() {
                    "not ready, see show".to_owned()
                } else {
                    "yes, see show".to_owned()
                }
            },
        )
    }),
    wide("ID", |row, style| style.id(row.summary.id)),
    wide("CREATED", |row, style| {
        row.summary
            .created_at
            .map_or_else(|| NONE.to_owned(), |at| time(at, style))
    }),
    wide("PREPARED", |row, style| {
        row.summary
            .prepared
            .map_or_else(|| NONE.to_owned(), |selection| style.id(selection.plan()))
    }),
    wide("BASELINE", |row, _| {
        row.summary
            .baseline
            .map_or_else(|| NONE.to_owned(), |sequence| sequence.to_string())
    }),
];

pub(super) fn installations(page: &InstallationPage, style: &Style<'_>) -> Result<String> {
    table(&page.installations, INSTALLATIONS, style)
}

const NETWORKS: &[Column<NetworkSummary>] = &[
    text("NAME", |row, _| row.name.to_string()),
    text("STATE", |row, _| lifecycle(&row.lifecycle).to_owned()),
    text("CREATED", |row, style| {
        row.created_at
            .map_or_else(|| NONE.to_owned(), |at| time(at, style))
    }),
    wide("ID", |row, style| style.id(row.id)),
];

pub(super) fn networks(page: &NetworkPage, style: &Style<'_>) -> Result<String> {
    table(&page.networks, NETWORKS, style)
}

const EXECS: &[Column<Exec>] = &[
    text("STARTED", |row, style| time(row.started_at, style)),
    text("SERVICE", |row, _| row.service.to_string()),
    text("LOGIN", |row, _| row.caller.login().to_owned()),
    text("FROM", |row, _| {
        row.caller.client().unwrap_or(NONE).to_owned()
    }),
    text("ENDED", |row, _| {
        row.ended.map_or_else(
            || "runs".to_owned(),
            |ended| match ended.how {
                ExecEnd::Exited(code) => format!("exit {code}"),
                ExecEnd::ServiceStopped => "with the service".to_owned(),
                ExecEnd::ClientGone => "connection lost".to_owned(),
                ExecEnd::ServerGone => "server ended".to_owned(),
                ExecEnd::Failed => "failed".to_owned(),
            },
        )
    }),
    text("TOOK", |row, _| {
        took(row.started_at, row.ended.map(|ended| ended.at))
    }),
    wide("TERMINAL", |row, _| {
        if row.terminal { "yes" } else { "no" }.to_owned()
    }),
    wide("ID", |row, style| style.id(row.id)),
];

pub(super) fn execs(page: &ExecPage, style: &Style<'_>) -> Result<String> {
    if page.execs.is_empty() {
        return Ok("no command was run in a service of this Installation".to_owned());
    }
    table(&page.execs, EXECS, style)
}

/// Whether an object exists, in one word.
pub(super) fn lifecycle(lifecycle: &Lifecycle) -> &'static str {
    match lifecycle {
        Lifecycle::Active => "active",
        Lifecycle::Deleting { .. } => "being removed",
        Lifecycle::Removed { .. } => "removed",
    }
}

/// What a Revision changed against the one that was newest when it was
/// pushed: what a person compares when choosing where to roll back. A copy
/// (a rollback) names the Revision it repeats instead.
fn changes(row: &RevisionEntry) -> String {
    if let Some(source) = row.revision.copied_from {
        return format!("copy of {}", source.number);
    }
    let Some(changes) = &row.changes else {
        return if row.revision.derived_from.is_none() {
            "first".to_owned()
        } else {
            NONE.to_owned()
        };
    };
    let mut parts = Vec::new();
    for (verb, names) in [
        ("added", &changes.added),
        ("changed", &changes.changed),
        ("removed", &changes.removed),
    ] {
        if !names.is_empty() {
            parts.push(format!("{verb} {}", joined(names)));
        }
    }
    if changes.release_changed {
        parts.push("another Release".to_owned());
    }
    parts.extend(changes.settings.iter().map(super::operations::difference));
    if parts.is_empty() {
        "nothing".to_owned()
    } else {
        parts.join("; ")
    }
}

const REVISIONS: &[Column<RevisionEntry>] = &[
    text("#", |row, _| row.revision.number.to_string()),
    text("REVISION", |row, style| style.id(row.revision.id)),
    text("RELEASE", |row, _| {
        release_name(row.release_sequence, &row.release_version)
    }),
    text("CREATED", |row, style| time(row.revision.created_at, style)),
    text("CHANGES", |row, _| changes(row)),
    text("STATUS", |row, _| {
        let marks: Vec<&str> = [
            (row.active, "active"),
            (row.prepared, "prepared"),
            (row.latest, "latest"),
            (row.has_run, "ran before"),
        ]
        .into_iter()
        .filter_map(|(set, mark)| set.then_some(mark))
        .collect();
        joined(&marks)
    }),
    wide("CONFIGS", |row, _| joined(&row.revision.configs)),
    wide("PORTS", |row, _| {
        let ports: Vec<String> = row
            .revision
            .settings
            .ports()
            .iter()
            .flat_map(|(service, ports)| {
                ports.iter().map(move |(port, binding)| {
                    format!("{service}.{port}={}:{}", binding.address(), binding.port())
                })
            })
            .collect();
        joined(&ports)
    }),
    wide("NETWORKS", |row, _| {
        joined(&super::details::connections(&row.revision.settings))
    }),
    wide("BASE", |row, style| {
        row.revision
            .derived_from
            .map_or_else(|| NONE.to_owned(), |base| style.id(base))
    }),
    wide("CREATED BY", |row, style| style.id(row.revision.created_by)),
];

pub(super) fn revisions(page: &RevisionPage, style: &Style<'_>) -> Result<String> {
    table(&page.revisions, REVISIONS, style)
}

/// An operation's state in one or two words.
pub(super) fn state(state: &OperationState) -> String {
    match state {
        OperationState::Accepted => "accepted".to_owned(),
        OperationState::Running { phase } => phase.to_string(),
        OperationState::Succeeded { .. } if negative_check(state) => "check failed".to_owned(),
        OperationState::Succeeded { .. } if failed_command(state).is_some() => {
            "command failed".to_owned()
        }
        OperationState::Succeeded { .. } => "succeeded".to_owned(),
        OperationState::Failed { .. } => "failed".to_owned(),
        OperationState::Interrupted { .. } => "interrupted".to_owned(),
        OperationState::Unknown { .. } => "unknown".to_owned(),
    }
}

const OPERATIONS: &[Column<HistoryEntry>] = &[
    text("OPERATION", |row, style| style.id(row.operation.operation)),
    text("KIND", |row, _| command_name(row.operation.kind).to_owned()),
    text("INSTALLATION", |row, _| {
        row.operation
            .installation_name
            .as_ref()
            .map_or_else(|| NONE.to_owned(), ToString::to_string)
    }),
    text("STATE", |row, _| state(&row.operation.state)),
    text("STARTED", |row, style| {
        time(row.operation.accepted_at, style)
    }),
    text("TOOK", |row, _| {
        took(row.operation.accepted_at, row.operation.finished_at)
    }),
    text("SENT FROM", |row, _| {
        if row.sent_here { "here" } else { "elsewhere" }.to_owned()
    }),
    wide("ERROR", |row, _| match &row.operation.state {
        OperationState::Failed { error, .. } => error.to_string(),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => NONE.to_owned(),
    }),
    wide("ACCESS", |row, _| access(row.operation.access).to_owned()),
    wide("SERVER VERSION", |row, _| {
        row.operation.server_version.to_string()
    }),
];

fn access(access: AccessClass) -> &'static str {
    match access {
        AccessClass::Read => "read",
        AccessClass::PrivateRead => "private read",
        AccessClass::Mutation => "mutation",
        AccessClass::Destructive => "destructive",
    }
}

/// A ticket the server has no record of.
const UNCONFIRMED: &[Column<Ticket>] = &[
    text("OPERATION", |row, style| style.id(row.operation)),
    text("KIND", |row, _| command_name(row.kind).to_owned()),
    text("TICKET", |row, _| match &row.state {
        TicketState::Pending | TicketState::Accepted => "not received".to_owned(),
        TicketState::Refused { .. } => "refused".to_owned(),
    }),
    text("CREATED", |row, style| time(row.created_at, style)),
    text("ATTEMPTS", |row, _| row.attempts.to_string()),
];

/// The server's operations, then apart the tickets of this machine it has
/// no record of, so what is only local is never mistaken for what happened.
pub(super) fn history(history: &OperationHistory, style: &Style<'_>) -> Result<String> {
    let mut text = if history.operations.is_empty() {
        "No operations on the server yet.".to_owned()
    } else {
        table(&history.operations, OPERATIONS, style)?
    };
    if !history.unconfirmed.is_empty() {
        let plain = style.without_columns();
        text.push_str("\n\nOnly on this machine: tickets the server has no record of.\n");
        text.push_str("`vsd operation show ID` asks again; a refused one was never recorded.\n");
        text.push_str(&table(&history.unconfirmed, UNCONFIRMED, &plain)?);
    }
    Ok(text)
}

const TICKETS: &[Column<Ticket>] = &[
    text("OPERATION", |row, style| style.id(row.operation)),
    text("KIND", |row, _| command_name(row.kind).to_owned()),
    text("TARGET", |row, _| row.target.to_string()),
    text("STATE", |row, _| match &row.state {
        TicketState::Pending => "pending".to_owned(),
        TicketState::Accepted => "accepted".to_owned(),
        TicketState::Refused { .. } => "refused".to_owned(),
    }),
    text("CREATED", |row, style| time(row.created_at, style)),
    wide("ATTEMPTS", |row, _| row.attempts.to_string()),
    wide("STORE", |row, _| row.store.to_string()),
];

/// This machine's tickets.
pub(super) fn tickets(tickets: &[Ticket], style: &Style<'_>) -> Result<String> {
    table(tickets, TICKETS, style)
}
