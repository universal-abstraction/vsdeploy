//! Reading what runs (B8): the declared checks, observation of an instance
//! and bounded logs. Log bytes are captured, never written to a log.
use crate::{
    journal, leftovers,
    native::{Native, STORE_LABEL},
    networks,
    render::{NativeCheck, NativePlan, NativeService, command_arguments},
    runtime::{self, run, write_configs},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use vsdeploy_backend::{
    BackendError, CAPTURE_MAX_BYTES, Capture, CheckProgress, CheckRequest, Completed,
    InstanceStatus, LogRequest, LogText, NativeCommand, Observed, RunError, RunRequest, Work,
};
use vsdeploy_domain::{
    Digest, LogicalName, OperationId, PlanId, Timestamp,
    check::{CHECK_OUTPUT_MAX, CheckResult, CheckRun, CheckRunOutcome},
    logs::{LogCursor, LogFilter, LogSources},
    once::OnceEnd,
    plan::Plan,
    status::{Health, HealthCheck, LastExit, RunState, ServiceFacts},
};

/// Exit code of `podman run` when Podman itself failed.
const PODMAN_ERROR: i32 = 125;
/// How long observation waits for Podman, whose storage a build may lock.
const PODMAN_PATIENCE: Duration = Duration::from_secs(10);

/// Run the declared checks in order until one does not pass; each run keeps
/// its outcome, duration and the newest output (D25), also of a run that
/// timed out, and is told to `progress` as it ends (D40).
pub(crate) fn check(
    native: &Native,
    request: &CheckRequest<'_>,
    work: &mut dyn Work,
    progress: &mut dyn CheckProgress,
) -> Result<CheckResult, BackendError> {
    let CheckRequest {
        operation,
        plan,
        configs,
    } = *request;
    let units = NativePlan::of(plan)?;
    let names = units.check_names();
    if units.checks.is_empty() {
        work.note("the Release declares no checks");
        return Ok(CheckResult::new(names, Vec::new()));
    }
    write_configs(native, plan.installation_id(), configs, work)?;
    let total = u16::try_from(units.checks.len()).unwrap_or(u16::MAX);
    let mut runs = Vec::new();
    for ((check, name), index) in units.checks.iter().zip(&names).zip(1..=total) {
        progress.starting(index, total, *name)?;
        let command = check_command(native, operation, check);
        work.note(&format!(
            "check {index}/{total} {name} of service {}",
            check.service
        ));
        let completed = match work.run(&command) {
            Ok(completed) => completed,
            // A runner that keeps nothing of a stopped command.
            Err(RunError::TimedOut) => Completed {
                timed_out: true,
                elapsed: Duration::from_secs(check.timeout),
                ..Completed::new(None, Vec::new())
            },
            Err(other) => return Err(BackendError::unfinished("podman run", &other)),
        };
        let outcome = check_outcome(&completed)?;
        let run = CheckResult::kept_run(CheckRun {
            name: *name,
            service: check.service.clone(),
            command: check.command.clone(),
            outcome,
            duration_ms: u64::try_from(completed.elapsed.as_millis()).unwrap_or(u64::MAX),
            output: completed.log_tail,
            output_cut: completed.log_tail_cut,
        });
        progress.finished(index, &run)?;
        if completed.timed_out {
            leftovers::end_checks(native, operation, work)?;
        }
        let passed = run.passed();
        runs.push(run);
        if !passed {
            break;
        }
    }
    Ok(CheckResult::new(names, runs))
}

/// How a check ended; an error if Podman could not run it.
fn check_outcome(completed: &Completed) -> Result<CheckRunOutcome, BackendError> {
    match completed.code {
        _ if completed.timed_out => Ok(CheckRunOutcome::TimedOut),
        Some(0) => Ok(CheckRunOutcome::Passed),
        // Podman's own words: the check did not run.
        Some(PODMAN_ERROR) => Err(runtime::unsuccessful("podman run of a check", completed)),
        Some(code) => Ok(CheckRunOutcome::Exited { code }),
        None => Ok(CheckRunOutcome::Signalled),
    }
}

/// The `podman run` of a check, its container labelled with the operation: the
/// Plan's arguments are those of every Check of it.
fn check_command(native: &Native, operation: OperationId, check: &NativeCheck) -> NativeCommand {
    let (subcommand, options) = check.arguments.split_at(1.min(check.arguments.len()));
    native
        .podman()
        .args(subcommand.iter().cloned())
        .arg(format!("--label={}", leftovers::check_label(operation)))
        .args(options.iter().cloned())
        .timeout(Duration::from_secs(check.timeout))
        .keep_log_tail(CHECK_OUTPUT_MAX)
        .complete_on_timeout()
}

/// Run a command once in a container of its own: like a check, but with the
/// volumes and networks of its service. The label by which a check's
/// container is found and ended is on this one too.
pub(crate) fn run_once(
    native: &Native,
    request: &RunRequest<'_>,
    work: &mut dyn Work,
) -> Result<OnceEnd, BackendError> {
    let RunRequest {
        operation, plan, ..
    } = *request;
    let asked = (request.service, request.command);
    let arguments = command_arguments(native, request.input, asked, work)?;
    let units = NativePlan::of(plan)?;
    networks::ensure(native, plan, &networks::of_plan(native, plan, &units), work)?;
    write_configs(native, plan.installation_id(), request.configs, work)?;
    let command = native
        .podman()
        .arg("run")
        .arg(format!("--label={}", leftovers::check_label(operation)))
        .args(arguments)
        .timeout(request.limit.as_duration())
        .keep_log_tail(runtime::MESSAGE_BYTES)
        .mark_output()
        .complete_on_timeout();
    let action = "podman run of the command";
    let completed = run(work, &command, action)?;
    if completed.timed_out {
        leftovers::end_checks(native, operation, work)?;
        return Ok(OnceEnd::TimedOut);
    }
    match completed.code.map(u8::try_from) {
        // Podman's own words: the command did not run.
        Some(Ok(code)) if i32::from(code) != PODMAN_ERROR => Ok(OnceEnd::Exited(code)),
        Some(_) | None => Err(runtime::unsuccessful(action, &completed)),
    }
}

fn state_of(load: &str, active: &str) -> RunState {
    if load == "not-found" {
        return RunState::Absent;
    }
    match active {
        "active" | "reloading" => RunState::Running,
        "activating" => RunState::Starting,
        "deactivating" => RunState::Stopping,
        "inactive" => RunState::Stopped,
        "failed" => RunState::Failed,
        _ => RunState::Unknown,
    }
}

/// Every Plan's instance in one look (D26): one
/// `systemctl --user show` of all their service units and targets
/// (`UnitFileState` of a target is its autostart), one `podman ps` of the
/// Store's containers and a `podman container inspect` of the Plans' own,
/// matched by container name, and one `podman network ls`. Only structured sources: JSON and unit properties.
pub(crate) fn observe(
    native: &Native,
    plans: &[&Plan],
    work: &mut dyn Work,
) -> Result<BTreeMap<PlanId, InstanceStatus>, BackendError> {
    let mut rendered = Vec::with_capacity(plans.len());
    let mut units = Vec::new();
    for plan in plans {
        let native_plan = NativePlan::of(plan)?;
        units.extend(native_plan.services.values().map(|s| s.unit.clone()));
        units.push(native.target(plan.installation_id(), plan.instance()));
        rendered.push((*plan, native_plan));
    }
    if units.is_empty() {
        return Ok(BTreeMap::new());
    }
    let shown = crate::runtime::show(native, &units, UNIT_PROPERTIES, work)?;
    let wanted = rendered
        .iter()
        .flat_map(|(_, native_plan)| native_plan.services.values())
        .map(|service| service.container.as_str())
        .collect();
    let mut containers = BTreeMap::new();
    let read = containers_of(native, &wanted, work, &mut containers);
    let podman = native.podman().timeout(PODMAN_PATIENCE);
    let isolation = networks::isolation(podman, work);
    let unread = [read.as_ref().err(), isolation.as_ref().err()]
        .into_iter()
        .flatten()
        .next()
        .map(ToString::to_string);
    let isolation = isolation.unwrap_or_default();
    let mut shown = shown.iter();
    let mut observed = BTreeMap::new();
    for (plan, native_plan) in &rendered {
        let mut services = BTreeMap::new();
        for (name, service) in &native_plan.services {
            let unit = shown
                .next()
                .ok_or_else(|| BackendError::failed("reading the answer of systemctl show"))?;
            let container = containers.get(&service.container);
            services.insert(name.clone(), observed_service(unit, container));
        }
        let target = shown
            .next()
            .ok_or_else(|| BackendError::failed("reading the answer of systemctl show"))?;
        let status = InstanceStatus {
            services,
            autostart: target.get("UnitFileState") == "enabled",
            isolated: isolation.get(&plan.installation_id()).copied(),
            unread: unread.clone(),
        };
        observed.insert(plan.id(), status);
    }
    Ok(observed)
}

/// The unit properties observation reads: state, restarts, autostart (of a
/// target), why the last run ended and what the unit uses now.
const UNIT_PROPERTIES: &[&str] = &[
    "LoadState",
    "ActiveState",
    "NRestarts",
    "UnitFileState",
    "Result",
    "ExecMainStatus",
    "MemoryCurrent",
    "CPUUsageNSec",
    "TasksCurrent",
];

fn observed_service(unit: &crate::runtime::Shown, container: Option<&Container>) -> Observed {
    let oom = container.is_some_and(|c| c.out_of_memory);
    Observed {
        state: state_of(unit.get("LoadState"), unit.get("ActiveState")),
        digest: container.and_then(|c| c.digest),
        facts: ServiceFacts {
            health: container.and_then(|c| c.health),
            failing_streak: container.and_then(|c| c.failing_streak),
            last_check: container.and_then(|c| c.last_check.clone()),
            restarts: unit.get("NRestarts").parse().ok(),
            started_at: container.and_then(|c| c.started_at),
            last_exit: if oom {
                Some(LastExit::OutOfMemory)
            } else {
                last_exit(unit.get("Result"), unit.get("ExecMainStatus"))
            },
            memory_bytes: accounted(unit.get("MemoryCurrent")),
            cpu_nanos: accounted(unit.get("CPUUsageNSec")),
            tasks: accounted(unit.get("TasksCurrent")),
        },
    }
}

/// systemd's `Result` of the unit's last run, in the backend-neutral words;
/// `None` for a run that ended well or a result vsd has no word for.
fn last_exit(result: &str, status: &str) -> Option<LastExit> {
    match result {
        "exit-code" => status.parse().ok().map(|code| LastExit::Exited { code }),
        "signal" | "core-dump" | "watchdog" => Some(LastExit::Killed),
        "timeout" => Some(LastExit::TimedOut),
        "oom-kill" => Some(LastExit::OutOfMemory),
        _ => None,
    }
}

/// A counter systemd accounts: `[not set]` or `u64::MAX` when it does not.
fn accounted(value: &str) -> Option<u64> {
    value.parse().ok().filter(|value| *value != u64::MAX)
}

/// What `podman container inspect` tells about one container.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Container {
    digest: Option<Digest>,
    health: Option<Health>,
    failing_streak: Option<u32>,
    last_check: Option<HealthCheck>,
    /// When it started, while it runs.
    started_at: Option<Timestamp>,
    out_of_memory: bool,
}

