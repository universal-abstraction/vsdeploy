//! Lifecycle and volumes of an Installation (B8). Every call makes the native
//! state what was asked and is safe to repeat; `start` never stops anything.
use crate::{
    journal::{self, Explanation},
    native::{INSTALLATION_LABEL, Native, RESOURCE_LABEL, STORE_LABEL},
    networks::{self, Network},
    probe,
    render::{NativePlan, NativeService, STOP_MARGIN},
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
    Digest, InstallationId, InstanceIndex, LogicalName, Notice,
    plan::Plan,
    resource::NativeIdentity,
    status::HealthCheck,
    symptom::{Symptom, Trouble},
};

/// How long the units Quadlet generates wait for `network-online.target`
/// (`podman-user-wait-network-online.service`) before the first one starts.
const NETWORK_WAIT: Duration = Duration::from_secs(90);

/// How long a service without a health check must keep running.
const SETTLE: Duration = Duration::from_secs(10);

/// Run `command`; a cancellation stays a cancellation, a command that did not
/// run to its end fails `action`.
pub(crate) fn run(
    work: &mut dyn Work,
    command: &NativeCommand,
    action: &str,
) -> Result<Completed, BackendError> {
    work.run(command)
        .map_err(|error| BackendError::unfinished(action, &error))
}

/// The newest bytes of a command's messages kept to say why it failed.
pub(crate) const MESSAGE_BYTES: usize = 1024;

/// Run `command` and require exit 0; a failure ends with the last line the
/// command printed, for a read has no operation log to look it up in.
pub(crate) fn succeed(
    work: &mut dyn Work,
    command: &NativeCommand,
    action: &str,
) -> Result<Completed, BackendError> {
    let command = command.clone().keep_log_tail(MESSAGE_BYTES);
    let completed = run(work, &command, action)?;
    if !completed.success() {
        return Err(unsuccessful(action, &completed));
    }
    Ok(completed)
}

/// The failure of `action` whose command ended without success.
pub(crate) fn unsuccessful(action: &str, completed: &Completed) -> BackendError {
    if completed.code.is_none() {
        // Its last line is whatever it was printing, not a reason.
        return BackendError::failed_with(action, "ended by a signal");
    }
    completed
        .log_tail
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map_or_else(
            || BackendError::failed(action),
            |line| BackendError::failed_with(action, line),
        )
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

/// The systemd unit Quadlet generates for the file of a service.
fn service_of(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".container")?;
    Some(format!("{stem}.service"))
}

/// The systemd unit a file of the unit directory defines or changes: Quadlet
/// also reads the drop-ins of `NAME.container` in `NAME.container.d/`.
fn service_changed_by(file: &str) -> Option<String> {
    service_of(file.strip_suffix(".d").unwrap_or(file))
}

/// The systemd unit Quadlet generates for a file of the unit directory.
fn unit_of(file: &str) -> Option<String> {
    service_of(file).or_else(|| networks::unit_of(file))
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
    notices: &mut Vec<Notice>,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let units = NativePlan::of(plan)?;
    write_configs(native, plan.installation_id(), configs, work)?;
    let networks = networks::of_plan(native, plan, &units);
    networks::ensure(native, plan, &networks, work)?;
    install(native, plan, &units, &networks, work)?;
    let names = units.units();
    let before = forget_failures(native, &names, work)?;
    let ran: BTreeSet<LogicalName> = units
        .services
        .iter()
        .filter(|(_, service)| was(&before, &service.unit, "ActiveState") == "active")
        .map(|(name, _)| name.clone())
        .collect();
    if !ran.is_empty() {
        notices.push(Notice::AlreadyRan { services: ran });
    }
    // `After=` starts the services one after another, so their times add up.
    let services: u64 = units.services.values().map(|s| s.start_timeout).sum();
    let command = native
        .systemctl()
        .arg("start")
        .args(names)
        .timeout(NETWORK_WAIT + Duration::from_secs(services + 60));
    match work.run(&command) {
        Ok(completed) if completed.success() => Ok(()),
        Ok(_) | Err(RunError::TimedOut) => Err(not_started(native, &units, &before, work)),
        Err(error) => Err(BackendError::unfinished("systemctl start", &error)),
    }
}

/// When systemd last started the main process of a unit.
const STARTED_AT: &str = "ExecMainStartTimestampMonotonic";

/// What a property of `unit` was before the start.
fn was<'a>(before: &'a BTreeMap<String, Shown>, unit: &str, property: &str) -> &'a str {
    before.get(unit).map_or("", |unit| unit.get(property))
}

