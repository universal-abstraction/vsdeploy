//! The tree of `vsd status` (docs/contracts/cli-output.md, "Status"): one
//! line for each part of an address, from the server down to `--depth`. The
//! last level sums up what is under it. A server, a Store and a Project have
//! a sentence; the columns of the Installations and services line up over the
//! whole tree.
use super::{
    Render, Style,
    details::{health_word, run_state},
    remote::access,
    state::{Mood, NOT_READY, State},
    table::NONE,
};
use crate::{
    commands::tree::{Depth, ProjectBranch, ServerBranch, StoreBranch, Tree},
    error::Result,
};
use vsdeploy_protocol::{
    Condition, InstallationEntry, PUBLISH_MIN_FREE_BYTES, RuntimeView, ServiceView,
};

/// A line: its place in the tree, then what is said of it.
struct Line {
    label: String,
    said: Said,
}
enum Said {
    /// One sentence, after a label as wide as those next to it.
    Sentence { width: usize, text: String },
    /// Columns of the whole tree.
    Cells(Vec<Cell>),
}

/// A column's text, and the state whose color it has.
struct Cell {
    text: String,
    state: Option<State>,
}
impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self { text, state: None }
    }
}
impl Cell {
    fn of(state: &State) -> Self {
        Self {
            text: state.word.clone(),
            state: Some(state.clone()),
        }
    }

    /// As wide as its column; color takes no room.
    fn shown(&self, column: usize, color: bool) -> String {
        let room = " ".repeat(column.saturating_sub(chars(&self.text)));
        let text = match &self.state {
            Some(state) => state.painted(color),
            None => self.text.clone(),
        };
        format!("  {text}{room}")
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

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The widest name of one level.
fn widest<'a>(names: impl IntoIterator<Item = &'a str>) -> usize {
    names.into_iter().map(chars).max().unwrap_or(0)
}

/// What a sentence is put together from.
fn sentence(parts: impl IntoIterator<Item = String>) -> String {
    let parts: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}

struct Drawing<'a> {
    depth: Depth,
    style: &'a Style<'a>,
    lines: Vec<Line>,
}

impl Drawing<'_> {
    fn say(&mut self, (before, name): (&str, &str), width: usize, text: String) {
        self.lines.push(Line {
            label: format!("{before}{name}"),
            said: Said::Sentence {
                width: chars(before) + width,
                text,
            },
        });
    }

    fn server(&mut self, server: &ServerBranch, width: usize) {
        let mut parts = Vec::new();
        if let Some(connection) = &server.connection {
            parts.push(format!(
                "{} {}",
                connection.transport, connection.destination
            ));
            if self.style.wide {
                parts.push(access(&connection.access));
            }
        }
        // A reason that is about the version names it.
        if let (Some(version), None) = (&server.version, &server.reason) {
            parts.push(format!("vsd-server {version}"));
        }
        parts.extend(server.reason.clone());
        let stores = server.stores.as_deref().unwrap_or_default();
        if stores.is_empty() && server.stores.is_some() {
            parts.push("no Store in the profile".to_owned());
        } else if self.depth == Depth::Server && server.reason.is_none() {
            parts.extend(under(stores));
        }
        self.say(("", &server.remote), width, sentence(parts));
        if self.depth >= Depth::Store {
            let width = widest(stores.iter().map(|it| it.target.store().as_str()));
            for (store, last) in with_last(stores) {
                self.store(store, marks(last), width);
            }
        }
    }

    fn store(&mut self, store: &StoreBranch, (mark, under): (&str, &str), width: usize) {
        let mut parts = Vec::new();
        if let Some(backend) = &store.backend {
            let version = backend.version.as_ref();
            let version = version.map_or_else(String::new, |version| format!(" {version}"));
            parts.push(format!("{}{version}", backend.kind));
        }
        parts.extend(store.free_bytes.map(free));
        if store.protected {
            parts.push("protected".to_owned());
        }
        if self.style.wide {
            parts.push(self.style.id(store.id));
        }
        parts.extend(store.reason.clone());
        let projects = store.projects.as_deref().unwrap_or_default();
        if store.projects.is_some() {
            if projects.is_empty() {
                parts.push("no Project".to_owned());
            } else if self.depth == Depth::Store {
                parts.push(summary(projects));
            }
        }
        let name = store.target.store().as_str();
        self.say((mark, name), width, sentence(parts));
        if self.depth >= Depth::Project {
            self.projects(projects, under);
        }
    }

    fn projects(&mut self, projects: &[ProjectBranch], before: &str) {
        let names: Vec<String> = projects
            .iter()
            .map(|project| {
                let twins = projects.iter().filter(|it| it.name == project.name);
                if self.style.wide || twins.count() > 1 {
                    format!("{} ({})", project.name, self.style.id(project.id))
                } else {
                    project.name.to_string()
                }
            })
            .collect();
        let width = widest(names.iter().map(String::as_str));
        for ((project, last), name) in with_last(projects).zip(&names) {
            let (mark, under) = marks(last);
            let said = if self.depth == Depth::Project || project.installations.is_empty() {
                summary(std::slice::from_ref(project))
            } else {
                String::new()
            };
            self.say((&format!("{before}{mark}"), name), width, said);
            if self.depth >= Depth::Installation {
                self.installations(project, &format!("{before}{under}"));
            }
        }
    }

    fn installations(&mut self, project: &ProjectBranch, before: &str) {
        let alone = self.depth == Depth::Installation;
        for (entry, last) in with_last(&project.installations) {
            let (mark, under) = marks(last);
            self.lines.push(Line {
                label: format!("{before}{mark}{}", entry.summary.name),
                said: Said::Cells(installation(entry, alone, self.style)),
            });
            if alone {
                continue;
            }
            for ((name, view), last) in with_last(&services(entry)) {
                let (mark, _) = marks(last);
                self.lines.push(Line {
                    label: format!("{before}{under}{mark}{name}"),
                    said: Said::Cells(service(view)),
                });
            }
        }
    }
}