#[derive(Deserialize)]
struct Inspected {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "State", default)]
    state: InspectedState,
    /// The label of the definition digest.
    #[serde(rename = "Digest", default)]
    digest: Option<String>,
}

#[derive(Default, Deserialize)]
struct InspectedState {
    #[serde(rename = "Running", default)]
    running: bool,
    #[serde(rename = "StartedAt", default)]
    started_at: String,
    #[serde(rename = "OOMKilled", default)]
    oom_killed: bool,
    #[serde(rename = "Health", default)]
    health: Option<InspectedHealth>,
}

#[derive(Deserialize)]
struct InspectedHealth {
    #[serde(rename = "Status", default)]
    status: String,
    #[serde(rename = "FailingStreak", default)]
    failing_streak: Option<u32>,
    #[serde(rename = "Log", default)]
    log: Option<Vec<InspectedCheck>>,
}

#[derive(Deserialize)]
struct InspectedCheck {
    #[serde(rename = "End", default)]
    end: String,
    #[serde(rename = "ExitCode", default)]
    exit_code: i32,
    #[serde(rename = "Output", default)]
    output: String,
}

/// How many containers one `podman container inspect` reads.
const INSPECTED_AT_ONCE: usize = 100;

/// The fields of a container observation reads, one JSON line each: the whole
/// answer is some 15 KB per container and would outgrow a capture on a Store
/// with many.
const CONTAINER_FORMAT: &str = concat!(
    r#"--format={"Name":{{json .Name}},"State":{"Running":{{json .State.Running}},"#,
    r#""StartedAt":{{json .State.StartedAt}},"OOMKilled":{{json .State.OOMKilled}},"#,
    r#""Health":{{json .State.Health}}},"#,
    r#""Digest":{{json (index .Config.Labels "io.vsdeploy.digest")}}}"#,
);

