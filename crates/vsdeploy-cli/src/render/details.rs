//! Details, prunes, local and setup commands in `text` and `wide`
//! (docs/contracts/cli-output.md, "Details", "Prune", "Local commands").
use super::{
    Style,
    lists::{lifecycle, standing},
    operations::{count, release_name, revision_name},
    remedy::Place,
    state::State,
    table::{Column, NONE, table, text, time, wide},
};
use crate::commands::config::ConfigEditView;
use crate::error::Result;
use vsdeploy_domain::{
    installation::Attention,
    manifest::{OnChange, Storage},
    network::NetworkMember,
    operation::OperationState,
    resource::ResourceState,
    settings::{Connection, InstallationSettings, Setting, SettingKey},
    status::{Health, LastExit, RunState},
};
use vsdeploy_project::{
    ConfigurationReport, ConfigurationStatus, Initialization, InitializationStatus, Inspection,
};
use vsdeploy_protocol::{
    ConfigChanges, InstallationDetail, NetworkDetail, ReleaseDetail, ReleaseUse, ReleaseUseKind,
    ResourceView, RevisionEntry, RuntimeView, ServerBuild, ServiceView, SettingsView,
};
use vsdeploy_setup::{Installation, StoreAnswer};
use vsdeploy_workspace::{
    config::{ConfigInitView, ConfigPullView},
    pruning::{Described, Held, Pruned},
    target::InstallationOn,
};

/// A header line, then "key  value" lines, aligned.
pub(super) fn fields(header: String, rows: &[(&str, String)]) -> String {
    let width = rows.iter().map(|(key, _)| key.len()).max().unwrap_or(0);
    let mut lines = vec![header];
    lines.extend(
        rows.iter()
            .map(|(key, value)| format!("  {key:<width$}  {value}")),
    );
    lines.join("\n")
}

/// Sections apart by an empty line; empty sections are left out.
pub(super) fn sections(parts: Vec<String>) -> String {
    let parts: Vec<String> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join("\n\n")
}

fn joined<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    let names: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    if names.is_empty() {
        NONE.to_owned()
    } else {
        names.join(", ")
    }
}

fn or_none<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| NONE.to_owned(), show)
}

/// "2 hours ago"; `wide` adds the operation that did it.
fn made(by: impl std::fmt::Display, at: vsdeploy_domain::Timestamp, style: &Style<'_>) -> String {
    let at = time(at, style);
    if style.wide {
        format!("{at} by operation {}", style.id(by))
    } else {
        at
    }
}

pub(super) fn network(network: &NetworkDetail, style: &Style<'_>) -> Result<String> {
    let summary = &network.summary;
    let header = format!("Network {}{}", summary.name, style.header_target());
    let head = fields(
        header,
        &[
            ("state", lifecycle(&summary.lifecycle).to_owned()),
            ("created", or_none(summary.created_at, |at| time(at, style))),
        ],
    );
    let members = if network.members.is_empty() {
        "No service joins it yet.".to_owned()
    } else {
        table(&network.members, MEMBERS, &style.without_columns())?
    };
    Ok(sections(vec![head, members]))
}

const MEMBERS: &[Column<NetworkMember>] = &[
    text("SERVICE", |member, _| member.service.to_string()),
    text("PROJECT", |member, _| member.project.to_string()),
    text("INSTALLATION", |member, _| {
        let prepared = if member.prepared { " (prepared)" } else { "" };
        format!("{}{prepared}", member.installation_name)
    }),
    text("NAMES", |member, _| joined(&member.aliases)),
];

/// "edge is proxy", "mon is out": the networks of the Project in a
/// Revision's settings.
pub(super) fn connections(settings: &InstallationSettings) -> Vec<String> {
    let all = settings.connections().iter();
    all.map(|(network, connection)| match connection {
        Connection::Out => format!("{network} not joined"),
        Connection::Network(name) if name.as_str() == network.as_str() => network.to_string(),
        Connection::Network(name) => format!("{network} is {name}"),
    })
    .collect()
}

