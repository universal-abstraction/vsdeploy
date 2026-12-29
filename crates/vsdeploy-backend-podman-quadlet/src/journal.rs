//! The journald side of the `Logs` port (D32, server.md B8): a log filter
//! becomes journalctl's own matches, so the journal selects and counts the
//! lines; each entry it returns becomes one `TIME SERVICE MESSAGE` line.
//!
//! Where an Installation's lines are in the runtime account's journal, as
//! read from Podman 5.4.2 and systemd 257 (`journal_samples.jsonl`):
//!
//! | Source | Written by | Told apart by |
//! | --- | --- | --- |
//! | the application's stdout and stderr | conmon, Podman's journald log driver | `CONTAINER_NAME` (kept across re-created containers); `PRIORITY` 6 stdout, 3 stderr |
//! | the service manager about a unit | the user's systemd (`_SYSTEMD_USER_UNIT=init.scope`) | `USER_UNIT`, `MESSAGE_ID`, `PRIORITY` |
//! | Podman's events | `podman` in the unit, health checks in a transient unit of their own | `PODMAN_EVENT`, `PODMAN_NAME`, `PODMAN_HEALTH_STATUS`; every health event has `PRIORITY` 5, healthy ones included |
//! | what Podman's commands print (why a container did not start; also the ID of each one started or removed) | `podman` in the unit | `_COMM=podman`, `_TRANSPORT=stdout`, no `CONTAINER_NAME` |
use crate::render::NativeService;
use serde::Deserialize;
use std::collections::BTreeMap;
use vsdeploy_domain::{
    LogicalName, Timestamp,
    logs::{LogFilter, LogSources, LogStream, LogTime},
};

/// The highest syslog priority of a service-manager line the default
/// selection keeps: notice. A failed start, a failed result, a process that
/// exited or was killed are notice or worse, with or without a catalog ID;
/// starting, stopping, resource summaries and restart scheduling are info.
const MANAGER_NOTICE: u8 = 5;