/// Add to `found` those of the containers `wanted` that exist, by name:
/// `podman ps -a` tells which do, `podman container inspect` reads them.
/// `found` keeps what was read before Podman stopped answering.
fn containers_of(
    native: &Native,
    wanted: &BTreeSet<&str>,
    work: &mut dyn Work,
    found: &mut BTreeMap<String, Container>,
) -> Result<(), BackendError> {
    let list = native
        .podman()
        .args(["ps", "--all", "--format={{.Names}}"])
        .arg(format!("--filter=label={STORE_LABEL}={}", native.store))
        .timeout(PODMAN_PATIENCE)
        .capture_output();
    let listed = runtime::succeed(work, &list, "podman ps")?;
    let listed = String::from_utf8_lossy(&listed.output);
    let names: Vec<&str> = listed
        .lines()
        .filter(|name| wanted.contains(name))
        .collect();
    for names in names.chunks(INSPECTED_AT_ONCE) {
        let inspect = native
            .podman()
            .args(["container", "inspect", CONTAINER_FORMAT])
            .args(names.iter().copied())
            .timeout(PODMAN_PATIENCE)
            .capture_output()
            .keep_log_tail(runtime::MESSAGE_BYTES);
        let completed = run(work, &inspect, "podman container inspect")?;
        found.extend(inspected(&completed.output));
        // One that went away meanwhile fails the command, not the others.
        if !completed.success() && !completed.log_tail.contains("no such") {
            return Err(runtime::unsuccessful(
                "podman container inspect",
                &completed,
            ));
        }
    }
    Ok(())
}