/// Every value there is to set, as `KEY: VALUE`.
pub(super) fn settings(view: &SettingsView) -> Vec<String> {
    let all = vsdeploy_workspace::settings::text::complete(view);
    let decided = all
        .iter()
        .filter(|setting| !matches!(setting, Setting::Aliases { names: None, .. }))
        .map(|setting| format!("{}: {}", setting.key(), setting.value()));
    let unanswered = view.declared.network_names().into_iter();
    let unanswered = unanswered
        .map(|network| SettingKey::Network(network.clone()))
        .filter(|key| all.get(key).is_none())
        .map(|key| format!("{key}: not answered"));
    decided.chain(unanswered).collect()
}

/// "edge as shop, mon": the networks of the Store a service joins.
fn networks(service: &ServiceView) -> String {
    joined(
        service
            .networks
            .iter()
            .map(|attachment| super::operations::member(&attachment.name, &attachment.aliases)),
    )
}

pub(super) fn release(release: &ReleaseDetail, style: &Style<'_>) -> Result<String> {
    let plain = style.without_columns();
    Ok(sections(vec![
        release_head(release, style),
        artifacts(release, &plain)?,
        declared(release),
    ]))
}

fn release_head(release: &ReleaseDetail, style: &Style<'_>) -> String {
    let summary = &release.summary;
    let header = format!(
        "{}  {}{}",
        release_name(summary.sequence, &summary.version),
        style.id(summary.id),
        style.header_target()
    );
    let source = match &summary.source {
        vsdeploy_domain::release::SourceProvenance::Directory => "directory".to_owned(),
        vsdeploy_domain::release::SourceProvenance::Git { commit } => format!("git {commit}"),
    };
    let uses = summary.used_by.iter().map(|used| match used.how {
        ReleaseUseKind::Active => format!("{} (active)", used.name),
        ReleaseUseKind::Prepared => format!("{} (prepared)", used.name),
        ReleaseUseKind::Revision => format!("{} (revision)", used.name),
    });
    fields(
        header,
        &[
            (
                "published",
                made(summary.created_by, summary.created_at, style),
            ),
            ("source", source),
            ("package", summary.package.to_string()),
            ("in use", joined(uses)),
            (
                "last run",
                or_none(summary.last_started_at, |at| time(at, style)),
            ),
        ],
    )
}

type ArtifactRow<'a> = (
    &'a vsdeploy_domain::LogicalName,
    &'a vsdeploy_protocol::ArtifactView,
);

fn artifacts(release: &ReleaseDetail, style: &Style<'_>) -> Result<String> {
    let rows: Vec<ArtifactRow<'_>> = release.artifacts.iter().collect();
    let columns: &[Column<ArtifactRow<'_>>] = &[
        text("ARTIFACT", |row, _| row.0.to_string()),
        text("FROM", |row, _| {
            row.1.pulled.as_ref().map_or_else(
                || "built".to_owned(),
                |reference| format!("pulled {reference}"),
            )
        }),
        text("MADE BY", |row, style| style.id(row.1.made_by)),
        wide("IMAGE", |row, _| row.1.image.to_string()),
        wide("CONTENT", |row, _| row.1.content.to_string()),
    ];
    table(&rows, columns, style)
}

fn declared(release: &ReleaseDetail) -> String {
    let services = release
        .services
        .iter()
        .map(|(name, on)| format!("{name} ({})", on_change(*on)));
    let configs = release.configs.iter().map(|(name, config)| {
        if config.required {
            name.to_string()
        } else {
            format!("{name} (optional)")
        }
    });
    let resources = release
        .resources
        .iter()
        .map(|(name, storage)| format!("{name} ({})", self::storage(storage)));
    fields(
        "Declares".to_owned(),
        &[
            ("services", joined(services)),
            ("configs", joined(configs)),
            ("resources", joined(resources)),
        ],
    )
}

fn on_change(on: OnChange) -> &'static str {
    match on {
        OnChange::Restart => "restart",
        OnChange::Confirm => "confirm",
    }
}

fn storage(storage: &Storage) -> &'static str {
    match storage {
        Storage::Volume => "volume",
    }
}

pub(super) fn installation(detail: &InstallationDetail, style: &Style<'_>) -> Result<String> {
    let plain = style.without_columns();
    let symptoms = detail.summary.attention.as_ref();
    let symptoms = symptoms.map_or(&[][..], Attention::symptoms);
    Ok(sections(vec![
        installation_head(detail, style),
        super::symptoms::quoted(symptoms, "").join("\n"),
        detail
            .runtime
            .as_ref()
            .map_or(Ok(String::new()), |runtime| runtime_table(runtime, &plain))?,
        resources(detail, &plain)?,
    ]))
}