/// "41 GiB free", and that it is little while a publish is still the only
/// thing it stops: with none left the Store does not open.
fn free(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;
    if bytes >= 10 * GIB {
        format!("{} GiB free", bytes / GIB)
    } else if bytes >= PUBLISH_MIN_FREE_BYTES {
        format!("{} MiB free", bytes / MIB)
    } else {
        format!("only {} MiB free: too little to publish", bytes / MIB)
    }
}

/// What a server line says of its Stores: a Store without an answer, then
/// the Installations of the others.
fn under(stores: &[StoreBranch]) -> Vec<String> {
    let silent = stores.iter().filter_map(|store| {
        let reason = store.reason.as_ref()?;
        Some(format!("{}: {reason}", store.target.store()))
    });
    let mut parts: Vec<String> = silent.collect();
    if stores.iter().any(|store| store.projects.is_some()) {
        let projects = stores.iter().flat_map(|it| it.projects.iter().flatten());
        parts.push(summary(projects));
    }
    parts
}

/// "3 Installations: 1 failed, 1 stopped": how many there are, and every
/// state that is not simply running, the worst first.
fn summary<'a>(projects: impl IntoIterator<Item = &'a ProjectBranch>) -> String {
    let entries: Vec<&InstallationEntry> = projects
        .into_iter()
        .flat_map(|project| &project.installations)
        .collect();
    let count = match entries.len() {
        0 => return "no Installation".to_owned(),
        1 => "1 Installation".to_owned(),
        count => format!("{count} Installations"),
    };
    let mut kinds: Vec<(usize, &str, usize)> = Vec::new();
    for (rank, word) in entries.iter().filter_map(|it| trouble(it)) {
        match kinds.iter_mut().find(|kind| kind.1 == word) {
            Some(kind) => kind.2 += 1,
            None => kinds.push((rank, word, 1)),
        }
    }
    kinds.sort_unstable();
    let parts: Vec<String> = kinds
        .iter()
        .map(|(_, word, count)| format!("{count} {word}"))
        .collect();
    if parts.is_empty() {
        format!("{count}, running")
    } else {
        format!("{count}: {}", parts.join(", "))
    }
}