/// The newest run of the health check of `container`, if it exists and Podman
/// answers.
pub(crate) fn last_check(
    native: &Native,
    container: &str,
    work: &mut dyn Work,
) -> Option<HealthCheck> {
    let inspect = native
        .podman()
        .args(["container", "inspect", CONTAINER_FORMAT, container])
        .timeout(PODMAN_PATIENCE)
        .capture_output();
    let completed = work.run(&inspect).ok().filter(Completed::success)?;
    let (_, container) = inspected(&completed.output).next()?;
    container.last_check
}

/// The lines of [`CONTAINER_FORMAT`], by container name.
fn inspected(output: &[u8]) -> impl Iterator<Item = (String, Container)> {
    output
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Inspected>(line).ok())
        .map(|item| {
            let health = item.state.health.as_ref();
            let container = Container {
                digest: item.digest.and_then(|digest| digest.parse().ok()),
                health: health.and_then(|health| match health.status.as_str() {
                    "healthy" => Some(Health::Healthy),
                    "unhealthy" => Some(Health::Unhealthy),
                    "starting" => Some(Health::Starting),
                    _ => None,
                }),
                failing_streak: health.and_then(|health| health.failing_streak),
                last_check: health
                    .and_then(|health| health.log.as_ref()?.last())
                    .and_then(|check| {
                        Some(HealthCheck::new(
                            podman_time(&check.end)?,
                            check.exit_code,
                            &check.output,
                        ))
                    }),
                started_at: podman_time(&item.state.started_at).filter(|_| item.state.running),
                out_of_memory: item.state.oom_killed,
            };
            (item.name.trim_start_matches('/').to_owned(), container)
        })
}