/// "Revision #3 · Release 5 (1.0.1)", or `-` when nothing is active.
fn running(summary: &vsdeploy_protocol::InstallationSummary, style: &Style<'_>) -> String {
    or_none(summary.active.as_ref(), |active| {
        format!(
            "{} · {}",
            revision_name(active.revision_number, active.selection.revision(), style),
            release_name(active.release_sequence, &active.release_version)
        )
    })
}

/// Why the last Promote did not finish, in which phase and operation.
fn attention(attention: &Attention, style: &Style<'_>) -> String {
    format!(
        "{} (while {}, {})",
        attention.reason(),
        attention.phase(),
        style.id(attention.operation())
    )
}

/// What is installed now, and whether it became ready.
fn installed(summary: &vsdeploy_protocol::InstallationSummary, style: &Style<'_>) -> String {
    let active = running(summary, style);
    if summary.attention.as_ref().is_some_and(Attention::not_ready) {
        format!("{active}, which did not become ready")
    } else {
        active
    }
}

fn installation_head(detail: &InstallationDetail, style: &Style<'_>) -> String {
    let summary = &detail.summary;
    let header = format!(
        "Installation {}  {}{}",
        summary.name,
        style.id(summary.id),
        style.header_target()
    );
    let wanted = super::lists::wanted(summary);
    let mut rows = vec![
        ("active", installed(summary, style)),
        (
            "state",
            detail.runtime.as_ref().map_or_else(
                || "not observed".to_owned(),
                |runtime| State::of(summary, runtime).line(style.color),
            ),
        ),
        (
            "wanted",
            summary.since.map_or_else(
                || wanted.to_owned(),
                |since| format!("{wanted} {}", time(since, style)),
            ),
        ),
    ];
    if let Some(selection) = summary.prepared {
        rows.push(("prepared", format!("Plan {}", style.id(selection.plan()))));
    }
    let settings = settings(&detail.settings);
    if !settings.is_empty() {
        let mut config = joined(settings);
        let runs = summary
            .active
            .as_ref()
            .map(|active| active.selection.revision());
        // The values are the newest Revision's, which may not run.
        if let (Some(runs), Some(newest)) = (runs, &detail.latest_revision)
            && runs != newest.id
        {
            config = format!("{config} (of Revision {}, not deployed)", newest.number);
        }
        rows.push(("config", config));
    }
    if let Some(revision) = &detail.latest_revision {
        rows.push(("latest", revision_name(revision.number, revision.id, style)));
    }
    if let Some(reason) = &summary.attention {
        rows.push(("attention", attention(reason, style)));
    }
    rows.extend(detail.runtime.iter().flat_map(instance_rows));
    if let Some(at) = summary.created_at {
        rows.push(("created", made(detail.created_by, at, style)));
    }
    fields(header, &rows)
}

/// What was observed of the instance as a whole.
fn instance_rows(runtime: &RuntimeView) -> Vec<(&'static str, String)> {
    let RuntimeView::Observed {
        autostart,
        isolated,
        unread,
        ..
    } = runtime
    else {
        return Vec::new();
    };
    let autostart = if *autostart { "yes" } else { "no" };
    let open = (*isolated == Some(false)).then(|| {
        let text =
            "open to other Installations by address, as before 0.9.0; `vsd restart` closes it";
        ("network", text.to_owned())
    });
    let unread = unread.as_ref().map(|reason| {
        let text = format!("some of this could not be read: {reason}");
        ("unknown", text)
    });
    [("autostart", autostart.to_owned())]
        .into_iter()
        .chain(open)
        .chain(unread)
        .collect()
}

/// The services of `installation show`, for a test of their forms.
#[cfg(test)]
pub(super) fn runtime_text(runtime: &RuntimeView, style: &Style<'_>) -> Result<String> {
    runtime_table(runtime, style)
}

type ServiceRow<'a> = (&'a vsdeploy_domain::LogicalName, &'a ServiceView);