/// Let `start` try again units that failed or that systemd is restarting: it
/// counts their earlier starts and refuses one more soon after them. Returns
/// the state of each unit and when its main process started last.
fn forget_failures(
    native: &Native,
    names: &[String],
    work: &mut dyn Work,
) -> Result<BTreeMap<String, Shown>, BackendError> {
    let shown = show(native, names, &["ActiveState", STARTED_AT], work)?;
    let failing: Vec<String> = names
        .iter()
        .zip(&shown)
        .filter(|(_, unit)| matches!(unit.get("ActiveState"), "failed" | "activating"))
        .map(|(name, _)| name.clone())
        .collect();
    if !failing.is_empty() {
        let command = native.systemctl().arg("reset-failed").args(failing);
        succeed(work, &command, "systemctl reset-failed")?;
    }
    Ok(names.iter().cloned().zip(shown).collect())
}

/// Why `systemctl start` failed: each service that is not up, with what it
/// said. One that never began to start only waits for another, so it is named
/// when there is no other; one that started since `before` and ended cleanly
/// is inactive too, and named.
fn not_started(
    native: &Native,
    units: &NativePlan,
    before: &BTreeMap<String, Shown>,
    work: &mut dyn Work,
) -> BackendError {
    let names: Vec<String> = units.services.values().map(|s| s.unit.clone()).collect();
    let shown = show(native, &names, &["ActiveState", STARTED_AT], work).unwrap_or_default();
    let mut described = Vec::new();
    let mut waiting = Vec::new();
    let mut tried = Vec::new();
    for ((name, unit), shown) in units.services.keys().zip(&names).zip(&shown) {
        let state = shown.get("ActiveState");
        if state == "active" {
            continue;
        }
        described.push(format!("{name} ({state})"));
        if state != "inactive" {
            tried.push((name, Trouble::DidNotStart));
        } else if was(before, unit, STARTED_AT) != shown.get(STARTED_AT) {
            tried.push((name, Trouble::DidNotKeepRunning));
        } else {
            waiting.push((name, Trouble::DidNotStart));
        }
    }
    work.note(&format!("not started: {}", described.join(", ")));
    let failed = if tried.is_empty() { waiting } else { tried };
    BackendError::not_ready(symptoms(native, units, &failed, work))
}

/// How many of a service's newest journal entries are read to say why it
/// failed.
const TOLD_ENTRIES: usize = 200;
/// How often a second is waited for the health check of a service that is
/// started again to fail once more: systemd starts it after five seconds, and
/// Podman removes the results of a check with its container and logs none of
/// its output.
const CHECK_TRIES: u32 = 9;

/// What Podman says of a container whose image does not exist.
const IMAGE_GONE: &str = "image not known";
const IMAGE_GONE_MEANS: &str = "vsd: something other than vsd removed the image of this Release; \
                                publish its files as a new Release and deploy that";

/// What the services `failed` said about their failure
/// ([`journal::explanation`]) and the health check of those that did not
/// become healthy, of those the error keeps. A journal or a container that cannot be read leaves a
/// symptom without them: the error itself must never be lost to it.
fn symptoms(
    native: &Native,
    units: &NativePlan,
    failed: &[(&LogicalName, Trouble)],
    work: &mut dyn Work,
) -> Vec<Symptom> {
    let mut found: Vec<Symptom> = failed
        .iter()
        .map(|(name, trouble)| {
            let service = &units.services[*name];
            let told = explained(native, name, service, work);
            let trouble = if told.unhealthy && service.healthcheck {
                Trouble::DidNotBecomeHealthy
            } else {
                *trouble
            };
            let mut lines = told.lines;
            if lines.iter().any(|line| line.contains(IMAGE_GONE)) {
                lines.push(IMAGE_GONE_MEANS.to_owned());
            }
            Symptom::new((*name).clone(), trouble).output(&lines)
        })
        .collect();
    let unhealthy: Vec<(usize, &str)> = found
        .iter()
        .enumerate()
        .take(Symptom::COUNT_MAX)
        .filter(|(_, symptom)| symptom.trouble == Trouble::DidNotBecomeHealthy)
        .map(|(at, symptom)| (at, units.services[&symptom.subject].container.as_str()))
        .collect();
    for (at, container) in unhealthy {
        let check = failed_check(native, container, work);
        found[at] = found[at].clone().check(check);
    }
    found
}

