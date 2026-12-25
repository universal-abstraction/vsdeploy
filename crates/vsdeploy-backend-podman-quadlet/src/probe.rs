//! Reading what runs (B8): the declared checks, observation of an instance
//! and bounded logs. Log bytes are captured, never written to a log.
use crate::{
    journal, leftovers,
    native::{DIGEST_LABEL, Native, STORE_LABEL},
    render::{NativeCheck, NativePlan, NativeService},
    runtime::{run, write_configs},
};
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};
use vsdeploy_backend::{
    BackendError, CheckProgress, CheckRequest, InstanceStatus, LogRequest, LogText, NativeCommand,
    Observed, RunError, Work,
};
use vsdeploy_domain::{
    Digest, LogicalName, OperationId, PlanId, Timestamp,
    check::{CHECK_OUTPUT_MAX, CheckResult, CheckRun, CheckRunOutcome},
    logs::{LogCursor, LogFilter, LogSources},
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
            Err(RunError::TimedOut) => vsdeploy_backend::Completed {
                timed_out: true,
                elapsed: Duration::from_secs(check.timeout),
                ..vsdeploy_backend::Completed::new(None, Vec::new())
            },
            Err(RunError::Cancelled) => return Err(BackendError::Cancelled),
            Err(other) => return Err(BackendError::failed(format!("podman run: {other}"))),
        };
        let outcome = match completed.code {
            _ if completed.timed_out => CheckRunOutcome::TimedOut,
            Some(0) => CheckRunOutcome::Passed,
            Some(PODMAN_ERROR) => {
                return Err(BackendError::failed("podman run of a check"));
            }
            Some(code) => CheckRunOutcome::Exited { code },
            None => CheckRunOutcome::Signalled,
        };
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
/// Store's containers and one `podman container inspect` of them, matched
/// by container name. Only structured sources: JSON and unit properties.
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
    let containers = containers(native, work);
    let mut shown = shown.iter();
    let mut observed = BTreeMap::new();
    for (plan, native_plan) in rendered {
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
struct Listed {
    #[serde(rename = "Names", default)]
    names: Vec<String>,
}

#[derive(Deserialize)]
struct Inspected {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "State", default)]
    state: InspectedState,
    #[serde(rename = "Config", default)]
    config: InspectedConfig,
}