/// Where the services' table has `PORTS`.
const PORTS_COLUMN: usize = 5;

pub(super) fn runtime_table(runtime: &RuntimeView, style: &Style<'_>) -> Result<String> {
    let services = match runtime {
        RuntimeView::NothingActive => return Ok("Nothing runs yet.".to_owned()),
        RuntimeView::Unavailable { reason } => {
            return Ok(format!("The runtime could not be observed: {reason}"));
        }
        RuntimeView::Observed { services, .. } => services,
    };
    let rows: Vec<_> = services.iter().collect();
    let mut columns: Vec<Column<ServiceRow<'_>>> = vec![
        text("SERVICE", |row, _| row.0.to_string()),
        text("STATE", |row, _| run_state(row.1.state).to_owned()),
        text("HEALTH", |row, _| {
            or_none(row.1.facts.health, |health| health_word(health).to_owned())
        }),
        text("RESTARTS", |row, _| {
            or_none(row.1.facts.restarts, |count| count.to_string())
        }),
        text("STARTED", |row, style| {
            or_none(row.1.facts.started_at, |at| time(at, style))
        }),
        text("PORTS", |row, _| {
            joined(
                row.1
                    .ports
                    .iter()
                    .map(|port| format!("{}->{}", port.binding, port.port)),
            )
        }),
        wide("CURRENT", |row, _| {
            or_none(row.1.current, |current| {
                if current { "yes" } else { "no" }.to_owned()
            })
        }),
        wide("ON CHANGE", |row, _| on_change(row.1.on_change).to_owned()),
        wide("MEMORY", |row, _| {
            or_none(row.1.facts.memory_bytes, |bytes| {
                format!("{} MiB", bytes.div_ceil(1024 * 1024))
            })
        }),
        wide("TASKS", |row, _| {
            or_none(row.1.facts.tasks, |tasks| tasks.to_string())
        }),
        wide("LAST EXIT", |row, _| {
            or_none(row.1.facts.last_exit, exit_words)
        }),
    ];
    // Most Installations join no network of the Store.
    if services
        .values()
        .any(|service| !service.networks.is_empty())
    {
        columns.insert(PORTS_COLUMN + 1, text("NETWORKS", |row, _| networks(row.1)));
    }
    let notes = service_notes(services);
    let table = table(&rows, &columns, style)?;
    Ok(if notes.is_empty() {
        table
    } else {
        format!("{table}\n{}", notes.join("\n"))
    })
}

/// How a run ended, after the name of its service.
pub(super) fn exit_sentence(exit: LastExit) -> String {
    match exit {
        LastExit::Exited { code } => format!("exited with {code}"),
        LastExit::OutOfMemory => "was killed for its memory limit".to_owned(),
        LastExit::Killed => "was killed by a signal".to_owned(),
        LastExit::TimedOut => "timed out".to_owned(),
    }
}

/// How a run ended, in a few words.
fn exit_words(exit: LastExit) -> String {
    match exit {
        LastExit::Exited { code } => format!("exited {code}"),
        LastExit::OutOfMemory => "out of memory".to_owned(),
        LastExit::Killed => "killed".to_owned(),
        LastExit::TimedOut => "timed out".to_owned(),
    }
}

/// A line under the services for what went wrong with one (D26): a health
/// check that does not pass, with what it printed, and a last run that
/// ended badly.
fn service_notes(
    services: &std::collections::BTreeMap<vsdeploy_domain::LogicalName, ServiceView>,
) -> Vec<String> {
    let mut notes = Vec::new();
    for (name, service) in services {
        let facts = &service.facts;
        if let Some(check) = facts.last_check.as_ref().filter(|check| !check.passed()) {
            let streak = facts
                .failing_streak
                .filter(|streak| *streak > 1)
                .map_or_else(String::new, |streak| format!(", {streak} in a row"));
            let output = if check.output.is_empty() {
                String::new()
            } else {
                format!(": {}", check.output)
            };
            notes.push(format!(
                "{name}: the health check failed (exit {}{streak}){output}",
                check.exit_code
            ));
        }
        if let Some(exit) = facts.last_exit {
            notes.push(format!("{name}: its last run {}", exit_sentence(exit)));
        }
    }
    notes
}

