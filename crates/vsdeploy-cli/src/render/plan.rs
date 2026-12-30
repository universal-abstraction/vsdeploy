//! What a deploy is about to do, before its Promote: what changes against
//! what runs, what happens to each service and why, what is easy to regret,
//! and last, next to the question, what goes down
//! (docs/contracts/cli-output.md, "The plan table"). It is made of one
//! [`PlanView`], so every command that promotes a Plan shows the same.
use super::operations::{count, listed, release_number, verb};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    ConfigName, LogicalName, NetworkName,
    attachment::NetworkChangeKind,
    effect::{Action, Cause, Difference, ServiceEffect},
    installation::RunIntent,
    network::NetworkMember,
    release::SourceProvenance,
    settings::HostBinding,
};
use vsdeploy_protocol::{PlanView, ReplacedPlan};
use vsdeploy_workspace::target::InstallationOn;

/// What the table is drawn on.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Canvas {
    /// The width of the terminal; without one no line is broken.
    pub(crate) columns: Option<usize>,
    pub(crate) color: bool,
}

/// How a line is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Plain,
    /// What a person looks for first: what goes down.
    Strong,
    /// What is easy to regret.
    Warning,
}

/// A row of the table: a name and what stands next to it.
type Row = Vec<String>;

/// The names of services shown one by one in a line; more are counted.
const NAMED: usize = 6;
/// The narrowest last column that still reads as a column.
const LAST_COLUMN: usize = 16;
const INDENT: &str = "  ";
const GAP: &str = "  ";

/// What the server does not know about a Plan.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Known<'a> {
    /// The services that do not run now.
    pub(crate) down: Option<&'a BTreeSet<LogicalName>>,
    /// The commit of its Release came before the one that runs.
    pub(crate) earlier: bool,
    /// Which code of the directory it is.
    pub(crate) code: Option<&'a str>,
    /// The new config files that are still what their example says.
    pub(crate) unedited: Option<&'a BTreeSet<ConfigName>>,
}
impl Known<'_> {
    fn unedited(self, name: &ConfigName) -> bool {
        self.unedited.is_some_and(|files| files.contains(name))
    }
}

/// The table of a Plan; `command` is what the person ran ("Deploy").
pub(crate) fn table(
    (command, on): (&str, &InstallationOn),
    plan: &PlanView,
    known: Known<'_>,
    canvas: Canvas,
) -> String {
    let columns = canvas.columns;
    let mut lines: Vec<(Tone, String)> = Vec::new();
    let title = format!("{command} of {on}: {}", step(plan));
    // The table is indented once, so more of a long title is twice.
    let hanging = format!("{INDENT}{INDENT}");
    lines.extend(wrapped(&title, "", &hanging, columns).map(plain));

    let changes = changes(plan, known);
    let services = services(plan);
    if changes.is_empty() && services.is_empty() {
        let same = "The Release, ports, networks and configuration files are the same";
        lines.extend(wrapped(same, INDENT, INDENT, columns).map(plain));
    } else {
        lines.extend(drawn(&[changes, services], columns).into_iter().map(plain));
    }
    let notes = notes(plan, on, known);
    if !notes.is_empty() {
        lines.push(plain(String::new()));
    }
    for (tone, line) in notes {
        lines.extend(wrapped(&line, INDENT, &hanging, columns).map(|line| (tone, line)));
    }
    let painted: Vec<String> = lines
        .into_iter()
        .map(|(tone, line)| paint(tone, line, canvas.color))
        .collect();
    painted.join("\n")
}

fn plain(line: String) -> (Tone, String) {
    (Tone::Plain, line)
}

fn paint(tone: Tone, line: String, color: bool) -> String {
    match (tone, color) {
        (Tone::Strong, true) => format!("\x1b[1m{line}\x1b[0m"),
        (Tone::Warning, true) => super::paint::warning(&line, true),
        (Tone::Plain, _) | (_, false) => line,
    }
}