/// One group of journal matches. journalctl(1): matches of one field are
/// alternatives, matches of different fields all apply, and groups joined
/// by `+` are alternatives.
#[derive(Debug, PartialEq, Eq)]
struct Group(Vec<(&'static str, String)>);

/// The groups that select `sources` of `services`.
fn groups(services: &BTreeMap<&LogicalName, &NativeService>, sources: LogSources) -> Vec<Group> {
    let each = |field: &'static str, value: fn(&NativeService) -> &str| {
        services
            .values()
            .map(move |service| (field, value(service).to_owned()))
    };
    let containers = || each("CONTAINER_NAME", |service| &service.container);
    let units = || each("USER_UNIT", |service| &service.unit);
    let output = |stream: Option<LogStream>| {
        let mut matches: Vec<_> = containers().collect();
        matches.extend(stream.map(|stream| match stream {
            LogStream::Stdout => ("PRIORITY", "6".to_owned()),
            LogStream::Stderr => ("PRIORITY", "3".to_owned()),
        }));
        Group(matches)
    };
    let health = |statuses: &[&str]| {
        let mut matches: Vec<_> = each("PODMAN_NAME", |service| &service.container).collect();
        matches.extend(
            statuses
                .iter()
                .map(|status| ("PODMAN_HEALTH_STATUS", (*status).to_owned())),
        );
        Group(matches)
    };
    let failures = || {
        let mut matches: Vec<_> = units().collect();
        matches.extend((0..=MANAGER_NOTICE).map(|priority| ("PRIORITY", priority.to_string())));
        Group(matches)
    };
    // Podman prints its errors with no field that marks them, next to the
    // container IDs [`lines`] leaves out.
    let podman = || {
        let mut matches: Vec<_> = each("_SYSTEMD_USER_UNIT", |service| &service.unit).collect();
        matches.push(("_COMM", "podman".to_owned()));
        matches.push(("_TRANSPORT", "stdout".to_owned()));
        Group(matches)
    };
    match sources {
        LogSources::Failures => vec![failures(), podman(), health(&["unhealthy"])],
        LogSources::Application { stream } => {
            vec![output(stream), failures(), podman(), health(&["unhealthy"])]
        }
        LogSources::Events { stream } => vec![
            output(stream),
            Group(units().collect()),
            podman(),
            health(&["unhealthy", "starting"]),
        ],
        LogSources::Raw => vec![
            Group(each("_SYSTEMD_USER_UNIT", |service| &service.unit).collect()),
            Group(units().collect()),
            Group(containers().collect()),
            Group(each("PODMAN_NAME", |service| &service.container).collect()),
        ],
    }
}

/// journalctl's arguments that select what `filter` asks for from the units
/// and containers of `services`, before `--output` and `--lines`.
pub(crate) fn selection(
    services: &BTreeMap<&LogicalName, &NativeService>,
    filter: &LogFilter,
) -> Vec<String> {
    let mut args = Vec::new();
    for (index, Group(matches)) in groups(services, filter.sources).into_iter().enumerate() {
        if index > 0 {
            args.push("+".to_owned());
        }
        args.extend(
            matches
                .into_iter()
                .map(|(field, value)| format!("{field}={value}")),
        );
    }
    args.extend(
        filter
            .since
            .map(|time| format!("--since={}", time_arg(time))),
    );
    args.extend(
        filter
            .until
            .map(|time| format!("--until={}", time_arg(time))),
    );
    args.extend(
        filter
            .grep
            .as_ref()
            .map(|pattern| format!("--grep={}", pattern.as_str())),
    );
    args
}

/// The fields of [`Entry`] and the cursor journalctl always adds; the other
/// fields of an entry are several times its text.
const FIELDS: &str = "_SYSTEMD_USER_UNIT,USER_UNIT,CONTAINER_NAME,PODMAN_EVENT,PODMAN_NAME,\
    PODMAN_HEALTH_STATUS,PODMAN_HEALTH_FAILING_STREAK,SYSLOG_IDENTIFIER,_COMM,MESSAGE_ID,MESSAGE";

/// The options that print the entries [`lines`] reads. `--all`: without it
/// journalctl's JSON gives fields over 4096 bytes as null, and a long line
/// would lose its message.
pub(crate) fn format() -> [String; 3] {
    [
        "--output=json".to_owned(),
        format!("--output-fields={FIELDS}"),
        "--all".to_owned(),
    ]
}

/// A time as systemd.time(7) writes it: `-600s` before now, `@SECONDS.MMM`
/// (fractional seconds keep the milliseconds of a time vsd printed).
fn time_arg(time: LogTime) -> String {
    match time {
        LogTime::Ago(seconds) => format!("-{seconds}s"),
        LogTime::At(at) => {
            let millis = at.unix_millis();
            format!("@{}.{:03}", millis / 1000, millis % 1000)
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Field {
    Text(String),
    Bytes(Vec<u8>),
}
impl Field {
    fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        }
    }
}

/// The fields of a journal entry `logs` reads (`journalctl --output=json`).
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "__REALTIME_TIMESTAMP")]
    time: String,
    #[serde(rename = "_SYSTEMD_USER_UNIT", default)]
    unit: Option<String>,
    #[serde(rename = "USER_UNIT", default)]
    about_unit: Option<String>,
    #[serde(rename = "CONTAINER_NAME", default)]
    container: Option<String>,
    #[serde(rename = "PODMAN_EVENT", default)]
    podman_event: Option<String>,
    #[serde(rename = "PODMAN_NAME", default)]
    podman_name: Option<String>,
    #[serde(rename = "PODMAN_HEALTH_STATUS", default)]
    health: Option<String>,
    #[serde(rename = "PODMAN_HEALTH_FAILING_STREAK", default)]
    failing_streak: Option<String>,
    #[serde(rename = "SYSLOG_IDENTIFIER", default)]
    identifier: Option<String>,
    #[serde(rename = "_COMM", default)]
    command: Option<String>,
    #[serde(rename = "MESSAGE_ID", default)]
    message_id: Option<String>,
    #[serde(rename = "MESSAGE", default)]
    message: Option<Field>,
}