pub(super) fn run_state(state: RunState) -> &'static str {
    match state {
        RunState::Running => "running",
        RunState::Starting => "starting",
        RunState::Stopping => "stopping",
        RunState::Stopped => "stopped",
        RunState::Failed => "failed",
        RunState::Absent => "absent",
        RunState::Unknown => "unknown",
    }
}

pub(super) fn health_word(health: Health) -> &'static str {
    match health {
        Health::Healthy => "healthy",
        Health::Unhealthy => "unhealthy",
        Health::Starting => "starting",
    }
}

fn resources(detail: &InstallationDetail, style: &Style<'_>) -> Result<String> {
    if detail.resources.is_empty() {
        return Ok(String::new());
    }
    let rows: Vec<_> = detail.resources.iter().collect();
    // The backend's name of a volume is for its own tools.
    let columns: &[Column<(&vsdeploy_domain::LogicalName, &ResourceView)>] = &[
        text("RESOURCE", |row, _| row.0.to_string()),
        text("STORAGE", |row, _| storage(&row.1.storage).to_owned()),
        text("STATE", |row, _| match &row.1.state {
            ResourceState::Reserved => "reserved".to_owned(),
            ResourceState::Creating { .. } => "creating".to_owned(),
            ResourceState::Created { .. } => "created".to_owned(),
        }),
        wide("NATIVE NAME", |row, _| match &row.1.state {
            ResourceState::Created { native } => native.to_string(),
            ResourceState::Reserved | ResourceState::Creating { .. } => NONE.to_owned(),
        }),
    ];
    table(&rows, columns, style)
}

/// What a Revision changed against its base.
fn changed(changes: &ConfigChanges, style: &Style<'_>) -> String {
    let mut parts = vec![format!("against {}", style.id(changes.base))];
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
        parts.push(format!("Release {} before", changes.release_before));
    }
    parts.extend(changes.settings.iter().map(super::operations::difference));
    parts.join(", ")
}

pub(super) fn revision(entry: &RevisionEntry, style: &Style<'_>) -> String {
    let revision = &entry.revision;
    let header = format!(
        "Revision {}  {}{}",
        revision.number,
        style.id(revision.id),
        style.header_target()
    );
    let changes = or_none(entry.changes.as_ref(), |changes| changed(changes, style));
    let ports = revision
        .settings
        .ports()
        .iter()
        .flat_map(|(service, ports)| {
            ports
                .iter()
                .map(move |(port, binding)| format!("{service}.{port} on {binding}"))
        });
    fields(
        header,
        &[
            (
                "release",
                release_name(entry.release_sequence, &entry.release_version),
            ),
            (
                "created",
                made(revision.created_by, revision.created_at, style),
            ),
            ("status", standing(entry)),
            ("configs", joined(&revision.configs)),
            ("ports", joined(ports)),
            ("networks", joined(connections(&revision.settings))),
            ("changes", changes),
        ],
    )
}

pub(super) fn store(answer: &StoreAnswer) -> String {
    let store = &answer.store;
    let head = fields(
        format!("Store {}  {}  on {}", store.name, store.id, answer.target),
        &[
            ("backend", store.backend.key().to_owned()),
            ("schema", store.schema.to_string()),
        ],
    );
    format!(
        "{head}\n\nThe Remote profile's entry for it:\n\n{}",
        answer.profile_entry
    )
}

pub(super) fn server(installed: &Installation) -> String {
    let build = |version: &String, protocol| {
        ServerBuild {
            version: version.clone(),
            protocol,
        }
        .to_string()
    };
    let head = fields(
        format!(
            "vsd-server {} uploaded to {}",
            build(&installed.version, Some(installed.protocol)),
            installed.uploaded
        ),
        &[
            ("sha256", installed.sha256.to_string()),
            (
                "before",
                or_none(installed.installed_version.as_ref(), |version| {
                    build(version, installed.installed_protocol)
                }),
            ),
        ],
    );
    let mut parts = vec![head];
    if installed.commands.is_empty() {
        parts.push("Nothing for an administrator to do: this build is installed.".to_owned());
    } else {
        let commands: Vec<String> = installed
            .commands
            .iter()
            .map(|command| format!("  {command}"))
            .collect();
        parts.push(format!(
            "An administrator runs, in this order:\n\n{}",
            commands.join("\n")
        ));
    }
    if !installed.in_place.is_empty() {
        let lines: Vec<String> = installed
            .in_place
            .iter()
            .map(|fact| format!("  {fact}"))
            .collect();
        parts.push(format!("Already in place:\n\n{}", lines.join("\n")));
    }
    parts.join("\n\n")
}