/// The word for a state that is not simply running, with its rank.
fn trouble(entry: &InstallationEntry) -> Option<(usize, &'static str)> {
    let state = State::of(&entry.summary, &entry.runtime);
    if state.word == NOT_READY {
        return Some((0, NOT_READY));
    }
    Some(match entry.runtime.condition() {
        Condition::Failed => (1, "failed"),
        Condition::Degraded { .. } => (2, "degraded"),
        Condition::Running { unhealthy: 1.., .. } => (3, "unhealthy"),
        Condition::Unknown => (4, "unknown"),
        Condition::Starting => (5, "starting"),
        Condition::Stopped => (6, "stopped"),
        Condition::Running { outdated: 1.., .. } => (7, "outdated"),
        Condition::NotDeployed => (9, "not deployed"),
        // It runs, but its last deploy did not end well, or runs now.
        Condition::Running { .. } if state.not_ready => (8, "after a failed deploy"),
        Condition::Running { .. } if state.mood != Mood::Fine => (8, "with an unfinished deploy"),
        Condition::Running { .. } => return None,
    })
}

type Named<'a> = (&'a vsdeploy_domain::LogicalName, &'a ServiceView);

fn services(entry: &InstallationEntry) -> Vec<Named<'_>> {
    match &entry.runtime {
        RuntimeView::Observed { services, .. } => services.iter().collect(),
        RuntimeView::NothingActive | RuntimeView::Unavailable { .. } => Vec::new(),
    }
}

/// STATE, Release, ports; when it is `alone`, without lines for its
/// services, which have the ports otherwise.
fn installation(entry: &InstallationEntry, alone: bool, style: &Style<'_>) -> Vec<Cell> {
    let summary = &entry.summary;
    let release = summary.active.as_ref().map_or_else(
        || NONE.to_owned(),
        |active| {
            let sequence = active.release_sequence;
            format!("{sequence} ({})", active.release_version)
        },
    );
    let ports = if alone {
        let services = services(entry);
        let ports = services.iter().flat_map(|(_, view)| &view.ports);
        let ports: Vec<String> = ports.map(|port| port.binding.to_string()).collect();
        ports.join(", ")
    } else {
        String::new()
    };
    let state = State::of(summary, &entry.runtime);
    let mut cells = vec![Cell::of(&state), release.into(), ports.into()];
    if style.wide {
        cells.push(style.id(summary.id).into());
    }
    cells.extend(state.detail.map(Cell::from));
    cells
}

fn service(view: &ServiceView) -> Vec<Cell> {
    let health = view.facts.health.map_or(NONE, health_word);
    let ports = view.ports.iter();
    let ports: Vec<String> = ports
        .map(|port| format!("{}->{}", port.binding, port.port))
        .collect();
    vec![
        run_state(view.state).to_owned().into(),
        health.to_owned().into(),
        ports.join(", ").into(),
    ]
}

/// The lines as text.
fn aligned(lines: &[Line], color: bool) -> String {
    let mut label = 0;
    let mut columns: Vec<usize> = Vec::new();
    for line in lines {
        let Said::Cells(cells) = &line.said else {
            continue;
        };
        label = label.max(chars(&line.label));
        for (index, cell) in cells.iter().enumerate() {
            if index == columns.len() {
                columns.push(0);
            }
            columns[index] = columns[index].max(chars(&cell.text));
        }
    }
    let text = lines.iter().map(|line| match &line.said {
        Said::Sentence { width, text } => format!("{:<width$}  {text}", line.label),
        Said::Cells(cells) => {
            let cells = cells.iter().zip(&columns);
            let cells = cells.map(|(cell, column)| cell.shown(*column, color));
            format!("{:<label$}{}", line.label, cells.collect::<String>())
        }
    });
    let text = text.map(|line| line.trim_end().to_owned());
    text.collect::<Vec<_>>().join("\n")
}

impl Render for Tree {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let mut drawing = Drawing {
            depth: self.depth,
            style,
            lines: Vec::new(),
        };
        let width = widest(self.servers.iter().map(|it| it.remote.as_str()));
        for server in &self.servers {
            drawing.server(server, width);
        }
        Ok(aligned(&drawing.lines, style.color))
    }
}

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;
