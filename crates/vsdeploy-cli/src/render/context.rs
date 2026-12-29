//! The context journal and `vsd version` in `text` and `wide`
//! (docs/contracts/cli-output.md, "Context").
use super::{
    Style,
    details::fields,
    operations::release_name,
    table::{Column, NONE, table, text, wide},
};
use crate::{
    commands::{
        context::{ContextList, ContextView},
        setup::Version,
    },
    error::Result,
    scope::{INSTALLATION_VARIABLE, Origin, TARGET_VARIABLE},
};
use vsdeploy_protocol::ServerBuild;
use vsdeploy_setup::Doctor;
use vsdeploy_workspace::workdir::context::Entry;

fn or_none<T>(value: Option<&T>, show: impl FnOnce(&T) -> String) -> String {
    value.map_or_else(|| NONE.to_owned(), show)
}

/// The current context, then what the environment sets before it.
pub(super) fn current(view: &ContextView, style: &Style<'_>) -> String {
    let mut lines = vec![match &view.context {
        Some(entry) => entry_card(entry, style),
        None => "No context yet: choose one with `vsd context use REMOTE/STORE`".to_owned(),
    }];
    for (variable, value) in [
        (TARGET_VARIABLE, &view.variables.target),
        (INSTALLATION_VARIABLE, &view.variables.installation),
    ] {
        if let Some(value) = value {
            lines.push(format!("{variable}={value} is read before the context"));
        }
    }
    lines.join("\n")
}

fn entry_card(entry: &Entry, style: &Style<'_>) -> String {
    let rows = [
        (
            "installation",
            or_none(entry.installation.as_ref(), |at| {
                if style.wide {
                    format!("{}  {}", at.name, at.id)
                } else {
                    at.name.to_string()
                }
            }),
        ),
        (
            "release",
            or_none(entry.release.as_ref(), |at| {
                release_name(at.number, &at.version)
            }),
        ),
        (
            "revision",
            or_none(entry.revision.as_ref(), |at| {
                format!("Revision {}", at.number)
            }),
        ),
        (
            "operation",
            or_none(entry.operation.as_ref(), |operation| style.id(operation)),
        ),
    ];
    fields(
        format!("Context @{}  {}", entry.serial, entry.target),
        &rows,
    )
}

pub(super) const ENTRIES: &[Column<Entry>] = &[
    text("@", |row, _| row.serial.to_string()),
    text("TARGET", |row, _| row.target.to_string()),
    text("INSTALLATION", |row, _| {
        or_none(row.installation.as_ref(), |at| at.name.to_string())
    }),
    text("RELEASE", |row, _| {
        or_none(row.release.as_ref(), |at| {
            format!("{} ({})", at.number, at.version)
        })
    }),
    text("REVISION", |row, _| {
        or_none(row.revision.as_ref(), |at| at.number.to_string())
    }),
    text("OPERATION", |row, style| {
        or_none(row.operation.as_ref(), |operation| style.id(operation))
    }),
    wide("STORE", |row, _| row.store.to_string()),
    wide("INSTALLATION ID", |row, _| {
        or_none(row.installation.as_ref(), |at| at.id.to_string())
    }),
    wide("RELEASE ID", |row, _| {
        or_none(row.release.as_ref(), |at| at.id.to_string())
    }),
    wide("REVISION ID", |row, _| {
        or_none(row.revision.as_ref(), |at| at.id.to_string())
    }),
];

/// The journal, newest first: the first row is the current context.
pub(super) fn entries(list: &ContextList, style: &Style<'_>) -> Result<String> {
    if list.entries.is_empty() {
        return Ok("No context yet: choose one with `vsd context use REMOTE/STORE`".to_owned());
    }
    table(&list.entries, ENTRIES, style)
}

/// `vsd doctor`: a header with the Target and both versions, then one
/// line per fact: `ok` or `problem`, its name, what was found.
pub(crate) fn doctor(view: &Doctor) -> String {
    let server = view
        .server()
        .map_or_else(|| "no answer".to_owned(), |build| build.to_string());
    let mut lines = vec![format!(
        "Doctor of {} · vsd {} · vsd-server {server}",
        view.target,
        view.client()
    )];
    let width = view
        .findings
        .iter()
        .map(|finding| finding.fact.name().len())
        .max()
        .unwrap_or_default();
    for finding in &view.findings {
        let state = if finding.ok { "ok" } else { "problem" };
        lines.push(format!(
            "  {state:<8} {:<width$}  {}",
            finding.fact.name(),
            finding.detail
        ));
    }
    lines.join("\n")
}

/// The client's version and, when the command has a Target, its server's,
/// with how to make them equal when they differ.
pub(crate) fn version(view: &Version) -> String {
    let client = ServerBuild {
        version: view.client.to_owned(),
        protocol: Some(view.client_protocol),
    };
    let mut lines = vec![format!("vsd {client}")];
    if let Some(server) = &view.server {
        let from = match server.origin {
            Origin::Written | Origin::Default | Origin::Only | Origin::Found => String::new(),
            Origin::Variable(variable) => format!(" ({variable})"),
            Origin::Entry(_) => " (context)".to_owned(),
        };
        let build = ServerBuild {
            version: server.version.clone(),
            protocol: server.protocol,
        };
        lines.push(format!("vsd-server {build} on {}{from}", server.target));
        if build != client {
            lines.push(format!(
                "The versions differ: {}",
                vsdeploy_setup::align(&build, &client, server.target.remote())
            ));
        }
    }
    lines.join("\n")
}