pub(super) fn pruned<Id: std::fmt::Display + Copy + PartialEq>(
    pruned: &Pruned<Id>,
    what: &str,
    style: &Style<'_>,
) -> String {
    let retention = &pruned.retention;
    let size = |items: usize| u64::try_from(items).unwrap_or(u64::MAX);
    let kept = count(size(retention.kept.len()), what);
    let gone = count(size(retention.removed.len()), what);
    // One line per entry, so a long prune stays readable and greppable.
    let line = |id: &Id, reason: bool| {
        let described = pruned.describe(id);
        let mut parts = Vec::new();
        parts.extend(described.map(short_name));
        if reason {
            parts.push(kept_because(described));
        }
        if style.wide || parts.is_empty() {
            parts.push(style.id(*id));
        }
        format!("  {}", parts.join("  "))
    };
    let (removed_head, kept_head) = match (retention.removed.is_empty(), pruned.applied) {
        (true, _) if all_used(pruned) => (
            None,
            format!("Nothing to remove: Revisions still use {}", all(&kept)),
        ),
        (true, _) => (None, format!("Nothing to remove; keeps {kept}:")),
        (false, true) => (
            Some(format!("Removed {gone}, oldest first:")),
            format!("Kept {kept}:"),
        ),
        (false, false) => (
            Some(format!("Would remove {gone}, oldest first:")),
            format!("Keeps {kept}:"),
        ),
    };
    let mut lines: Vec<String> = Vec::new();
    if let Some(head) = removed_head {
        lines.push(head);
        lines.extend(retention.removed.iter().map(|id| line(id, false)));
    }
    if !retention.kept.is_empty() || lines.is_empty() {
        lines.push(kept_head);
        lines.extend(retention.kept.iter().map(|id| line(id, true)));
    }
    if retention.removed.is_empty()
        && all_used(pruned)
        && let commands = old_revisions(pruned)
        && !commands.is_empty()
    {
        lines.push("To free some, remove old Revisions first:".to_owned());
        lines.extend(commands);
    }
    lines.join("\n")
}

/// "all 4 Releases", "1 Release".
fn all(kept: &str) -> String {
    if kept.starts_with("1 ") {
        kept.to_owned()
    } else {
        format!("all {kept}")
    }
}

/// Whether Revisions hold everything there is, so `--keep` decides nothing.
fn all_used<Id: PartialEq>(pruned: &Pruned<Id>) -> bool {
    let mut kept = pruned.retention.kept.iter().peekable();
    kept.peek().is_some()
        && kept.all(|id| pruned.describe(id).and_then(Described::held) == Some(Held::Used))
}

/// The command that removes the old Revisions of each Installation with two
/// Releases or more that only old Revisions use: it keeps one of them, so at
/// least one Release gets free.
fn old_revisions<Id: PartialEq>(pruned: &Pruned<Id>) -> Vec<String> {
    let mut releases: std::collections::BTreeMap<_, usize> = std::collections::BTreeMap::new();
    for (_, described) in &pruned.described {
        if let Described::Release { used_by, .. } = described
            && used_by
                .iter()
                .all(|used| used.how == ReleaseUseKind::Revision)
        {
            for used in used_by {
                *releases.entry(&used.name).or_default() += 1;
            }
        }
    }
    let many = releases.into_iter().filter(|(_, count)| *count > 1);
    many.map(|(name, _)| {
        let on = super::advice::scope(&InstallationOn {
            target: pruned.target.clone(),
            project: pruned.project.clone(),
            name: name.clone(),
        });
        format!("  vsd revision prune --keep 1 {on}")
    })
    .collect()
}