/// "Revision #6 → #7 (copy of #5)".
fn step(plan: &PlanView) -> String {
    let number = plan.revision_number;
    let step = match &plan.replaces {
        Some(old) if old.revision_number == number => format!("Revision {number} again"),
        Some(old) => format!("Revision {} → {number}", old.revision_number),
        None if plan.prepared_against.is_none() => format!("first start, Revision {number}"),
        None => format!("Revision {number}"),
    };
    match plan.copied_from {
        Some(source) => format!("{step} (copy of {source})"),
        None => step,
    }
}

/// What the new version has that the old one has not, or otherwise, under a
/// header; the Release always, as the one thing everybody looks for. Nothing
/// when all of it is the same.
fn changes(plan: &PlanView, known: Known<'_>) -> Vec<Row> {
    let new = release_number(plan.release_sequence, &plan.release_version);
    let Some(old) = &plan.replaces else {
        return first(plan, new, known);
    };
    let same_release = old.release == plan.release;
    let release = [
        "Release".to_owned(),
        release_number(old.release_sequence, &old.release_version),
        if same_release {
            format!("{new}, same code")
        } else {
            new
        },
    ];
    let mut rows: Vec<Row> = ports(plan, old)
        .into_iter()
        .chain(networks(plan))
        .chain(manifest(plan))
        .chain(configs(plan, old, known))
        .collect();
    if rows.is_empty() && same_release {
        return rows;
    }
    if let Some(code) = known.code.filter(|_| !same_release) {
        let now = match &old.source {
            SourceProvenance::Git { commit } => {
                let commit = commit.as_str();
                format!("commit {}", commit.get(..8).unwrap_or(commit))
            }
            SourceProvenance::Directory => "a directory".to_owned(),
        };
        rows.insert(0, vec!["Code".to_owned(), now, code.to_owned()]);
    }
    rows.insert(0, release.into());
    let now = match old.run_intent {
        RunIntent::Started => "NOW",
        RunIntent::Stopped => "NOW (STOPPED)",
    };
    rows.insert(0, header(["CHANGES", now, "AFTER"]));
    rows
}

fn header<const N: usize>(names: [&str; N]) -> Row {
    names.map(str::to_owned).into()
}

/// A first start has nothing to compare with.
fn first(plan: &PlanView, release: String, known: Known<'_>) -> Vec<Row> {
    let mut rows = vec![
        header(["STARTS WITH", ""]),
        vec!["Release".to_owned(), release],
    ];
    rows.extend(
        known
            .code
            .map(|code| vec!["Code".to_owned(), code.to_owned()]),
    );
    rows.extend(plan.published.iter().map(|published| {
        let name = port_name(&published.service, &published.port);
        vec![name, published.binding.to_string()]
    }));
    rows.extend(plan.closed.iter().flat_map(|(service, ports)| {
        let closed = |port| vec![port_name(service, port), "closed".to_owned()];
        ports.iter().map(closed)
    }));
    rows.extend(plan.networks.iter().map(|attachment| {
        let name = network_name(&attachment.name, &attachment.service);
        vec![name, joined(Some(&attachment.aliases))]
    }));
    let (unedited, files): (BTreeSet<_>, BTreeSet<_>) =
        plan.configs.iter().partition(|name| known.unedited(name));
    if !files.is_empty() {
        rows.push(vec!["Files".to_owned(), listed(&files)]);
    }
    rows.extend(
        unedited
            .into_iter()
            .map(|name| vec![name.to_string(), "from the example, not edited".to_owned()]),
    );
    rows
}

/// "Port app.http", as `--port app.http=8080` names it.
fn port_name(service: &LogicalName, port: &LogicalName) -> String {
    format!("Port {service}.{port}")
}

fn network_name(network: &NetworkName, service: &LogicalName) -> String {
    format!("Network {network} ({service})")
}

/// Service, port → the host addresses before and after.
type Bindings<'a> =
    BTreeMap<(&'a LogicalName, &'a LogicalName), (Option<HostBinding>, Option<HostBinding>)>;

/// The published ports whose host address is another one.
fn moved<'a>(plan: &'a PlanView, old: &'a ReplacedPlan) -> Bindings<'a> {
    let mut bindings = Bindings::new();
    for port in &old.published {
        let both = bindings.entry((&port.service, &port.port)).or_default();
        both.0 = Some(port.binding);
    }
    for port in &plan.published {
        let both = bindings.entry((&port.service, &port.port)).or_default();
        both.1 = Some(port.binding);
    }
    bindings.retain(|_, (before, after)| before != after);
    bindings
}