/// A time as Podman's JSON writes it (Go's RFC 3339 with nanoseconds and a
/// zone, `2026-11-24T18:45:00.123456789+01:00`); `None` for the zero time
/// of a container that never started.
fn podman_time(text: &str) -> Option<Timestamp> {
    let (date, rest) = text.split_once('T')?;
    let (clock, zone) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0_i64)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (clock, zone) = rest.split_at(at);
        let (hours, minutes) = zone.get(1..)?.split_once(':')?;
        let minutes = hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?;
        (
            clock,
            if zone.starts_with('-') {
                -minutes
            } else {
                minutes
            },
        )
    };
    let (seconds, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let millis: String = fraction.chars().chain("000".chars()).take(3).collect();
    let local = Timestamp::parse_rfc3339(&format!("{date}T{seconds}.{millis}Z"))?;
    let utc = i64::try_from(local.unix_millis()).ok()? - zone * 60_000;
    Some(Timestamp::from_unix_millis(u64::try_from(utc).ok()?))
}

/// The most of journalctl's JSON one read takes: an entry is several times
/// the line it becomes, and the 1 MiB of [`LogText`] bounds the lines.
const JOURNAL_MAX_BYTES: usize = 16 * CAPTURE_MAX_BYTES;

/// The newest bytes of journalctl's standard error kept for an error.
const JOURNALCTL_ERRORS: usize = 1024;

/// What a failed journalctl means. systemd 257 exits 1 both when `--grep`
/// matched nothing (no output, no error text) and when the pattern is
/// invalid (`Bad pattern "(": missing closing parenthesis` on stderr),
/// checked natively on `ddae1f3`; only the text tells them apart.
fn unsuccessful(
    grep: Option<&vsdeploy_domain::logs::LogPattern>,
    completed: &Completed,
) -> Result<LogText, BackendError> {
    let errors = completed.log_tail.trim();
    match grep {
        Some(_)
            if completed.code == Some(1) && errors.is_empty() && completed.output.is_empty() =>
        {
            Ok(LogText {
                text: Vec::new(),
                truncated: false,
                cursor: None,
                lost: false,
            })
        }
        Some(pattern) if !errors.is_empty() => {
            let first = errors.lines().next().unwrap_or_default();
            Err(BackendError::refused(format!(
                "journalctl refused the pattern '{pattern}': {first}"
            )))
        }
        Some(_) | None => Err(crate::runtime::unsuccessful("journalctl", completed)),
    }
}

pub(crate) fn logs(
    native: &Native,
    plan: &Plan,
    request: &LogRequest<'_>,
    work: &mut dyn Work,
) -> Result<LogText, BackendError> {
    if !native.journal.is_dir() {
        return Err(BackendError::refused(
            "this host keeps no persistent journal, so the runtime account cannot read its logs; \
             an administrator creates /var/log/journal (or sets Storage=persistent) and restarts \
             systemd-journald",
        ));
    }
    let units = NativePlan::of(plan)?;
    if let Some(unknown) = request
        .services
        .iter()
        .find(|name| !units.services.contains_key(*name))
    {
        return Err(BackendError::refused(format!(
            "the active Plan has no service {unknown}"
        )));
    }
    let services: BTreeMap<&LogicalName, &NativeService> = units
        .services
        .iter()
        .filter(|(name, _)| request.services.is_empty() || request.services.contains(*name))
        .collect();
    // A cursor this backend did not issue is no error: the read starts
    // again from the newest lines and says lines may be missing (D21).
    let after = request
        .after
        .filter(|cursor| journal::is_cursor(cursor.as_str()));
    let lost = request.after.is_some() && after.is_none();
    if let Some(cursor) = after {
        if let Some(text) = read_journal(native, &services, request, Start::After(cursor), work)? {
            return Ok(text);
        }
        // journalctl could not seek to it: its entry was rotated away, so
        // the read answers from the oldest entry still there, marked (D21).
        return Ok(lost_from(read_journal(
            native,
            &services,
            request,
            Start::Oldest,
            work,
        )?));
    }
    let text = read_journal(native, &services, request, Start::Newest, work)?;
    Ok(if lost {
        lost_from(text)
    } else {
        text.unwrap_or_else(empty)
    })
}

fn empty() -> LogText {
    LogText {
        text: Vec::new(),
        truncated: false,
        cursor: None,
        lost: false,
    }
}

/// A read that started again because the cursor it was given could not be
/// used: lines may be missing.
fn lost_from(text: Option<LogText>) -> LogText {
    LogText {
        lost: true,
        ..text.unwrap_or_else(empty)
    }
}