/// Why a prune keeps an entry: what protects it, or the `--keep` count.
pub(crate) fn kept_because(described: Option<&Described>) -> String {
    if let Some(Described::Release { used_by, .. }) = described
        && !used_by.is_empty()
    {
        let users: Vec<String> = used_by.iter().map(user).collect();
        return users.join("; ");
    }
    match described.and_then(Described::held) {
        Some(Held::Active) => "active",
        Some(Held::Prepared) => "prepared",
        Some(Held::Used) => "used by a Revision",
        None => "within --keep",
    }
    .to_owned()
}

/// "production #5, #7": the Revisions of an Installation that use a Release.
fn user(used: &ReleaseUse) -> String {
    format!("{} {}", used.name, joined(&used.revisions))
}

/// What a configuration is missing or gets wrong, one line each.
fn configuration(report: &ConfigurationReport) -> Vec<(&'static str, String)> {
    let mut rows = vec![("manifest", report.status.to_string())];
    rows.extend(
        report
            .missing
            .iter()
            .map(|field| ("missing", field.clone())),
    );
    let problems = report.problems.iter().map(|text| ("problem", text));
    let advice = report.advice.iter().map(|text| ("warning", text));
    rows.extend(
        problems
            .chain(advice)
            .map(|(label, text)| (label, text.clone())),
    );
    rows
}

pub(super) fn initialization(done: &Initialization) -> String {
    let what = match done.status {
        InitializationStatus::Initialized => "initialized",
        InitializationStatus::AlreadyInitialized => "already initialized",
        InitializationStatus::CompletedPartial => "completed",
    };
    let mut rows = vec![("id", done.project_id.to_string())];
    rows.extend(configuration(&done.configuration));
    let next = if done.configuration.status == ConfigurationStatus::Configured {
        "Next: vsd context use REMOTE/STORE, then vsd release publish"
    } else {
        "Next: complete deploy/project.toml, then vsd project check"
    };
    format!(
        "{}\n{next}",
        fields(format!("Project {} {what}", done.name), &rows)
    )
}

/// `project files`: one path per line.
pub(super) fn files(inspection: &Inspection) -> String {
    let files: Vec<String> = inspection.files.iter().map(ToString::to_string).collect();
    files.join("\n")
}

pub(super) fn inspection(inspection: &Inspection) -> String {
    let mut rows = vec![
        ("id", inspection.project_id.to_string()),
        (
            "version",
            or_none(inspection.application_version.as_ref(), Clone::clone),
        ),
        ("files", inspection.files.len().to_string()),
        (
            "revision",
            or_none(inspection.revision.as_ref(), Clone::clone),
        ),
    ];
    rows.extend(configuration(&inspection.configuration));
    fields(
        format!("Project {} is ready to publish", inspection.name),
        &rows,
    )
}

pub(super) fn config_init(view: &ConfigInitView, style: &Style<'_>) -> String {
    format!(
        "{}\nNext: vsd config edit, then vsd config push",
        fields(
            format!("Configuration copy at {}", view.directory.display()),
            &[
                ("release", style.id(view.release)),
                ("written", joined(&view.written)),
                ("kept", joined(&view.kept)),
            ],
        )
    )
}

pub(super) fn config_pull(view: &ConfigPullView, style: &Style<'_>) -> String {
    fields(
        format!(
            "Revision {} pulled into {}",
            style.id(view.revision),
            view.directory.display()
        ),
        &[
            ("release", style.id(view.release)),
            ("files", joined(&view.files)),
            ("base", format!("Revision {}", view.base)),
        ],
    )
}

/// An edit, and the push that followed it with `--push`.
fn edited(path: &std::path::Path, differs: bool, pushed: Option<String>) -> String {
    let edited = format!(
        "Edited {}{}",
        path.display(),
        if differs {
            "; it differs from the pushed Revision"
        } else {
            ""
        }
    );
    match pushed {
        Some(line) => format!("{edited}\n{line}"),
        None => format!("{edited}\nNext: vsd config push"),
    }
}

pub(super) fn config_edit(view: &ConfigEditView, push: Option<String>) -> String {
    edited(&view.path, view.differs_from_pushed, push)
}