fn ports(plan: &PlanView, old: &ReplacedPlan) -> Vec<Row> {
    let address = |binding: Option<HostBinding>| {
        binding.map_or_else(|| "closed".to_owned(), |binding| binding.to_string())
    };
    moved(plan, old)
        .into_iter()
        .map(|((service, port), (before, after))| {
            vec![port_name(service, port), address(before), address(after)]
        })
        .collect()
}

/// "joined as shop".
fn joined(aliases: Option<&BTreeSet<LogicalName>>) -> String {
    match aliases {
        None => "not joined".to_owned(),
        Some(aliases) if aliases.is_empty() => "joined".to_owned(),
        Some(aliases) => format!("joined as {}", listed(aliases)),
    }
}

fn networks(plan: &PlanView) -> Vec<Row> {
    plan.network_changes
        .iter()
        .map(|change| {
            let (before, after) = match &change.kind {
                NetworkChangeKind::Joins { aliases } => (None, Some(aliases)),
                NetworkChangeKind::Leaves { aliases } => (Some(aliases), None),
                NetworkChangeKind::Renamed { from, to } => (Some(from), Some(to)),
            };
            let name = network_name(&change.network, &change.service);
            vec![name, joined(before), joined(after)]
        })
        .collect()
}

/// The program of a service and the settings of its container that differ, as
/// project.toml writes them.
fn manifest(plan: &PlanView) -> Vec<Row> {
    let value = |value: &Option<String>| value.clone().unwrap_or_else(|| "not set".to_owned());
    plan.manifest_changes
        .iter()
        .map(|change| {
            let name = match change.field.as_str() {
                "command" => "Command",
                field => field,
            };
            let name = format!("{name} ({})", change.service);
            vec![name, value(&change.before), value(&change.after)]
        })
        .collect()
}

/// The configuration files that differ: which Revision has them, never what
/// is in them.
fn configs(plan: &PlanView, old: &ReplacedPlan, known: Known<'_>) -> Vec<Row> {
    let before = format!("as in {}", old.revision_number);
    let after = |new: &str| {
        plan.copied_from
            .map_or_else(|| new.to_owned(), |source| format!("as in {source}"))
    };
    plan.configs
        .union(&old.configs)
        .filter_map(|name| {
            let cells = if !old.configs.contains(name) {
                let new = if known.unedited(name) {
                    "new, from the example, not edited"
                } else {
                    "new"
                };
                ["none".to_owned(), after(new)]
            } else if !plan.configs.contains(name) {
                [before.clone(), "none".to_owned()]
            } else if old.changed_configs.contains(name) {
                [before.clone(), after("changed")]
            } else {
                return None;
            };
            let [now, after] = cells;
            Some(vec![name.to_string(), now, after])
        })
        .collect()
}

/// Whether the version that is replaced was stopped by a command: then every
/// service of the new one starts, whatever its effect says about a running
/// one.
fn stopped(plan: &PlanView) -> bool {
    let old = plan.replaces.as_ref();
    old.is_some_and(|old| old.run_intent == RunIntent::Stopped)
}

/// What really happens to a service.
fn action(plan: &PlanView, effect: ServiceEffect) -> Action {
    if stopped(plan) && effect.action != Action::Stop {
        Action::Start
    } else {
        effect.action
    }
}

/// The services of one action, in the order of their names.
fn those(plan: &PlanView, actions: &[Action]) -> Vec<LogicalName> {
    plan.effects
        .iter()
        .filter(|(_, effect)| actions.contains(&action(plan, **effect)))
        .map(|(name, _)| name.clone())
        .collect()
}