/// Where a line came from, by the fields that say so.
enum Source {
    Application,
    Manager,
    PodmanEvent,
    Podman,
    Other(String),
}
impl Entry {
    fn source(&self) -> Source {
        if self.podman_event.is_some() {
            Source::PodmanEvent
        } else if self.container.is_some() {
            Source::Application
        } else if self.about_unit.is_some() || self.identifier.as_deref() == Some("systemd") {
            Source::Manager
        } else if self.command.as_deref() == Some("podman") {
            Source::Podman
        } else {
            Source::Other(
                self.identifier
                    .clone()
                    .or_else(|| self.command.clone())
                    .unwrap_or_else(|| "-".to_owned()),
            )
        }
    }
}

/// The service manager's messages by their catalog ID (`sd-messages.h`),
/// told in a few words instead of the unit's name and description.
const MANAGER_WORDS: [(&str, &str); 5] = [
    ("7d4958e842da4a758f6c1cdc7b36dcc5", "starting"),
    ("39f53479d3a045ac8e11786248231fbf", "started"),
    ("de5b426a63be47a7b6ac3eaac82e2f6f", "stopping"),
    (STOPPED, "stopped"),
    ("be02cf6855d2428ba40df7e9d022f03d", "failed to start"),
];

/// The catalog ID of "stopped": what a unit logged before it belongs to an
/// earlier start.
const STOPPED: &str = "9d1aaa27d60140bd96365438aad20286";

/// Whether `text` has the form of a journald cursor
/// (`s=…;i=…;b=…;m=…;t=…;x=…`, lower case hex): the only tokens this backend
/// issues, so the only ones it hands to journalctl.
pub(crate) fn is_cursor(text: &str) -> bool {
    let fields: Vec<&str> = text.split(';').collect();
    let names = ["s", "i", "b", "m", "t", "x"];
    fields.len() == names.len()
        && fields.iter().zip(names).all(|(field, name)| {
            field.split_once('=').is_some_and(|(key, value)| {
                key == name
                    && !value.is_empty()
                    && value
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
        })
}

/// The cursors of the first and the last entry of journalctl's JSON output.
pub(crate) fn cursors(output: &[u8]) -> (Option<String>, Option<String>) {
    #[derive(Deserialize)]
    struct Cursor {
        #[serde(rename = "__CURSOR")]
        cursor: String,
    }
    let found: Vec<String> = output
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Cursor>(line).ok())
        .map(|entry| entry.cursor)
        .collect();
    (found.first().cloned(), found.last().cloned())
}

/// journalctl's JSON output that came newest entry first, oldest first.
pub(crate) fn chronological(output: &[u8]) -> Vec<u8> {
    let mut entries: Vec<&[u8]> = output
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    entries.reverse();
    let mut ordered = Vec::with_capacity(output.len() + 1);
    for entry in entries {
        ordered.extend_from_slice(entry);
        ordered.push(b'\n');
    }
    ordered
}

/// One entry as `logs` shows it.
struct Shown<'s> {
    time: String,
    /// The logical name of its service, or `-`.
    service: &'s str,
    source: Source,
    /// The message, after its source unless it is the application's.
    text: String,
    /// The service manager's word that the unit stopped.
    stopped: bool,
    /// Podman's word that the health check of the service failed.
    unhealthy: bool,
}