/// Where an operation got: its state, and its reason or its result.
fn state_rows(
    view: &vsdeploy_protocol::OperationView,
    style: &Style<'_>,
) -> Vec<(&'static str, String)> {
    let phase = |phase: &Option<vsdeploy_domain::operation::Phase>| {
        phase.map_or(String::new(), |phase| format!(" while {phase}"))
    };
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    match &view.state {
        OperationState::Accepted => rows.push(("state", "accepted, not started yet".to_owned())),
        OperationState::Running { phase } => rows.push(("state", format!("running: {phase}"))),
        OperationState::Succeeded { .. } => {
            rows.push(("state", super::lists::state(&view.state)));
            rows.push(("result", super::operations::line(view, style)));
        }
        OperationState::Failed {
            phase: at,
            error,
            remedy,
            ..
        } => {
            rows.push(("state", format!("failed{}", phase(at))));
            rows.push(("reason", error.to_string()));
            let place = style.target.map_or_else(
                || Place::new(None, view.installation_name.as_ref()),
                |target| Place::of(target, view),
            );
            let remedy = remedy.iter();
            rows.extend(remedy.flat_map(|remedy| super::remedy::lines(remedy, &place)));
        }
        OperationState::Interrupted { phase: at } => {
            rows.push(("state", format!("interrupted{}", phase(at))));
            rows.push((
                "reason",
                "the server stopped while it ran; check what runs".to_owned(),
            ));
        }
        OperationState::Unknown { phase: at } => {
            rows.push(("state", format!("unknown outcome{}", phase(at))));
            rows.push((
                "reason",
                "an I/O error came while its result was written".to_owned(),
            ));
        }
    }
    rows
}

/// `operation show`: what the operation is, where it got and, once it
/// succeeded, what it did; whether this machine sent it.
pub(super) fn operation(
    view: &vsdeploy_protocol::OperationView,
    target: &vsdeploy_workspace::target::Target,
    sent_here: bool,
    style: &Style<'_>,
) -> String {
    let header = format!(
        "Operation {}  {}",
        style.id(view.operation),
        vsdeploy_workspace::operations::description(view, target)
    );
    let mut rows = state_rows(view, style);
    rows.push(("accepted", time(view.accepted_at, style)));
    if let Some(finished) = view.finished_at {
        let took = super::table::took(view.accepted_at, Some(finished));
        rows.push((
            "finished",
            format!("{}, took {took}", time(finished, style)),
        ));
    }
    if let Some(cancel) = &view.cancel {
        rows.push((
            "cancel",
            format!(
                "requested by {} {}",
                style.id(cancel.by),
                time(cancel.at, style)
            ),
        ));
    }
    let sent = if sent_here {
        "here: this machine holds its ticket"
    } else {
        "elsewhere: no ticket on this machine"
    };
    rows.push(("sent from", sent.to_owned()));
    rows.push(("server", view.server_version.to_string()));
    rows.push((
        "log",
        format!("vsd operation log {}", style.id(view.operation)),
    ));
    // A Check lists its checks as the command did (D40).
    let checks = super::operations::check_lines(view);
    let checks = if checks.is_empty() {
        String::new()
    } else {
        format!("Checks\n{}", checks.join("\n"))
    };
    let symptoms = if let OperationState::Failed { symptoms, .. } = &view.state {
        super::symptoms::quoted(symptoms, "").join("\n")
    } else {
        String::new()
    };
    let notices = super::operations::notice_lines(view).join("\n");
    sections(vec![fields(header, &rows), symptoms, notices, checks])
}

/// "4 (1.0.0)" of a Release, "#3" of a Revision: the number a person knows.
fn short_name(described: &Described) -> String {
    match described {
        Described::Release {
            sequence, version, ..
        } => format!("{sequence} ({version})"),
        Described::Revision { number, .. } => number.to_string(),
    }
}

/// One entry of a prune for its confirmation: "Release 4 (1.0.0), published
/// 3 days ago".
pub(crate) fn described(described: &Described, style: &Style<'_>) -> String {
    match described {
        Described::Release {
            sequence,
            version,
            created_at,
            ..
        } => format!(
            "{}, published {}",
            release_name(*sequence, version),
            time(*created_at, style)
        ),
        Described::Revision {
            number,
            release_sequence,
            release_version,
            created_at,
            ..
        } => format!(
            "Revision {number} · {}, created {}",
            release_name(*release_sequence, release_version),
            time(*created_at, style)
        ),
    }
}
