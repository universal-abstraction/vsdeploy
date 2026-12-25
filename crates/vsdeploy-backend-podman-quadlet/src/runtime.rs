//! Lifecycle and volumes of an Installation (B8). Every call makes the native
//! state what was asked and is safe to repeat; `start` never stops anything.
use crate::{
    native::{INSTALLATION_LABEL, Native, RESOURCE_LABEL, STORE_LABEL},
    render::NativePlan,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    time::Duration,
};
use vsdeploy_backend::{
    BackendError, Completed, ConfigFile, NativeCommand, RunError, VolumeRef, Work,
};
use vsdeploy_domain::{
    Digest, InstallationId, InstanceIndex, LogicalName, plan::Plan, resource::NativeIdentity,
};

/// How long a service without a health check must keep running.
const SETTLE: Duration = Duration::from_secs(10);

/// Run `command`; a cancellation stays a cancellation, a start failure fails `action`.
pub(crate) fn run(
    work: &mut dyn Work,
    command: &NativeCommand,
    action: &str,
) -> Result<Completed, BackendError> {
    work.run(command).map_err(|error| match error {
        RunError::Cancelled => BackendError::Cancelled,
        other @ (RunError::TimedOut | RunError::Start(_) | RunError::OutputTooLarge) => {
            BackendError::failed(format!("{action}: {other}"))
        }
    })
}

/// Run `command` and require exit 0.
pub(crate) fn succeed(
    work: &mut dyn Work,
    command: &NativeCommand,
    action: &str,
) -> Result<Completed, BackendError> {
    let completed = run(work, command, action)?;
    if !completed.success() {
        return Err(BackendError::failed(action));
    }
    Ok(completed)
}

fn io(action: &str) -> impl Fn(std::io::Error) -> BackendError + '_ {
    move |error| BackendError::failed(format!("{action}: {error}"))
}

fn private_dir(path: &Path) -> Result<(), BackendError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(io("cannot create a native directory"))
}

/// The extension of a private file while it is written.
const UNFINISHED: &str = "vsdeploy-new";

/// Write `bytes` to `path` as a new private file, through a temporary name
/// that does not outlive a failure.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), BackendError> {
    let temporary = path.with_extension(UNFINISHED);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    written.map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        io("cannot write a native file")(error)
    })
}

/// Make the configuration files a Plan mounts exist; present ones stay.
pub(crate) fn write_configs(
    native: &Native,
    installation: InstallationId,
    configs: &[ConfigFile<'_>],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let directory = native.config_dir(installation);
    private_dir(&directory)?;
    for config in configs {
        let path = directory.join(config.keyed.to_string());
        if !path.exists() {
            write_private(&path, config.bytes)?;
            work.note(&format!(
                "wrote configuration file {} ({})",
                path.display(),
                config.name
            ));
        }
    }
    Ok(())
}

/// Remove the configuration files of an Installation whose keyed names are
/// not in `keep`, and those a killed worker left unfinished; files that are
/// not keyed names are not vsd's and stay.
pub(crate) fn retain_configs(
    native: &Native,
    installation: InstallationId,
    keep: &BTreeSet<Digest>,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let directory = native.config_dir(installation);
    let stale = names_in(&directory, |name| {
        let (keyed, unfinished) = match name.split_once('.') {
            Some((keyed, UNFINISHED)) => (keyed, true),
            Some(_) | None => (name, false),
        };
        keyed
            .parse::<Digest>()
            .is_ok_and(|keyed| unfinished || !keep.contains(&keyed))
    })?;
    for name in stale {
        remove_path(&directory.join(name), work)?;
    }
    Ok(())
}

/// The systemd unit Quadlet generates for a file of the unit directory.
fn unit_of(file: &str) -> Option<String> {
    if let Some(stem) = file.strip_suffix(".container") {
        return Some(format!("{stem}.service"));
    }
    file.strip_suffix(".network")
        .map(|stem| format!("{stem}-network.service"))
}

/// The named properties of one unit, as `systemctl show` reported them.
#[derive(Debug)]
pub(crate) struct Shown(BTreeMap<String, String>);
impl Shown {
    /// The property's value; empty when systemd did not report it.
    pub(crate) fn get(&self, property: &str) -> &str {
        self.0.get(property).map_or("", String::as_str)
    }
}

/// `properties` of each unit, in order, from one `systemctl --user show`.
/// Without `--value` systemd names every value and puts an empty line between
/// units, so one unit and many parse alike. An answer of another shape is
/// written to the operation log before the step fails.
pub(crate) fn show(
    native: &Native,
    units: &[String],
    properties: &[&str],
    work: &mut dyn Work,
) -> Result<Vec<Shown>, BackendError> {
    if units.is_empty() {
        // Without units, `systemctl show` describes the manager itself.
        return Ok(Vec::new());
    }
    let command = native
        .systemctl()
        .arg("show")
        .arg(format!("--property={}", properties.join(",")))
        .args(units.iter().cloned())
        .capture_output();
    let completed = succeed(work, &command, "systemctl show")?;
    let text = String::from_utf8_lossy(&completed.output);
    if let Some(shown) = parse_show(&text, units.len()) {
        return Ok(shown);
    }
    work.note(&format!(
        "systemctl show answered for {} units: {text:?}",
        units.len()
    ));
    Err(BackendError::failed("reading the answer of systemctl show"))
}

/// One `KEY=VALUE` block per unit, blocks separated by an empty line.
fn parse_show(text: &str, units: usize) -> Option<Vec<Shown>> {
    let shown = text
        .split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            block
                .lines()
                .map(|line| {
                    line.split_once('=')
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                })
                .collect::<Option<BTreeMap<_, _>>>()
                .map(Shown)
        })
        .collect::<Option<Vec<_>>>()?;
    (shown.len() == units).then_some(shown)
}