/// The entries of journalctl's JSON output, as they come. A line cut by the
/// output bound is skipped, and so is the ID of a container Podman started or
/// removed unless `raw`: it says nothing went wrong.
fn shown<'s>(
    output: &[u8],
    services: &BTreeMap<&'s LogicalName, &'s NativeService>,
    raw: bool,
) -> Vec<Shown<'s>> {
    let by_unit: BTreeMap<&str, (&LogicalName, &NativeService)> = services
        .iter()
        .map(|(name, service)| (service.unit.as_str(), (*name, *service)))
        .collect();
    let by_container: BTreeMap<&str, &LogicalName> = services
        .iter()
        .map(|(name, service)| (service.container.as_str(), *name))
        .collect();
    output
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
        .filter_map(|entry| {
            let micros: u64 = entry.time.parse().unwrap_or_default();
            // systemd writes about a unit from init.scope: the unit it is about
            // is USER_UNIT; a health check runs in a transient unit of its own.
            let owner = [&entry.unit, &entry.about_unit]
                .into_iter()
                .flatten()
                .find_map(|unit| by_unit.get(unit.as_str()));
            let service = owner
                .map(|(name, _)| *name)
                .or_else(|| {
                    [&entry.container, &entry.podman_name]
                        .into_iter()
                        .flatten()
                        .find_map(|container| by_container.get(container.as_str()).copied())
                })
                .map_or("-", LogicalName::as_str);
            let message = entry.message.as_ref().map_or_default(Field::text);
            let message = message.strip_suffix('\n').unwrap_or(&message);
            let source = entry.source();
            let text = match &source {
                Source::Podman if !raw && is_container_id(message) => return None,
                Source::Application => message.to_owned(),
                Source::PodmanEvent if !raw => format!("podman: {}", podman_event(&entry, message)),
                Source::PodmanEvent | Source::Podman => format!("podman: {message}"),
                Source::Manager if raw => format!("systemd: {message}"),
                Source::Manager => {
                    let unit = owner.map(|(_, native)| native.unit.as_str());
                    format!(
                        "systemd: {}",
                        manager_line(entry.message_id.as_deref(), unit, message)
                    )
                }
                Source::Other(identifier) => format!("{identifier}: {message}"),
            };
            Some(Shown {
                time: Timestamp::from_unix_millis(micros / 1000).rfc3339(),
                service,
                source,
                text,
                stopped: entry.message_id.as_deref() == Some(STOPPED),
                unhealthy: entry.health.as_deref() == Some("unhealthy"),
            })
        })
        .collect()
}

fn is_container_id(message: &str) -> bool {
    message.len() == 64 && message.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `TIME SERVICE MESSAGE` lines of journalctl's JSON output, oldest first.
/// The application's output is as it wrote it, without the newline conmon
/// keeps; any other line starts with its source (`systemd: `, `podman: `),
/// and is shortened unless `raw`.
pub(crate) fn lines(
    output: &[u8],
    services: &BTreeMap<&LogicalName, &NativeService>,
    raw: bool,
) -> Vec<String> {
    shown(output, services, raw)
        .into_iter()
        .map(|entry| format!("{} {} {}\n", entry.time, entry.service, entry.text))
        .collect()
}

/// journalctl's arguments for what [`explanation`] reads: the default lines of
/// `service` and where it stopped last.
pub(crate) fn explanation_selection(name: &LogicalName, service: &NativeService) -> Vec<String> {
    let filter = LogFilter {
        sources: LogSources::default(),
        since: None,
        until: None,
        grep: None,
    };
    let mut args = selection(&[(name, service)].into(), &filter);
    args.extend([
        "+".to_owned(),
        format!("USER_UNIT={}", service.unit),
        format!("MESSAGE_ID={STOPPED}"),
    ]);
    args.extend(format());
    args
}

/// Why a service failed, in its own words.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Explanation {
    /// Oldest first, each line once, indented as it was written.
    pub(crate) lines: Vec<String>,
    /// Its health check failed.
    pub(crate) unhealthy: bool,
}