/// A journalctl read that did not succeed. What systemd 257 answers when
/// `--grep` matched nothing (see `unsuccessful`) is an empty answer; after
/// a cursor anything else is a cursor it could not use (`None`).
fn failed_read(
    request: &LogRequest<'_>,
    after: Option<&LogCursor>,
    completed: &Completed,
) -> Result<Option<LogText>, BackendError> {
    let nothing = request.filter.grep.is_some()
        && completed.output.is_empty()
        && completed.log_tail.trim().is_empty();
    match after {
        // Nothing matched `--grep` since the cursor: it still holds.
        Some(cursor) if nothing && completed.code == Some(1) => Ok(Some(LogText {
            text: Vec::new(),
            truncated: false,
            cursor: Some(cursor.clone()),
            lost: false,
        })),
        Some(_) => Ok(None),
        None => unsuccessful(request.filter.grep.as_ref(), completed).map(Some),
    }
}

/// Where a journalctl read starts.
#[derive(Clone, Copy, Debug)]
enum Start<'c> {
    /// The newest `request.lines` lines: a first read.
    Newest,
    /// Every line since the entry the cursor names, that entry included.
    After(&'c LogCursor),
    /// The oldest `request.lines` lines still in the journal: a read whose
    /// cursor's entry was rotated away.
    Oldest,
}

/// One read of `services`, from `start`, oldest line first. `None` when
/// journalctl refused the cursor.
fn read_journal(
    native: &Native,
    services: &BTreeMap<&LogicalName, &NativeService>,
    request: &LogRequest<'_>,
    start: Start<'_>,
    work: &mut dyn Work,
) -> Result<Option<LogText>, BackendError> {
    let after = match start {
        Start::After(cursor) => Some(cursor),
        Start::Newest | Start::Oldest => None,
    };
    let raw = matches!(request.filter.sources, LogSources::Raw);
    let wanted = usize::try_from(request.lines).unwrap_or(usize::MAX);
    let mut entries = request.lines;
    let (completed, ordered, mut lines) = loop {
        let command = journal_command(native, services, request, start, entries);
        let completed = run(work, &command, "journalctl")?;
        if !completed.success() {
            return failed_read(request, after, &completed);
        }
        let ordered = if command.capture() == Capture::Head {
            journal::chronological(&completed.output)
        } else {
            completed.output.clone()
        };
        let lines = journal::lines(&ordered, services, raw);
        // The journal counts entries, the person the lines shown: container
        // IDs are entries `lines` leaves out, so older ones make up for them.
        let missing = wanted.saturating_sub(lines.len());
        let found = ordered
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .count();
        let more = found >= usize::try_from(entries).unwrap_or(usize::MAX);
        if !matches!(start, Start::Newest) || missing == 0 || !more {
            break (completed, ordered, lines);
        }
        entries = entries.saturating_add(u32::try_from(missing * 2).unwrap_or(u32::MAX));
    };
    let (first, newest) = journal::cursors(&ordered);
    let mut gap = false;
    if let Some(cursor) = after {
        if first.as_deref() == Some(cursor.as_str()) {
            // The entry the earlier answer ended with: not again.
            let rest = ordered
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(&[][..], |end| &ordered[end + 1..]);
            lines = journal::lines(rest, services, raw);
        } else {
            // Its entry is gone: what follows starts at the oldest line left.
            gap = !ordered.is_empty() && !completed.truncated;
        }
    } else if matches!(start, Start::Newest) {
        lines.drain(..lines.len().saturating_sub(wanted));
    }
    let cursor = newest
        .and_then(|text| LogCursor::new(text).ok())
        .or_else(|| after.cloned());
    let (text, cut) = newest_text(&lines);
    Ok(Some(LogText {
        text,
        truncated: completed.truncated || cut,
        cursor,
        lost: gap,
    }))
}