#[derive(Default, Deserialize)]
struct InspectedState {
    #[serde(rename = "Running", default)]
    running: bool,
    #[serde(rename = "StartedAt", default)]
    started_at: String,
    #[serde(rename = "OOMKilled", default)]
    oom_killed: bool,
    /// `Healthcheck` in Podman before 5.
    #[serde(rename = "Health", alias = "Healthcheck", default)]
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

#[derive(Default, Deserialize)]
struct InspectedConfig {
    #[serde(rename = "Labels", default)]
    labels: Option<BTreeMap<String, String>>,
}

/// The containers of the Store by name: `podman ps -a` names them, one
/// `podman container inspect` reads them; empty when Podman does not
/// answer in time.
fn containers(native: &Native, work: &mut dyn Work) -> BTreeMap<String, Container> {
    let list = native
        .podman()
        .args(["ps", "--all", "--format", "json"])
        .arg(format!("--filter=label={STORE_LABEL}={}", native.store))
        .timeout(PODMAN_PATIENCE)
        .capture_output();
    let Ok(listed) = work.run(&list) else {
        return BTreeMap::new();
    };
    let listed: Vec<Listed> = serde_json::from_slice(&listed.output).unwrap_or_default();
    let names: Vec<String> = listed
        .into_iter()
        .filter_map(|item| item.names.into_iter().next())
        .collect();
    if names.is_empty() {
        return BTreeMap::new();
    }
    let inspect = native
        .podman()
        .args(["container", "inspect"])
        .args(names)
        .timeout(PODMAN_PATIENCE)
        .capture_output();
    match work.run(&inspect) {
        Ok(completed) => inspected(&completed.output),
        Err(_) => BTreeMap::new(),
    }
}

/// `podman container inspect`'s JSON, by container name.
fn inspected(output: &[u8]) -> BTreeMap<String, Container> {
    let found: Vec<Inspected> = serde_json::from_slice(output).unwrap_or_default();
    found
        .into_iter()
        .map(|item| {
            let health = item.state.health.as_ref();
            let container = Container {
                digest: item
                    .config
                    .labels
                    .as_ref()
                    .and_then(|labels| labels.get(DIGEST_LABEL)?.parse().ok()),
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
        .collect()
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

/// The newest bytes of journalctl's standard error kept for an error.
const JOURNALCTL_ERRORS: usize = 1024;

/// What a failed journalctl means. systemd 257 exits 1 both when `--grep`
/// matched nothing (no output, no error text) and when the pattern is
/// invalid (`Bad pattern "(": missing closing parenthesis` on stderr),
/// checked natively on `ddae1f3`; only the text tells them apart.
fn unsuccessful(
    grep: Option<&vsdeploy_domain::logs::LogPattern>,
    completed: &vsdeploy_backend::Completed,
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
        Some(_) | None => Err(BackendError::failed("journalctl")),
    }
}

pub(crate) fn logs(
    native: &Native,
    plan: &Plan,
    request: &LogRequest<'_>,
    work: &mut dyn Work,
) -> Result<LogText, BackendError> {
    let probe = NativeCommand::new("test").args(["-d", "/var/log/journal"]);
    if !run(work, &probe, "test")?.success() {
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
    completed: &vsdeploy_backend::Completed,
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

/// One journalctl read of `services`, from `start`, oldest line first.
/// `None` when journalctl refused the cursor.
fn read_journal(
    native: &Native,
    services: &BTreeMap<&LogicalName, &NativeService>,
    request: &LogRequest<'_>,
    start: Start<'_>,
    work: &mut dyn Work,
) -> Result<Option<LogText>, BackendError> {
    // `--cursor` starts at the entry itself, so the answer shows whether it
    // is still there; `--lines` bounds the other reads, `+` from the head.
    let (bound, after) = match start {
        Start::Newest => (format!("--lines={}", request.lines), None),
        Start::After(cursor) => (format!("--cursor={}", cursor.as_str()), Some(cursor)),
        Start::Oldest => (format!("--lines=+{}", request.lines), None),
    };
    // journalctl takes only one of `--since` and `--cursor`; the cursor is
    // past the start anyway.
    let filter = LogFilter {
        since: request.filter.since.filter(|_| after.is_none()),
        ..request.filter.clone()
    };
    // With `--grep`, `--lines=N` makes journalctl walk back from the tail
    // and print the newest matches newest first (systemd v257,
    // journalctl.c: `arg_reverse = true`); every other read is in order.
    // The newest are kept either way: the head of a newest-first answer,
    // the tail of one in order.
    let reversed = matches!(start, Start::Newest) && request.filter.grep.is_some();
    let command = journal::selection(services, &filter)
        .into_iter()
        .fold(native.journalctl(), NativeCommand::arg)
        // `--all`: without it journalctl's JSON gives fields over 4096 bytes
        // as null, and a long line would lose its message.
        .args(["--output=json", "--all", &bound])
        .timeout(Duration::from_secs(30));
    let command = if reversed {
        command.capture_head()
    } else {
        command.capture_tail()
    }
    .keep_log_tail(JOURNALCTL_ERRORS);
    let completed = run(work, &command, "journalctl")?;
    if !completed.success() {
        return failed_read(request, after, &completed);
    }
    let raw = matches!(request.filter.sources, LogSources::Raw);
    let ordered = if reversed {
        journal::chronological(&completed.output)
    } else {
        completed.output.clone()
    };
    let (first, newest) = journal::cursors(&ordered);
    let mut output = ordered.as_slice();
    let mut gap = false;
    if let Some(cursor) = after {
        if first.as_deref() == Some(cursor.as_str()) {
            // The line the earlier answer ended with: not again.
            output = output
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(&[][..], |end| &output[end + 1..]);
        } else {
            // Its entry is gone: what follows starts at the oldest line left.
            gap = !ordered.is_empty() && !completed.truncated;
        }
    }
    let cursor = newest
        .and_then(|text| LogCursor::new(text).ok())
        .or_else(|| after.cloned());
    Ok(Some(LogText {
        text: journal::lines(output, services, raw),
        truncated: completed.truncated,
        cursor,
        lost: gap,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_backend::Completed;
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