fn explained(
    native: &Native,
    name: &LogicalName,
    service: &NativeService,
    work: &mut dyn Work,
) -> Explanation {
    let command = journal::explanation_selection(name, service)
        .into_iter()
        .fold(native.journalctl(), NativeCommand::arg)
        .arg(format!("--lines={TOLD_ENTRIES}"))
        .timeout(Duration::from_secs(10))
        .capture_tail();
    work.run(&command)
        .ok()
        .filter(Completed::success)
        .map_or_default(|completed| journal::explanation(&completed.output, name, service))
}

/// The newest failed run of the health check of `container`.
fn failed_check(native: &Native, container: &str, work: &mut dyn Work) -> Option<HealthCheck> {
    for attempt in 1..=CHECK_TRIES {
        let check = probe::last_check(native, container, work).filter(|check| !check.passed());
        if check.is_some() || attempt == CHECK_TRIES {
            return check;
        }
        work.wait(Duration::from_secs(1)).ok()?;
    }
    None
}

/// Whether a service of the Installation runs, by the files of its unit
/// directory.
pub(crate) fn running_services(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<bool, BackendError> {
    let units: Vec<String> = names_in(&native.unit_dir(installation), |_| true)?
        .iter()
        .filter_map(|file| service_of(file))
        .collect();
    let shown = show(native, &units, &["ActiveState"], work)?;
    Ok(shown.iter().any(|unit| running(unit.get("ActiveState"))))
}

/// The services of `plan` that run while their files are not the Plan's
/// ([`install`] refuses them).
pub(crate) fn altered(
    native: &Native,
    plan: &Plan,
    work: &mut dyn Work,
) -> Result<BTreeSet<LogicalName>, BackendError> {
    let directory = native.unit_dir(plan.installation_id());
    let units = NativePlan::of(plan)?;
    let networks = networks::of_plan(native, plan, &units);
    let files = units.files(&networks)?;
    // Without the directory every file is missing, also under a service that
    // runs.
    let changes = if directory.exists() {
        unit_changes(&directory, files)?
    } else {
        files
            .into_iter()
            .map(|(name, text)| (name, Some(text)))
            .collect()
    };
    let edited: Vec<(&LogicalName, String)> = units
        .services
        .iter()
        .filter(|(_, service)| {
            changes
                .keys()
                .any(|file| service_changed_by(file).as_deref() == Some(service.unit.as_str()))
        })
        .map(|(name, service)| (name, service.unit.clone()))
        .collect();
    let names: Vec<String> = edited.iter().map(|(_, unit)| unit.clone()).collect();
    let shown = show(native, &names, &["ActiveState"], work)?;
    Ok(edited
        .into_iter()
        .zip(&shown)
        .filter(|(_, unit)| running(unit.get("ActiveState")))
        .map(|((name, _), _)| name.clone())
        .collect())
}

/// Make the unit directory exactly the Plan's files and write its target;
/// refuse to change or remove a file whose service runs. The file of a
/// network may change while it is used: it says how the network is made the
/// next time, and [`networks::ensure`] decides when that is. An unchanged service
/// renders a byte-identical unit in every Release (D22), so it is not touched.
fn install(
    native: &Native,
    plan: &Plan,
    units: &NativePlan,
    networks: &[Network],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let directory = native.unit_dir(plan.installation_id());
    private_dir(&directory)?;
    let changes = unit_changes(&directory, units.files(networks)?)?;
    let touched: Vec<String> = changes
        .keys()
        .filter_map(|file| service_changed_by(file))
        .collect();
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
    let dropped = changes.iter().filter(|(_, text)| text.is_none());
    networks::stop_dropped(native, dropped.map(|(file, _)| file), work)?;
    for (name, text) in &changes {
        let path = directory.join(name);
        if let Some(text) = text {
            write_private(&path, text.as_bytes())?;
            work.note(&format!("wrote {}", path.display()));
        } else {
            remove_path(&path, work)?;
        }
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

/// The unit files that differ from `wanted`: the new text, or `None` for a
/// file that is not wanted.
fn unit_changes(
    directory: &Path,
    mut wanted: BTreeMap<String, String>,
) -> Result<BTreeMap<String, Option<String>>, BackendError> {
    let mut changes = BTreeMap::new();
    for entry in std::fs::read_dir(directory).map_err(io("cannot read the unit directory"))? {
        let entry = entry.map_err(io("cannot read the unit directory"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let current = std::fs::read_to_string(entry.path()).ok();
        let text = wanted.remove(&name);
        if text.is_none() || current != text {
            changes.insert(name, text);
        }
    }
    changes.extend(wanted.into_iter().map(|(name, text)| (name, Some(text))));
    Ok(changes)
}

pub(crate) fn stop(
    native: &Native,
    plan: &Plan,
    services: &BTreeSet<LogicalName>,
    notices: &mut Vec<Notice>,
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
    let ended = ended_failed(native, &names, work)?;
    let services = units.services.iter();
    notices.extend(
        services
            .filter(|(_, service)| ended.get(&service.unit) == Some(&true))
            .map(|(name, service)| Notice::Killed {
                service: name.clone(),
                grace_seconds: service.stop_timeout.saturating_sub(STOP_MARGIN),
            }),
    );
    if ended.is_empty() {
        return Ok(());
    }
    let command = native
        .systemctl()
        .arg("reset-failed")
        .args(ended.into_keys());
    succeed(work, &command, "systemctl reset-failed")?;
    Ok(())
}

/// Stop `names`. systemd answers with an error for a unit it does not know,
/// such as one whose file it never read or Quadlet now refuses, also when it
/// stopped the others; a unit it does not run is stopped as asked.
pub(crate) fn stop_units(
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

/// How a container killed by SIGKILL ends.
const KILLED: &str = "137";

/// A service that did not end on its stop signal within its grace period
/// was killed, and systemd marks its unit failed; it was stopped as asked,
/// so [`stop`] clears the mark and the operation log keeps how it ended.
/// Returns the units with the mark and whether each was killed.
fn ended_failed(
    native: &Native,
    names: &[String],
    work: &mut dyn Work,
) -> Result<BTreeMap<String, bool>, BackendError> {
    let shown = show(
        native,
        names,
        &["ActiveState", "Result", "ExecMainStatus"],
        work,
    )?;
    Ok(names
        .iter()
        .zip(&shown)
        .filter(|(_, unit)| unit.get("ActiveState") == "failed")
        .map(|(name, unit)| {
            work.note(&format!(
                "{name} was stopped and ended with result {}, status {} (137: killed after its stop grace period); its failed mark is cleared",
                unit.get("Result"),
                unit.get("ExecMainStatus")
            ));
            (name.clone(), unit.get("ExecMainStatus") == KILLED)
        })
        .collect())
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
            let failed = [(name, Trouble::DidNotKeepRunning)];
            let found = symptoms(native, &units, &failed, work);
            return Err(BackendError::not_ready(found));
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
    networks::remove(native, installation, work)?;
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

/// One entry of `podman volume ls`.
#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Labels", default)]
    labels: Option<Labels>,
}

/// The labels of the Installation's volumes that exist, by name.
/// Asked as a list, because only a list that succeeded says that something is
/// missing: `podman volume exists` also exits 1 when Podman itself is broken.
fn existing_volumes(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<BTreeMap<String, Labels>, BackendError> {
    let action = "podman volume ls";
    let name = native.installation(installation);
    let list = native
        .podman()
        .args(["volume", "ls", "--format", "json"])
        .arg(format!("--filter=name={name}"))
        .capture_output();
    let completed = succeed(work, &list, action)?;
    let found: Option<Vec<Listed>> = serde_json::from_slice(&completed.output)
        .map_err(|error| BackendError::failed_with(action, error))?;
    Ok(found
        .unwrap_or_default()
        .into_iter()
        .map(|item| (item.name, item.labels.unwrap_or_default()))
        .collect())
}

pub(crate) fn owned(labels: &BTreeMap<String, String>, expected: &[(&str, String)]) -> bool {
    expected
        .iter()
        .all(|(key, value)| labels.get(*key) == Some(value))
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
    match existing_volumes(native, installation, work)?.get(&name) {
        Some(found) if owned(found, &expected) => {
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
    if volumes.is_empty() {
        return Ok(());
    }
    let existing = existing_volumes(native, installation, work)?;
    for volume in volumes {
        let name = native.volume(installation, volume.resource);
        let expected = volume_labels(native, installation, volume);
        match existing.get(&name) {
            Some(found) if owned(found, &expected) => {}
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
    if volumes.is_empty() {
        return Ok(());
    }
    let existing = existing_volumes(native, installation, work)?;
    for volume in volumes {
        let name = native.volume(installation, volume.resource);
        let expected = volume_labels(native, installation, volume);
        match existing.get(&name) {
            None => {}
            Some(found) if owned(found, &expected) => {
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