/// The journalctl command of one read, of at most `entries` entries unless it
/// starts after a cursor.
fn journal_command(
    native: &Native,
    services: &BTreeMap<&LogicalName, &NativeService>,
    request: &LogRequest<'_>,
    start: Start<'_>,
    entries: u32,
) -> NativeCommand {
    // `--cursor` starts at the entry itself, so the answer shows whether it
    // is still there; `--lines` bounds the other reads, `+` from the head.
    // journalctl takes only one of `--since` and `--cursor`; the cursor is
    // past the start anyway.
    let (bound, since) = match start {
        Start::Newest => (format!("--lines={entries}"), request.filter.since),
        Start::After(cursor) => (format!("--cursor={}", cursor.as_str()), None),
        Start::Oldest => (format!("--lines=+{entries}"), request.filter.since),
    };
    let filter = LogFilter {
        since,
        ..request.filter.clone()
    };
    let command = journal::selection(services, &filter)
        .into_iter()
        .chain(journal::format())
        .fold(native.journalctl(), NativeCommand::arg)
        .arg(bound)
        .timeout(Duration::from_secs(30))
        .capture_limit(JOURNAL_MAX_BYTES)
        .keep_log_tail(JOURNALCTL_ERRORS);
    // With `--grep`, `--lines=N` makes journalctl walk back from the tail
    // and print the newest matches newest first (systemd v257,
    // journalctl.c: `arg_reverse = true`); every other read is in order.
    // The newest are kept either way: the head of a newest-first answer,
    // the tail of one in order.
    if matches!(start, Start::Newest) && request.filter.grep.is_some() {
        command.capture_head()
    } else {
        command.capture_tail()
    }
}

/// The newest `lines` that fit into the bound of [`LogText`], and whether
/// older ones were dropped.
fn newest_text(lines: &[String]) -> (Vec<u8>, bool) {
    let mut size = 0;
    let kept = lines
        .iter()
        .rev()
        .take_while(|line| {
            size += line.len();
            size <= CAPTURE_MAX_BYTES
        })
        .count();
    let text = lines[lines.len() - kept..].concat().into_bytes();
    (text, kept < lines.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::logs::LogPattern;

    #[test]
    fn podman_times_and_unit_results_read_in_neutral_terms() {
        let at = |text| podman_time(text).map(Timestamp::unix_millis);
        assert_eq!(at("2023-11-14T22:13:20Z"), Some(1_700_000_000_000));
        assert_eq!(at("2023-11-14T22:13:20.5Z"), Some(1_700_000_000_500));
        assert_eq!(
            at("2023-11-14T17:13:20.123456789-05:00"),
            Some(1_700_000_000_123)
        );
        assert_eq!(at("0001-01-01T00:00:00Z"), None, "never started");
        assert_eq!(at(""), None);
        assert_eq!(
            last_exit("exit-code", "3"),
            Some(LastExit::Exited { code: 3 })
        );
        assert_eq!(last_exit("core-dump", "0"), Some(LastExit::Killed));
        assert_eq!(last_exit("timeout", "0"), Some(LastExit::TimedOut));
        assert_eq!(last_exit("oom-kill", "0"), Some(LastExit::OutOfMemory));
        assert_eq!(last_exit("success", "0"), None);
        assert_eq!(accounted("18446744073709551615"), None);
        assert_eq!(accounted("[not set]"), None);
        assert_eq!(accounted("4096"), Some(4096));
    }

    fn ended(code: i32, errors: &str) -> Completed {
        let mut completed = Completed::new(Some(code), Vec::new());
        completed.log_tail = errors.to_owned();
        completed
    }

    /// As systemd 257 answered on a disposable VM: exit 1 and nothing for no
    /// match, exit 1 and a message for a bad pattern.
    #[test]
    fn no_match_is_an_empty_answer_and_a_bad_pattern_says_why() {
        let pattern = LogPattern::new("(").unwrap();
        let empty = unsuccessful(Some(&pattern), &ended(1, "")).unwrap();
        assert!(empty.text.is_empty() && !empty.truncated);
        let bad = unsuccessful(
            Some(&pattern),
            &ended(1, "Bad pattern \"(\": missing closing parenthesis\n"),
        )
        .unwrap_err();
        assert_eq!(
            bad.to_string(),
            "journalctl refused the pattern '(': Bad pattern \"(\": missing closing parenthesis"
        );
        assert!(
            unsuccessful(None, &ended(1, "")).is_err(),
            "without --grep, 1 is a failure"
        );
        assert!(unsuccessful(Some(&pattern), &ended(2, "")).is_err());
    }
}