/// The services a Promote touches, by what happens to them; the others are
/// one line of the notes.
fn services(plan: &PlanView) -> Vec<Row> {
    const ORDER: [Action; 4] = [
        Action::Replace,
        Action::Restart,
        Action::Start,
        Action::Stop,
    ];
    let rows: Vec<Row> = ORDER
        .iter()
        .flat_map(|wanted| {
            plan.effects.iter().filter_map(move |(name, effect)| {
                let action = action(plan, *effect);
                (action == *wanted).then(|| {
                    let verb = verb(action, false).to_owned();
                    vec![name.to_string(), verb, why(plan, name, *effect)]
                })
            })
        })
        .collect();
    if rows.is_empty() {
        return rows;
    }
    let header = header(["SERVICE", "ACTION", "WHY"]);
    std::iter::once(header).chain(rows).collect()
}

/// Why, by the names a person knows: the ports, networks and files of the
/// table above, not the parts of a digest.
fn why(plan: &PlanView, name: &LogicalName, effect: ServiceEffect) -> String {
    let reason = match effect.cause {
        Cause::Difference(Difference::New) if plan.prepared_against.is_none() => {
            "first start".to_owned()
        }
        Cause::Difference(Difference::New) => "new".to_owned(),
        Cause::Difference(Difference::Dropped) => {
            format!("not in Release {}", plan.release_sequence)
        }
        Cause::Difference(Difference::Changed {
            image,
            configuration,
            definition,
        }) => changed(plan, name, image, configuration, definition),
        Cause::Dependency | Cause::Difference(Difference::Unchanged) | Cause::Requested
            if stopped(plan) =>
        {
            "stopped now".to_owned()
        }
        Cause::Dependency => {
            let waits_for = plan.reasons.get(name).map(|reasons| &reasons.waits_for);
            match waits_for {
                Some(services) if !services.is_empty() => format!("needs {}", listed(services)),
                Some(_) | None => "a service it needs changes".to_owned(),
            }
        }
        Cause::Difference(Difference::Unchanged) | Cause::Requested => String::new(),
    };
    if effect.action.stops() && plan.restart.contains(name) {
        return format!("{reason} (allowed by --restart)");
    }
    reason
}

fn changed(
    plan: &PlanView,
    name: &LogicalName,
    image: bool,
    configuration: bool,
    definition: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if image {
        parts.push("image".to_owned());
    }
    let reasons = plan.reasons.get(name);
    let manifest = reasons.is_some_and(|reasons| reasons.manifest);
    if configuration {
        let files = reasons.map(|reasons| &reasons.configs);
        parts.extend(files.into_iter().flatten().map(ToString::to_string));
    }
    if definition && let Some(old) = &plan.replaces {
        for (service, port) in moved(plan, old).into_keys() {
            if service == name {
                parts.push(format!("port {port}"));
            }
        }
        for change in &plan.network_changes {
            if change.service == *name {
                parts.push(format!("network {}", change.network));
            }
        }
    }
    if (configuration || definition) && manifest {
        parts.push("project.toml".to_owned());
    }
    if parts.is_empty() {
        // Nothing a person wrote changed: another version of vsd writes
        // other units, or a service next to it changed their network.
        parts.push(
            if definition {
                "how vsd runs it"
            } else {
                "files"
            }
            .to_owned(),
        );
    }
    parts.join(", ")
}

/// The lines under the table: who is met on a network, then what is easy to
/// regret, then what goes down.
fn notes(plan: &PlanView, on: &InstallationOn, known: Known<'_>) -> Vec<(Tone, String)> {
    let mut notes: Vec<(Tone, String)> = met(plan).into_iter().map(plain).collect();
    if let Some(number) = plan.other_code {
        notes.push(plain(format!(
            "Same code as now. For the code before it: vsd rollback {} {}",
            number.get(),
            super::advice::scope(on)
        )));
    }
    notes.extend(warnings(plan, known.earlier).into_iter().map(|line| {
        let line = format!("! {line}");
        (Tone::Warning, line)
    }));
    let switched = those(plan, &[Action::Replace, Action::Restart]);
    // The Plan leaves them as they are; what does not run, a Promote starts.
    let (started, kept): (Vec<LogicalName>, Vec<LogicalName>) = those(plan, &[Action::Keep])
        .into_iter()
        .partition(|name| known.down.is_some_and(|down| down.contains(name)));
    if stopped(plan) {
        let line = format!("{} is stopped now, and this starts it", on.name);
        notes.push((Tone::Strong, line));
    } else if !switched.is_empty() {
        let line = format!("Down during the switch: {}", some(&switched));
        notes.push((Tone::Strong, line));
    } else if plan.prepared_against.is_some()
        && started.is_empty()
        && those(plan, &[Action::Stop]).is_empty()
    {
        notes.push(plain("Nothing goes down".to_owned()));
    }
    if !started.is_empty() {
        let line = format!("Not running now, and this starts it: {}", some(&started));
        notes.push((Tone::Strong, line));
    }
    if !kept.is_empty() {
        notes.push(plain(format!("Keeps running: {}", some(&kept))));
    }
    notes
}