/// Why `service` failed: what the application said since the unit was last
/// stopped, so nothing of the version before it. Podman's lines are the answer
/// when the application said nothing, and those of the service manager, which
/// only says that it failed, when there are no others.
pub(crate) fn explanation(
    output: &[u8],
    name: &LogicalName,
    service: &NativeService,
) -> Explanation {
    let entries = shown(output, &[(name, service)].into(), false);
    let start = entries
        .iter()
        .rposition(|entry| entry.stopped)
        .map_or(0, |at| at + 1);
    let entries = &entries[start..];
    let lines = |of: fn(&Source) -> bool| {
        let mut lines: Vec<String> = Vec::new();
        let told = entries
            .iter()
            .filter(|entry| of(&entry.source) && says_something(&entry.text));
        // A crash loop repeats itself; the newest of equal lines stays.
        for entry in told.rev() {
            let line = entry.text.trim_end().to_owned();
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        lines.reverse();
        lines
    };
    let lines = [
        lines(|source| matches!(source, Source::Application)),
        lines(|source| matches!(source, Source::Podman | Source::Other(_))),
        lines(|source| matches!(source, Source::Manager)),
    ];
    Explanation {
        lines: lines
            .into_iter()
            .find(|lines| !lines.is_empty())
            .unwrap_or_default(),
        unhealthy: entries.iter().any(|entry| entry.unhealthy),
    }
}

/// Not the underline of a traceback, an empty line or a stack frame
/// (`    at main (app.js:1:7)`), which push the error itself out of a tail.
fn says_something(line: &str) -> bool {
    let text = line.trim_start();
    let frame = text.len() < line.len() && text.starts_with("at ");
    !frame && text.contains(char::is_alphanumeric)
}

/// A Podman event in short: a health status with its failing streak, else
/// the event's message.
fn podman_event(entry: &Entry, message: &str) -> String {
    match (&entry.health, &entry.failing_streak) {
        (Some(status), Some(streak)) if status != "healthy" && streak != "0" => {
            format!("health {status}, failing streak {streak}")
        }
        (Some(status), _) => format!("health {status}"),
        (None, _) => message.to_owned(),
    }
}

/// A service-manager line about `unit` without the unit's name: a few words
/// for a known message, else the message after its `UNIT: ` prefix.
fn manager_line(message_id: Option<&str>, unit: Option<&str>, message: &str) -> String {
    if let Some((_, words)) = MANAGER_WORDS.iter().find(|(id, _)| Some(*id) == message_id) {
        return (*words).to_owned();
    }
    unit.and_then(|unit| message.strip_prefix(unit))
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(message)
        .to_owned()
}

#[cfg(test)]
mod tests {
    //! `journal_samples.jsonl`: real entries of the runtime accounts' user
    //! journals of a test host (Debian 13, Podman 5.4.2,
    //! systemd 257.13), with only the fields `logs` uses and their values
    //! unchanged: one of each kind of line `--failures`, the default, `-v`
    //! and `-vv` must keep or leave out.
    use super::*;
    use vsdeploy_domain::logs::LogPattern;

    const SAMPLES: &str = include_str!("journal_samples.jsonl");
    const PREFIX: &str =
        "vsdeploy-ba2ce670-6133-4834-b1ac-6e4c354b75d0-09fbe3bc-4449-45bb-bec5-a7bb134ce738-0";

    fn native(name: &str) -> NativeService {
        serde_json::from_value(serde_json::json!({
            "unit": format!("{PREFIX}-{name}.service"),
            "container": format!("{PREFIX}-{name}"),
            "healthcheck": true,
            "start_timeout": 30,
            "stop_timeout": 30,
        }))
        .unwrap()
    }

    /// journalctl(1)'s rule over one entry, to test the groups on real
    /// entries without a journal.
    fn selects(groups: &[Group], entry: &BTreeMap<String, String>) -> bool {
        groups.iter().any(|Group(matches)| {
            let mut fields: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (field, value) in matches {
                fields.entry(field).or_default().push(value);
            }
            fields.iter().all(|(field, values)| {
                entry
                    .get(*field)
                    .is_some_and(|found| values.contains(&found.as_str()))
            })
        })
    }

    /// The lines `sources` selects from the samples, as `logs` prints them.
    fn read(sources: LogSources) -> Vec<String> {
        let names: Vec<LogicalName> = ["api", "redis", "scheduler", "worker"]
            .into_iter()
            .map(|name| LogicalName::new(name).unwrap())
            .collect();
        let natives: Vec<NativeService> = names.iter().map(|name| native(name.as_str())).collect();
        let services: BTreeMap<_, _> = names.iter().zip(&natives).collect();
        let groups = groups(&services, sources);
        let selected: Vec<&str> = SAMPLES
            .lines()
            .filter(|line| selects(&groups, &serde_json::from_str(line).unwrap()))
            .collect();
        let raw = matches!(sources, LogSources::Raw);
        lines(selected.join("\n").as_bytes(), &services, raw)
            .iter()
            .map(|line| line.trim_end().split_once(' ').unwrap().1.to_owned())
            .collect()
    }

    #[test]
    fn the_default_is_the_output_and_what_went_wrong() {
        assert_eq!(
            read(LogSources::default()),
            [
                "worker processed 7a1cc57c-cc6b-41d0-b22f-f31284de6d69 scheduler",
                "scheduler scheduled 01b8f7b8-b066-4267-9434-301bbabe3788",
                "api 127.0.0.1 - - [24/Nov/2026 18:42:13] \"GET /health HTTP/1.1\" 200 -",
                "api 127.0.0.1 - - [24/Nov/2026 18:45:29] \"GET /health HTTP/1.1\" 503 -",
                "api podman: health unhealthy, failing streak 2",
                "api systemd: Main process exited, code=exited, status=137/n/a",
                "api systemd: Killing process 13824 (podman) with signal SIGKILL.",
                "api systemd: Failed with result 'exit-code'.",
                "api systemd: failed to start",
            ]
        );
    }

    #[test]
    fn events_add_the_lifecycle_and_raw_is_everything_about_the_services() {
        let events = read(LogSources::Events { stream: None });
        for line in [
            "worker systemd: starting",
            "worker systemd: started",
            "worker systemd: stopping",
            "worker systemd: stopped",
        ] {
            assert!(
                events.iter().any(|shown| shown == line),
                "{line}: {events:#?}"
            );
        }
        assert!(
            events.iter().all(|line| !line.contains("health healthy")),
            "{events:#?}"
        );
        let raw = read(LogSources::Raw);
        assert!(
            raw.iter().any(
                |line| line.contains("health_status") && line.contains("health_status=healthy")
            ),
            "{raw:#?}"
        );
        assert!(
            raw.iter()
                .any(|line| line.starts_with("worker podman: 8816c0f5")),
            "{raw:#?}"
        );
        assert!(
            raw.iter().all(|line| !line.contains("<nwarn>")),
            "conmon's own warning belongs to no service"
        );
        assert_eq!(raw.len(), 18, "{raw:#?}");
    }

    #[test]
    fn failures_are_the_default_without_the_output() {
        let failures = read(LogSources::Failures);
        let default = read(LogSources::default());
        let without_output: Vec<&String> = default
            .iter()
            .filter(|line| line.contains(" systemd: ") || line.contains(" podman: "))
            .collect();
        assert_eq!(failures.iter().collect::<Vec<_>>(), without_output);
        assert_eq!(failures.len(), 5, "{failures:#?}");
    }

    #[test]
    fn a_stream_keeps_only_that_stream_of_the_output() {
        let stderr = read(LogSources::Application {
            stream: Some(LogStream::Stderr),
        });
        assert!(
            stderr.iter().any(|line| line.contains("503")),
            "{stderr:#?}"
        );
        assert!(
            stderr.iter().all(|line| !line.contains("processed")),
            "{stderr:#?}"
        );
        assert!(
            stderr.iter().any(|line| line.contains("failed to start")),
            "failures stay"
        );
    }

    #[test]
    fn groups_become_journalctl_arguments_with_the_bounds() {
        let api = LogicalName::new("api").unwrap();
        let a = native("api");
        let services: BTreeMap<_, _> = [(&api, &a)].into();
        let filter = LogFilter {
            sources: LogSources::Application {
                stream: Some(LogStream::Stdout),
            },
            since: Some(LogTime::Ago(600)),
            until: Some(LogTime::At(Timestamp::from_unix_millis(1_795_545_900_999))),
            grep: Some(LogPattern::new("Traceback").unwrap()),
        };
        let unit = format!("USER_UNIT={PREFIX}-api.service");
        let container = format!("{PREFIX}-api");
        let mut expected = vec![
            format!("CONTAINER_NAME={container}"),
            "PRIORITY=6".to_owned(),
            "+".to_owned(),
            unit,
        ];
        expected.extend((0..=5).map(|priority| format!("PRIORITY={priority}")));
        expected.extend([
            "+".to_owned(),
            format!("_SYSTEMD_USER_UNIT={PREFIX}-api.service"),
            "_COMM=podman".to_owned(),
            "_TRANSPORT=stdout".to_owned(),
            "+".to_owned(),
            format!("PODMAN_NAME={container}"),
            "PODMAN_HEALTH_STATUS=unhealthy".to_owned(),
            "--since=-600s".to_owned(),
            "--until=@1795545900.999".to_owned(),
            "--grep=Traceback".to_owned(),
        ]);
        assert_eq!(selection(&services, &filter), expected);
    }

    /// Lines of the unit `api` in the shape of the samples: who wrote each,
    /// and what.
    fn told(lines: &[(&str, &str)]) -> Vec<String> {
        explained(lines).lines
    }

    fn explained(lines: &[(&str, &str)]) -> Explanation {
        let service = native("api");
        let output: Vec<String> = lines
            .iter()
            .enumerate()
            .map(|(at, (who, message))| {
                let mut entry = serde_json::json!({
                    "__REALTIME_TIMESTAMP": (at * 1_000_000).to_string(),
                    "MESSAGE": message,
                });
                let fields: &[(&str, &str)] = match *who {
                    "app" => &[("CONTAINER_NAME", &service.container), ("_COMM", "conmon")],
                    "podman" => &[("_SYSTEMD_USER_UNIT", &service.unit), ("_COMM", "podman")],
                    "health" => &[
                        ("PODMAN_EVENT", "health_status"),
                        ("PODMAN_NAME", &service.container),
                        ("PODMAN_HEALTH_STATUS", message),
                    ],
                    "stopped" => &[("USER_UNIT", &service.unit), ("MESSAGE_ID", STOPPED)],
                    _ => &[("USER_UNIT", &service.unit)],
                };
                for (field, value) in fields {
                    entry[*field] = (*value).into();
                }
                entry.to_string()
            })
            .collect();
        let name = LogicalName::new("api").unwrap();
        explanation(output.join("\n").as_bytes(), &name, &service)
    }

    #[test]
    fn an_explanation_is_what_the_application_said_since_the_last_stop() {
        let lines = told(&[
            ("app", "an error of the version before"),
            ("stopped", "Stopped api."),
            ("app", "Traceback (most recent call last):"),
            ("app", "    ^^^^^^^^"),
            ("app", "KeyError: 'DATABASE_URL'"),
            ("systemd", "Failed with result 'exit-code'."),
            ("app", "Traceback (most recent call last):"),
            ("app", "  File \"app.py\", line 5"),
            ("app", "KeyError: 'DATABASE_URL'"),
            ("app", "    at main (app.js:1:7)"),
            ("app", ""),
            ("systemd", "Failed with result 'exit-code'."),
        ]);
        assert_eq!(
            lines,
            [
                "Traceback (most recent call last):",
                "  File \"app.py\", line 5",
                "KeyError: 'DATABASE_URL'"
            ],
            "a crash loop is told once, without what surrounds the error"
        );
    }

    #[test]
    fn an_explanation_falls_back_to_podman_and_then_to_the_service_manager() {
        let id = "8816c0f5".repeat(8);
        let port = "Error: cannot listen on 127.0.0.1:8080: address already in use";
        assert_eq!(
            told(&[
                ("podman", &id),
                ("podman", port),
                ("systemd", "Failed with result 'exit-code'."),
            ]),
            [format!("podman: {port}")]
        );
        assert_eq!(
            told(&[
                ("podman", &id),
                ("systemd", "Failed with result 'timeout'.")
            ]),
            ["systemd: Failed with result 'timeout'."]
        );
        assert_eq!(told(&[]), Vec::<String>::new());
    }

    #[test]
    fn an_explanation_says_whether_the_health_check_failed() {
        let failed = explained(&[("app", "listening"), ("health", "unhealthy")]);
        assert_eq!(failed.lines, ["listening"]);
        assert!(failed.unhealthy);
        assert!(!explained(&[("health", "starting")]).unhealthy);
        assert!(!explained(&[("health", "unhealthy"), ("stopped", "Stopped api.")]).unhealthy);
    }
}