pub(crate) fn running(state: &str) -> bool {
    matches!(
        state,
        "active" | "activating" | "deactivating" | "reloading"
    )
}

pub(crate) fn start(
    native: &Native,
    plan: &Plan,
    configs: &[ConfigFile<'_>],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let units = NativePlan::of(plan)?;
    write_configs(native, plan.installation_id(), configs, work)?;
    install(native, plan, &units, work)?;
    let names = units.units();
    forget_failures(native, &names, work)?;
    let timeout = units
        .services
        .values()
        .map(|service| service.start_timeout)
        .max()
        .unwrap_or(120)
        + 60;
    let command = native
        .systemctl()
        .arg("start")
        .args(names)
        .timeout(Duration::from_secs(timeout));
    if !run(work, &command, "systemctl start")?.success() {
        return Err(not_started(native, &units, work));
    }
    Ok(())
}

/// Let `start` try again units that failed or that systemd is restarting: it
/// counts their earlier starts and refuses one more soon after them.
fn forget_failures(
    native: &Native,
    names: &[String],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let shown = show(native, names, &["ActiveState"], work)?;
    let failing: Vec<String> = names
        .iter()
        .zip(&shown)
        .filter(|(_, unit)| matches!(unit.get("ActiveState"), "failed" | "activating"))
        .map(|(name, _)| name.clone())
        .collect();
    if failing.is_empty() {
        return Ok(());
    }
    let command = native.systemctl().arg("reset-failed").args(failing);
    succeed(work, &command, "systemctl reset-failed")?;
    Ok(())
}

/// Why `systemctl start` failed, naming each service that is not active,
/// with the last lines of their log.
fn not_started(native: &Native, units: &NativePlan, work: &mut dyn Work) -> BackendError {
    let names: Vec<String> = units.services.values().map(|s| s.unit.clone()).collect();
    let down: Vec<(&LogicalName, String)> = show(native, &names, &["ActiveState"], work)
        .map_or_default(|shown| {
            units
                .services
                .keys()
                .zip(&shown)
                .filter(|(_, unit)| unit.get("ActiveState") != "active")
                .map(|(name, unit)| (name, unit.get("ActiveState").to_owned()))
                .collect()
        });
    let described: Vec<String> = down
        .iter()
        .map(|(name, state)| format!("{name} ({state})"))
        .collect();
    let subject = match described.as_slice() {
        [] => "a service".to_owned(),
        [one] => format!("service {one}"),
        several => format!("services {}", several.join(", ")),
    };
    let failed: Vec<&LogicalName> = down.iter().map(|(name, _)| *name).collect();
    BackendError::not_ready(format!(
        "{subject} did not start or become healthy; see `vsd logs`{}",
        log_tail(native, units, &failed, work)
    ))
}

/// How many of the last log lines a readiness error carries.
const TAIL_LINES: usize = 3;
/// The most characters one of those lines keeps.
const TAIL_LINE_CHARS: usize = 160;

/// `; last log lines: …` with the newest messages of `failed` (their
/// output and what went wrong), on one line, for a readiness error; empty
/// when there is nothing to read or the journal cannot be read: the error
/// itself must never be lost to it.
fn log_tail(
    native: &Native,
    units: &NativePlan,
    failed: &[&LogicalName],
    work: &mut dyn Work,
) -> String {
    let services: BTreeMap<&LogicalName, &crate::render::NativeService> = units
        .services
        .iter()
        .filter(|(name, _)| failed.is_empty() || failed.contains(name))
        .collect();
    let filter = vsdeploy_domain::logs::LogFilter {
        sources: vsdeploy_domain::logs::LogSources::default(),
        since: None,
        until: None,
        grep: None,
    };
    let command = crate::journal::selection(&services, &filter)
        .into_iter()
        .fold(native.journalctl(), NativeCommand::arg)
        .args(["--output=json", "--all", &format!("--lines={TAIL_LINES}")])
        .timeout(Duration::from_secs(10))
        .capture_tail();
    let Ok(completed) = work.run(&command) else {
        return String::new();
    };
    if !completed.success() {
        return String::new();
    }
    let text = crate::journal::lines(&completed.output, &services, false);
    let messages: Vec<String> = String::from_utf8_lossy(&text)
        .lines()
        // `TIME SERVICE MESSAGE`: the message, with the service when several
        // failed.
        .filter_map(|line| line.split_once(' ').map(|(_, rest)| rest))
        .map(|rest| {
            let shown = if services.len() > 1 {
                rest
            } else {
                rest.split_once(' ').map_or(rest, |(_, message)| message)
            };
            shortened(shown.trim())
        })
        .filter(|message| !message.is_empty())
        .collect();
    if messages.is_empty() {
        return String::new();
    }
    format!("; last log lines: {}", messages.join(" | "))
}

fn shortened(line: &str) -> String {
    if line.chars().count() <= TAIL_LINE_CHARS {
        return line.to_owned();
    }
    let kept: String = line.chars().take(TAIL_LINE_CHARS).collect();
    format!("{kept}…")
}

/// Make the unit directory exactly the Plan's files and write its target;
/// refuse to change or remove a file whose unit runs. An unchanged service
/// renders a byte-identical unit in every Release (D22), so it is not touched.
fn install(
    native: &Native,
    plan: &Plan,
    units: &NativePlan,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let directory = native.unit_dir(plan.installation_id());
    private_dir(&directory)?;
    let changes = unit_changes(&directory, units)?;
    let touched: Vec<String> = changes.keys().filter_map(|file| unit_of(file)).collect();
    let states = show(native, &touched, &["ActiveState"], work)?;
    if let Some((unit, _)) = touched
        .iter()
        .zip(&states)
        .find(|(_, shown)| running(shown.get("ActiveState")))
    {
        return Err(BackendError::refused(format!(
            "{unit} runs and its definition would change; stop it first"
        )));
    }
    for (name, text) in &changes {
        let path = directory.join(name);
        match text {
            Some(text) => write_private(&path, text.as_bytes())?,
            None => std::fs::remove_file(&path).map_err(io("cannot remove a unit file"))?,
        }
        work.note(&format!(
            "{} {}",
            if text.is_some() { "wrote" } else { "removed" },
            path.display()
        ));
    }
    let systemd = native.systemd_dir();
    private_dir(&systemd)?;
    let target = systemd.join(native.target(plan.installation_id(), plan.instance()));
    if std::fs::read_to_string(&target).ok().as_deref() != Some(units.target.as_str()) {
        write_private(&target, units.target.as_bytes())?;
        work.note(&format!("wrote {}", target.display()));
    }
    succeed(
        work,
        &native.systemctl().arg("daemon-reload"),
        "systemctl daemon-reload",
    )?;
    Ok(())
}

/// The unit files that differ from the Plan's: the new text, or `None` for a
/// file the Plan no longer has.
fn unit_changes<'a>(
    directory: &Path,
    units: &'a NativePlan,
) -> Result<BTreeMap<String, Option<&'a String>>, BackendError> {
    let mut changes = BTreeMap::new();
    for entry in std::fs::read_dir(directory).map_err(io("cannot read the unit directory"))? {
        let entry = entry.map_err(io("cannot read the unit directory"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let current = std::fs::read_to_string(entry.path()).ok();
        match units.units.get(&name) {
            Some(text) if current.as_ref() == Some(text) => {}
            other => {
                changes.insert(name, other);
            }
        }
    }
    for (name, text) in &units.units {
        if !directory.join(name).exists() {
            changes.insert(name.clone(), Some(text));
        }
    }
    Ok(changes)
}

pub(crate) fn stop(
    native: &Native,
    plan: &Plan,
    services: &BTreeSet<LogicalName>,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let units = NativePlan::of(plan)?;
    let names = units.units_of(services);
    if names.is_empty() {
        return Ok(());
    }
    let timeout = units
        .services
        .values()
        .map(|service| service.stop_timeout)
        .max()
        .unwrap_or(40)
        + 30;
    stop_units(native, &names, Duration::from_secs(timeout), work)?;
    clear_failed(native, &names, work)
}

/// Stop `names`. systemd answers with an error for a unit it does not know,
/// such as one whose file it never read or Quadlet now refuses, also when it
/// stopped the others; a unit it does not run is stopped as asked.
fn stop_units(
    native: &Native,
    names: &[String],
    timeout: Duration,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let command = native
        .systemctl()
        .arg("stop")
        .args(names.iter().cloned())
        .timeout(timeout);
    if run(work, &command, "systemctl stop")?.success() {
        return Ok(());
    }
    let shown = show(native, names, &["ActiveState"], work)?;
    let left: Vec<&str> = names
        .iter()
        .zip(&shown)
        .filter(|(_, unit)| running(unit.get("ActiveState")))
        .map(|(name, _)| name.as_str())
        .collect();
    if left.is_empty() {
        work.note("systemctl stop failed, and nothing it was asked to stop runs");
        return Ok(());
    }
    Err(BackendError::failed(format!(
        "systemctl stop: {} still runs",
        left.join(", ")
    )))
}

/// A service that did not end on its stop signal within its grace period
/// was killed, and systemd marks its unit failed; it was stopped as asked,
/// so the mark is cleared and the operation log keeps how it ended.
fn clear_failed(
    native: &Native,
    names: &[String],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let shown = show(
        native,
        names,
        &["ActiveState", "Result", "ExecMainStatus"],
        work,
    )?;
    let failed: Vec<String> = names
        .iter()
        .zip(&shown)
        .filter(|(_, unit)| unit.get("ActiveState") == "failed")
        .map(|(name, unit)| {
            work.note(&format!(
                "{name} was stopped and ended with result {}, status {} (137: killed after its stop grace period); its failed mark is cleared",
                unit.get("Result"),
                unit.get("ExecMainStatus")
            ));
            name.clone()
        })
        .collect();
    if failed.is_empty() {
        return Ok(());
    }
    let command = native.systemctl().arg("reset-failed").args(failed);
    succeed(work, &command, "systemctl reset-failed")?;
    Ok(())
}

/// Healthy services were healthy when `start` returned; the others must keep
/// running without a restart for [`SETTLE`].
pub(crate) fn ready(native: &Native, plan: &Plan, work: &mut dyn Work) -> Result<(), BackendError> {
    let units = NativePlan::of(plan)?;
    let names: Vec<String> = units.services.values().map(|s| s.unit.clone()).collect();
    let properties = ["ActiveState", "NRestarts"];
    let before = show(native, &names, &properties, work)?;
    let unchecked = units.services.values().any(|service| !service.healthcheck);
    if unchecked {
        work.wait(SETTLE).map_err(|_| BackendError::Cancelled)?;
    }
    let after = show(native, &names, &properties, work)?;
    for ((name, earlier), later) in units.services.keys().zip(&before).zip(&after) {
        let active = later.get("ActiveState");
        if active != "active" || later.get("NRestarts") != earlier.get("NRestarts") {
            let tail = log_tail(native, &units, &[name], work);
            return Err(BackendError::not_ready(format!(
                "service {name} is not ready ({active}); see `vsd logs`{tail}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn autostart(
    native: &Native,
    installation: InstallationId,
    instance: InstanceIndex,
    on: bool,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let target = native.target(installation, instance);
    if !native.systemd_dir().join(&target).exists() {
        return if on {
            Err(BackendError::refused(format!("{target} is not installed")))
        } else {
            Ok(())
        };
    }
    let verb = if on { "enable" } else { "disable" };
    succeed(
        work,
        &native.systemctl().arg(verb).arg(&target),
        "systemctl enable",
    )?;
    Ok(())
}

/// Everything an Installation runs, except its volumes.
pub(crate) fn remove(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let prefix = native.installation(installation);
    let systemd = native.systemd_dir();
    let targets = names_in(&systemd, |name| {
        name.starts_with(&format!("{prefix}-")) && name.ends_with(".target")
    })?;
    let directory = native.unit_dir(installation);
    let units: Vec<String> = names_in(&directory, |_| true)?
        .iter()
        .filter_map(|file| unit_of(file))
        .collect();
    for target in &targets {
        succeed(
            work,
            &native.systemctl().arg("disable").arg(target),
            "systemctl disable",
        )?;
    }
    let mut stop = targets.clone();
    stop.extend(units);
    if !stop.is_empty() {
        stop_units(native, &stop, Duration::from_mins(6), work)?;
    }
    remove_containers(native, installation, work)?;
    for target in &targets {
        remove_path(&systemd.join(target), work)?;
    }
    remove_path(&directory, work)?;
    succeed(
        work,
        &native.systemctl().arg("daemon-reload"),
        "systemctl daemon-reload",
    )?;
    remove_network(native, installation, work)?;
    remove_path(&native.installation_data(installation), work)
}

fn names_in(directory: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>, BackendError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io("cannot read a native directory")(error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(io("cannot read a native directory"))?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if keep(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn remove_path(path: &Path, work: &mut dyn Work) -> Result<(), BackendError> {
    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Ok(()) => {
            work.note(&format!("removed {}", path.display()));
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io("cannot remove a native file")(error)),
    }
}

fn owner_filters(native: &Native, installation: InstallationId) -> [String; 2] {
    [
        format!("--filter=label={STORE_LABEL}={}", native.store),
        format!("--filter=label={INSTALLATION_LABEL}={installation}"),
    ]
}

fn remove_containers(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let list = native
        .podman()
        .args(["ps", "--all", "--quiet"])
        .args(owner_filters(native, installation))
        .capture_output();
    let completed = succeed(work, &list, "podman ps")?;
    let ids: Vec<String> = String::from_utf8_lossy(&completed.output)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if !ids.is_empty() {
        let command = native.podman().args(["rm", "--force"]).args(ids);
        succeed(work, &command, "podman rm")?;
    }
    Ok(())
}

type Labels = BTreeMap<String, String>;

/// A named Podman object whose labels vsd checks before it touches it.
#[derive(Clone, Copy, Debug)]
enum Labelled {
    Network,
    Volume,
}

/// `podman volume inspect` names the field `Labels`.
#[derive(Deserialize)]
struct VolumeInspect {
    #[serde(rename = "Labels", default)]
    labels: Option<Labels>,
}

/// `podman network inspect` prints the network type of containers/common,
/// which names the field `labels` and leaves it out when there are none.
#[derive(Deserialize)]
struct NetworkInspect {
    #[serde(rename = "labels", default)]
    labels: Option<Labels>,
}

/// The labels of the one object an inspect printed; none when it printed none.
fn inspected<T: serde::de::DeserializeOwned>(
    output: &[u8],
    labels: fn(T) -> Option<Labels>,
) -> Result<Labels, BackendError> {
    let found: Vec<T> = serde_json::from_slice(output)
        .map_err(|error| BackendError::failed(format!("podman inspect: {error}")))?;
    Ok(found
        .into_iter()
        .next_back()
        .and_then(labels)
        .unwrap_or_default())
}

/// The labels of a named network or volume, `None` when it does not exist.
fn labels(
    native: &Native,
    kind: Labelled,
    name: &str,
    work: &mut dyn Work,
) -> Result<Option<Labels>, BackendError> {
    let command = match kind {
        Labelled::Network => "network",
        Labelled::Volume => "volume",
    };
    let exists = native.podman().args([command, "exists", name]);
    if !run(work, &exists, "podman exists")?.success() {
        return Ok(None);
    }
    let inspect = native
        .podman()
        .args([command, "inspect", "--format", "json", name])
        .capture_output();
    let completed = succeed(work, &inspect, "podman inspect")?;
    let found = match kind {
        Labelled::Network => inspected(&completed.output, |item: NetworkInspect| item.labels),
        Labelled::Volume => inspected(&completed.output, |item: VolumeInspect| item.labels),
    }?;
    Ok(Some(found))
}

fn owned(labels: &BTreeMap<String, String>, expected: &[(&str, String)]) -> bool {
    expected
        .iter()
        .all(|(key, value)| labels.get(*key) == Some(value))
}

fn remove_network(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let name = native.installation(installation);
    let Some(found) = labels(native, Labelled::Network, &name, work)? else {
        return Ok(());
    };
    let expected = [
        (STORE_LABEL, native.store.to_string()),
        (INSTALLATION_LABEL, installation.to_string()),
    ];
    if !owned(&found, &expected) {
        return Err(BackendError::refused(format!(
            "network {name} does not carry this Installation's labels; not removed"
        )));
    }
    succeed(
        work,
        &native.podman().args(["network", "rm", &name]),
        "podman network rm",
    )?;
    Ok(())
}

fn volume_labels(
    native: &Native,
    installation: InstallationId,
    volume: &VolumeRef<'_>,
) -> [(&'static str, String); 3] {
    [
        (STORE_LABEL, native.store.to_string()),
        (INSTALLATION_LABEL, installation.to_string()),
        (RESOURCE_LABEL, volume.resource.to_string()),
    ]
}

pub(crate) fn create_volume(
    native: &Native,
    installation: InstallationId,
    volume: VolumeRef<'_>,
    work: &mut dyn Work,
) -> Result<NativeIdentity, BackendError> {
    let name = native.volume(installation, volume.resource);
    let expected = volume_labels(native, installation, &volume);
    match labels(native, Labelled::Volume, &name, work)? {
        Some(found) if owned(&found, &expected) => {
            work.note(&format!(
                "volume {name} exists with this resource's labels; adopted"
            ));
        }
        Some(_) => {
            return Err(BackendError::refused(format!(
                "volume {name} exists without this resource's labels; not used"
            )));
        }
        None => {
            let command = expected
                .iter()
                .fold(
                    native.podman().args(["volume", "create"]),
                    |command, (key, value)| command.arg(format!("--label={key}={value}")),
                )
                .arg(&name);
            succeed(work, &command, "podman volume create")?;
            work.note(&format!(
                "created volume {name} for resource {}",
                volume.name
            ));
        }
    }
    NativeIdentity::new(name).map_err(BackendError::refused)
}

pub(crate) fn verify_volumes(
    native: &Native,
    installation: InstallationId,
    volumes: &[VolumeRef<'_>],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    for volume in volumes {
        let name = native.volume(installation, volume.resource);
        let expected = volume_labels(native, installation, volume);
        match labels(native, Labelled::Volume, &name, work)? {
            Some(found) if owned(&found, &expected) => {}
            Some(_) => {
                return Err(BackendError::refused(format!(
                    "volume {name} of resource {} lost this resource's labels",
                    volume.name
                )));
            }
            None => {
                return Err(BackendError::refused(format!(
                    "volume {name} of resource {} is missing; vsd never recreates a volume empty",
                    volume.name
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn remove_volumes(
    native: &Native,
    installation: InstallationId,
    volumes: &[VolumeRef<'_>],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    for volume in volumes {
        let name = native.volume(installation, volume.resource);
        let expected = volume_labels(native, installation, volume);
        match labels(native, Labelled::Volume, &name, work)? {
            None => {}
            Some(found) if owned(&found, &expected) => {
                succeed(
                    work,
                    &native.podman().args(["volume", "rm", &name]),
                    "podman volume rm",
                )?;
                work.note(&format!(
                    "removed volume {name} of resource {}",
                    volume.name
                ));
            }
            Some(_) => {
                return Err(BackendError::refused(format!(
                    "volume {name} does not carry this resource's labels; not removed"
                )));
            }
        }
    }
    Ok(())
}