/// "app, worker", or "14 services" of many.
fn some(services: &[LogicalName]) -> String {
    if services.len() > NAMED {
        return count(u64::try_from(services.len()).unwrap_or(u64::MAX), "service");
    }
    listed(services)
}

/// Who the services that join a network meet there: all reach every port of
/// each other.
fn met(plan: &PlanView) -> Vec<String> {
    let joins = plan.network_changes.iter().filter_map(|change| {
        matches!(change.kind, NetworkChangeKind::Joins { .. }).then_some(&change.network)
    });
    let networks: BTreeSet<&NetworkName> = joins.collect();
    networks
        .into_iter()
        .filter_map(|network| {
            let members = plan.neighbours.get(network).filter(|all| !all.is_empty())?;
            let named: Vec<String> = members.iter().take(NAMED).map(neighbour).collect();
            let more = members.len() - named.len();
            let more = if more == 0 {
                String::new()
            } else {
                format!(" and {more} more")
            };
            Some(format!("On {network} already: {}{more}", named.join(", ")))
        })
        .collect()
}

fn neighbour(member: &NetworkMember) -> String {
    format!(
        "{} of {}/{}",
        member.service, member.project, member.installation_name
    )
}

/// What is easy to overlook and hard to take back.
fn warnings(plan: &PlanView, earlier: bool) -> Vec<String> {
    let old = plan.replaces.as_ref();
    let mut warnings = Vec::new();
    for port in &plan.published {
        let was_open = old.is_some_and(|old| {
            let mut before = old.published.iter();
            before.any(|other| other.binding == port.binding)
        });
        if !port.binding.is_local() && !was_open {
            warnings.push(format!(
                "{} will be open to other hosts: {}",
                port_name(&port.service, &port.port),
                port.binding
            ));
        }
    }
    if let Some(old) = old
        && plan.copied_from.is_none()
        && let Some(why) = older(plan, old, earlier)
    {
        warnings.push(format!(
            "Older code replaces newer: {} → {}, {why}",
            release_number(old.release_sequence, &old.release_version),
            release_number(plan.release_sequence, &plan.release_version)
        ));
    }
    if let Some(old) = old.filter(|old| !old.came_up) {
        warnings.push(format!(
            "Revision {}, which is installed, did not start: this is made over it",
            old.revision_number
        ));
    }
    if plan.rolled_back {
        warnings.push("A rollback went back from this code".to_owned());
    }
    warnings.extend(old.and_then(|old| files_back(plan, old)));
    if old.is_some_and(|old| plan.release_sequence < old.release_sequence)
        && !plan.volumes.is_empty()
    {
        warnings.push(format!(
            "An older Release, but volumes keep the data they have now: {}",
            listed(&plan.volumes)
        ));
    }
    let dropped = those(plan, &[Action::Stop]);
    if !dropped.is_empty() {
        warnings.push(format!("Stops for good: {}", listed(&dropped)));
    }
    warnings
}

/// A copy brings the files of an earlier Revision back, and with them what
/// was a password then.
fn files_back(plan: &PlanView, old: &ReplacedPlan) -> Option<String> {
    let files = &old.changed_configs;
    if plan.copied_from.is_none() || files.is_empty() {
        return None;
    }
    let volumes = if plan.volumes.is_empty() {
        ""
    } else {
        "; volumes do not, so one changed in a database since stays changed"
    };
    Some(format!(
        "Files go back ({}): a password or key changed in them since is the old one again{volumes}",
        listed(files)
    ))
}

