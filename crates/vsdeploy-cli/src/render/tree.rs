//! The tree of `vsd status` (docs/contracts/cli-output.md, "Status"): one
//! line for each Store, Project and Installation, with `--detailed` for each
//! service too. The columns line up over the whole tree.
use super::{
    Render, Style,
    details::{health_word, run_state},
    lists::observed,
    table::NONE,
};
use crate::{
    commands::tree::{ProjectBranch, StoreBranch, Tree},
    error::Result,
};
use vsdeploy_protocol::{InstallationEntry, RuntimeView, ServiceView};

/// A line: its place in the tree, then its columns.
struct Line {
    label: String,
    cells: Vec<String>,
}
impl Line {
    fn new(label: String, cells: Vec<String>) -> Self {
        Self { label, cells }
    }
}

/// The marks before an entry and before what lies under it.
fn marks(last: bool) -> (&'static str, &'static str) {
    if last {
        ("└─ ", "   ")
    } else {
        ("├─ ", "│  ")
    }
}

/// Each entry with whether it is the last one.
fn with_last<T>(entries: &[T]) -> impl Iterator<Item = (&T, bool)> {
    let count = entries.len();
    entries
        .iter()
        .enumerate()
        .map(move |(index, entry)| (entry, index + 1 == count))
}

fn store(store: &StoreBranch, detailed: bool, style: &Style<'_>, lines: &mut Vec<Line>) {
    let label = store
        .target
        .as_ref()
        .map_or_else(|| store.remote.clone(), ToString::to_string);
    let Some(projects) = &store.projects else {
        let reason = store.reason.clone().unwrap_or_default();
        lines.push(Line::new(label, vec![reason]));
        return;
    };
    let empty = projects.is_empty().then(|| "no Project".to_owned());
    lines.push(Line::new(label, empty.into_iter().collect()));
    for (project, last) in with_last(projects) {
        let twins = projects.iter().filter(|it| it.name == project.name).count() > 1;
        let (mark, under) = marks(last);
        let name = if twins || style.wide {
            format!("{} ({})", project.name, style.id(project.id))
        } else {
            project.name.to_string()
        };
        let empty = project.installations.is_empty();
        let empty = empty.then(|| "no Installation".to_owned());
        lines.push(Line::new(
            format!("{mark}{name}"),
            empty.into_iter().collect(),
        ));
        installations(project, under, detailed, style, lines);
    }
}

fn installations(
    project: &ProjectBranch,
    before: &str,
    detailed: bool,
    style: &Style<'_>,
    lines: &mut Vec<Line>,
) {
    for (entry, last) in with_last(&project.installations) {
        let (mark, under) = marks(last);
        let services = services(entry);
        lines.push(Line::new(
            format!("{before}{mark}{}", entry.summary.name),
            installation(entry, detailed, style),
        ));
        if detailed {
            for ((name, view), last) in with_last(&services) {
                let (mark, _) = marks(last);
                lines.push(Line::new(
                    format!("{before}{under}{mark}{name}"),
                    service(view),
                ));
            }
        }
    }
}

type Named<'a> = (&'a vsdeploy_domain::LogicalName, &'a ServiceView);

fn services(entry: &InstallationEntry) -> Vec<Named<'_>> {
    match &entry.runtime {
        RuntimeView::Observed { services, .. } => services.iter().collect(),
        RuntimeView::NothingActive | RuntimeView::Unavailable { .. } => Vec::new(),
    }
}

/// STATE, Release, ports; with the services shown they have the ports.
fn installation(entry: &InstallationEntry, detailed: bool, style: &Style<'_>) -> Vec<String> {
    let summary = &entry.summary;
    let release = summary.active.as_ref().map_or_else(
        || NONE.to_owned(),
        |active| {
            let sequence = active.release_sequence;
            format!("{sequence} ({})", active.release_version)
        },
    );
    let ports = if detailed {
        String::new()
    } else {
        let services = services(entry);
        let ports = services.iter().flat_map(|(_, view)| &view.ports);
        let ports: Vec<String> = ports.map(|port| port.binding.to_string()).collect();
        ports.join(", ")
    };
    let mut cells = vec![observed(&entry.runtime), release, ports];
    if style.wide {
        cells.push(style.id(summary.id));
    }
    if summary.attention.is_some() {
        cells.push("needs attention".to_owned());
    }
    cells
}

fn service(view: &ServiceView) -> Vec<String> {
    let health = view.facts.health.map_or(NONE, health_word);
    let ports = view.ports.iter();
    let ports: Vec<String> = ports
        .map(|port| format!("{}->{}", port.binding, port.port))
        .collect();
    vec![
        run_state(view.state).to_owned(),
        health.to_owned(),
        ports.join(", "),
    ]
}

/// The lines with their columns under each other. A line of one cell is a
/// sentence: it takes the place it needs and widens no column.
fn aligned(lines: &[Line]) -> String {
    let width = |text: &String| text.chars().count();
    let labels = lines
        .iter()
        .filter(|line| !line.cells.is_empty())
        .map(|line| width(&line.label));
    let label = labels.max().unwrap_or(0);
    let mut columns: Vec<usize> = Vec::new();
    for line in lines.iter().filter(|line| line.cells.len() > 1) {
        for (index, cell) in line.cells.iter().enumerate() {
            if index == columns.len() {
                columns.push(0);
            }
            columns[index] = columns[index].max(width(cell));
        }
    }
    let text = lines.iter().map(|line| {
        let mut text = format!("{:<label$}", line.label);
        for (index, cell) in line.cells.iter().enumerate() {
            let column = columns.get(index).copied().unwrap_or(0);
            let padding = column.saturating_sub(width(cell));
            text.push_str("  ");
            text.push_str(cell);
            text.extend(std::iter::repeat_n(' ', padding));
        }
        text.trim_end().to_owned()
    });
    text.collect::<Vec<_>>().join("\n")
}

impl Render for Tree {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let mut lines = Vec::new();
        for branch in &self.stores {
            store(branch, self.detailed, style, &mut lines);
        }
        Ok(aligned(&lines))
    }
}

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;