/// How it is known that a Release is older than the one that runs. A rollback
/// says so itself; a job that publishes an old commit again does not.
fn older(plan: &PlanView, old: &ReplacedPlan, earlier: bool) -> Option<&'static str> {
    if plan.release_sequence < old.release_sequence {
        Some("published before it")
    } else if earlier {
        Some("its commit came before")
    } else if plan.release_version.precedes(&old.release_version) {
        Some("by its version")
    } else {
        None
    }
}

/// Tables under each other with common columns, a blank line between them.
/// The last cell of a row breaks into lines when the terminal is narrow;
/// where not even that fits, every row becomes a few short lines.
fn drawn(tables: &[Vec<Row>], columns: Option<usize>) -> Vec<String> {
    let rows = || tables.iter().flatten();
    // The last cell of a row has nothing after it to align.
    let width = |place: usize| {
        rows()
            .filter(|row| row.len() > place + 1)
            .map(|row| row[place].chars().count())
            .max()
            .unwrap_or(0)
    };
    let widths: Vec<usize> = (0..rows().map(Vec::len).max().unwrap_or(0))
        .map(width)
        .collect();
    let fits = columns.is_none_or(|columns| {
        rows().all(|row| {
            let last = row.last().map_or(0, |cell| cell.chars().count());
            before_last(row, &widths) + last.min(LAST_COLUMN) < columns
        })
    });
    let mut lines = Vec::new();
    for table in tables.iter().filter(|table| !table.is_empty()) {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        if fits {
            lines.extend(table.iter().flat_map(|row| aligned(row, &widths, columns)));
        } else {
            lines.extend(stacked(table, columns));
        }
    }
    lines
}

/// The column the last cell of a row starts at.
fn before_last(row: &Row, widths: &[usize]) -> usize {
    let before = widths.iter().take(row.len().saturating_sub(1));
    INDENT.len() + before.map(|width| width + GAP.len()).sum::<usize>()
}

fn aligned(row: &Row, widths: &[usize], columns: Option<usize>) -> Vec<String> {
    let Some((last, before)) = row.split_last() else {
        return Vec::new();
    };
    let start = before
        .iter()
        .zip(widths)
        .fold(INDENT.to_owned(), |line, (cell, width)| {
            format!("{line}{cell:<width$}{GAP}")
        });
    let hanging = " ".repeat(before_last(row, widths));
    wrapped(last, &start, &hanging, columns).collect()
}

/// A table whose columns do not fit: the name of each row, and under it its
/// other cells, each after the name of its column.
fn stacked(table: &[Row], columns: Option<usize>) -> Vec<String> {
    let Some((header, rows)) = table.split_first() else {
        return Vec::new();
    };
    let mut lines = vec![format!("{INDENT}{}", header[0])];
    for row in rows {
        lines.extend(wrapped(&row[0], INDENT, INDENT, columns));
        for (name, cell) in header.iter().zip(row).skip(1) {
            let start = if name.is_empty() {
                format!("{INDENT}{INDENT}")
            } else {
                format!("{INDENT}{INDENT}{}: ", name.to_lowercase())
            };
            let hanging = format!("{INDENT}{INDENT}{INDENT}");
            if !cell.is_empty() {
                lines.extend(wrapped(cell, &start, &hanging, columns));
            }
        }
    }
    lines
}

/// `text` after `start`, broken between words so that a line stays shorter
/// than the terminal is wide; the lines after the first begin with
/// `hanging`. A word that is longer stays whole, to be copied.
fn wrapped(
    text: &str,
    start: &str,
    hanging: &str,
    columns: Option<usize>,
) -> impl Iterator<Item = String> + use<> {
    let mut lines = Vec::new();
    let mut line = start.to_owned();
    let mut empty = true;
    for word in text.split(' ') {
        let longer = line.chars().count() + usize::from(!empty) + word.chars().count();
        if !empty && columns.is_some_and(|columns| longer >= columns) {
            lines.push(std::mem::replace(&mut line, hanging.to_owned()));
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    lines.push(line);
    lines.into_iter().map(|line| line.trim_end().to_owned())
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
