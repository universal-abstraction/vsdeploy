//! Services of manifest schema 4 (D20, docs/contracts/project.md): how each
//! process runs, as typed fields the backend turns into its native files.
use super::{
    CpuLimit, ManifestError, MemoryLimit, document, invalid,
    parse::{Declared, all, optional},
    problems::Problems,
};
use crate::check::{CheckName, DECLARED_CHECK_NAME_MAX};
use crate::value::{
    Argv, ConfigName, ContainerUser, EnvName, LogicalName, MountPath, parse_duration,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// What a deploy may do to a service whose definition changed (D23). A
/// service whose definition is unchanged keeps running either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum OnChange {
    /// Replaced by the deploy.
    Restart,
    /// The deploy refuses until the service is named (`--restart SERVICE`),
    /// such as a database whose restart is downtime for every client.
    Confirm,
}

/// Capabilities a service may add, a rule of vsd: every other one is
/// dropped and cannot be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    Chown,
    DacOverride,
    Fowner,
    Fsetid,
    Kill,
    NetBindService,
    Setfcap,
    Setgid,
    Setpcap,
    Setuid,
    SysChroot,
}
impl Capability {
    const ALL: [Self; 11] = [
        Self::Chown,
        Self::DacOverride,
        Self::Fowner,
        Self::Fsetid,
        Self::Kill,
        Self::NetBindService,
        Self::Setfcap,
        Self::Setgid,
        Self::Setpcap,
        Self::Setuid,
        Self::SysChroot,
    ];
    /// The name without the `CAP_` prefix, as the manifest writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chown => "CHOWN",
            Self::DacOverride => "DAC_OVERRIDE",
            Self::Fowner => "FOWNER",
            Self::Fsetid => "FSETID",
            Self::Kill => "KILL",
            Self::NetBindService => "NET_BIND_SERVICE",
            Self::Setfcap => "SETFCAP",
            Self::Setgid => "SETGID",
            Self::Setpcap => "SETPCAP",
            Self::Setuid => "SETUID",
            Self::SysChroot => "SYS_CHROOT",
        }
    }
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix("CAP_").unwrap_or(text);
        Self::ALL.into_iter().find(|cap| cap.name() == text)
    }
}

/// A command run inside a service's container whose success means healthy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthCheck {
    test: Argv,
    interval: Duration,
    timeout: Duration,
    retries: u32,
    start_period: Duration,
}
impl HealthCheck {
    pub fn test(&self) -> &Argv {
        &self.test
    }
    pub fn interval(&self) -> Duration {
        self.interval
    }
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
    pub fn retries(&self) -> u32 {
        self.retries
    }
    pub fn start_period(&self) -> Duration {
        self.start_period
    }
    /// How long a start may take before the service must be healthy.
    pub fn deadline(&self) -> Duration {
        self.start_period + (self.interval + self.timeout) * self.retries
    }
}

/// Resource limits of a service's processes.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    memory: MemoryLimit,
    cpus: Option<CpuLimit>,
    pids: u32,
}
impl Limits {
    pub fn memory(&self) -> &MemoryLimit {
        &self.memory
    }
    pub fn cpus(&self) -> Option<CpuLimit> {
        self.cpus
    }
    pub fn pids(&self) -> u32 {
        self.pids
    }
}

/// One service: a process run from an artifact.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    on_change: OnChange,
    artifact: LogicalName,
    command: Option<Argv>,
    user: Option<ContainerUser>,
    environment: BTreeMap<EnvName, String>,
    env_file: Vec<ConfigName>,
    configs: BTreeMap<ConfigName, MountPath>,
    volumes: BTreeMap<LogicalName, MountPath>,
    tmpfs: BTreeMap<MountPath, MemoryLimit>,
    read_only: bool,
    cap_add: BTreeSet<Capability>,
    ports: BTreeMap<LogicalName, u16>,
    networks: BTreeMap<LogicalName, BTreeSet<LogicalName>>,
    expects_network: bool,
    internet: bool,
    depends_on: BTreeSet<LogicalName>,
    healthcheck: Option<HealthCheck>,
    stop_grace_period: Duration,
    limits: Limits,
}
impl Service {
    pub fn on_change(&self) -> OnChange {
        self.on_change
    }
    pub fn artifact(&self) -> &LogicalName {
        &self.artifact
    }
    /// The command, else the image's own.
    pub fn command(&self) -> Option<&Argv> {
        self.command.as_ref()
    }
    /// The user, else the image's own.
    pub fn user(&self) -> Option<&ContainerUser> {
        self.user.as_ref()
    }
    /// Literal, non-secret variables.
    pub fn environment(&self) -> &BTreeMap<EnvName, String> {
        &self.environment
    }
    /// Configs read as environment files, in order.
    pub fn env_file(&self) -> &[ConfigName] {
        &self.env_file
    }
    /// Configs mounted read-only at these paths; the service sees no others.
    pub fn configs(&self) -> &BTreeMap<ConfigName, MountPath> {
        &self.configs
    }
    /// Resources mounted at these paths.
    pub fn volumes(&self) -> &BTreeMap<LogicalName, MountPath> {
        &self.volumes
    }
    pub fn tmpfs(&self) -> &BTreeMap<MountPath, MemoryLimit> {
        &self.tmpfs
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    pub fn cap_add(&self) -> &BTreeSet<Capability> {
        &self.cap_add
    }
    /// Named TCP ports the service listens on inside its container.
    pub fn ports(&self) -> &BTreeMap<LogicalName, u16> {
        &self.ports
    }
    /// The networks it needs besides the private one of its Installation, by
    /// the Project's name for each, with the names the service carries there.
    /// Which network of the Store each one is, the Installation says.
    pub fn networks(&self) -> &BTreeMap<LogicalName, BTreeSet<LogicalName>> {
        &self.networks
    }
    /// What Releases published before there was [`Self::networks`] have
    /// instead: a reminder, which a new Release may not use.
    pub fn expects_network(&self) -> bool {
        self.expects_network
    }
    /// Whether it may open connections to the internet and to the host. One
    /// that may not still talks to the services of its Installation and to
    /// the members of the networks it joins, and still answers on its
    /// published ports (D57).
    pub fn internet(&self) -> bool {
        self.internet
    }
    pub fn depends_on(&self) -> &BTreeSet<LogicalName> {
        &self.depends_on
    }
    pub fn healthcheck(&self) -> Option<&HealthCheck> {
        self.healthcheck.as_ref()
    }
    pub fn stop_grace_period(&self) -> Duration {
        self.stop_grace_period
    }
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
    /// Every path something is mounted at.
    fn mount_paths(&self) -> impl Iterator<Item = &MountPath> {
        self.configs
            .values()
            .chain(self.volumes.values())
            .chain(self.tmpfs.keys())
    }
}

/// A configuration check run before Promote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckSpec {
    name: CheckName,
    service: LogicalName,
    command: Argv,
    timeout: Duration,
}
impl CheckSpec {
    /// Its name in the manifest, or the default after its service (D40).
    pub fn name(&self) -> CheckName {
        self.name
    }
    /// The service whose user, environment and configs the check runs with.
    pub fn service(&self) -> &LogicalName {
        &self.service
    }
    pub fn command(&self) -> &Argv {
        &self.command
    }
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

/// A duration written as whole hours, minutes and seconds, largest first:
/// `30s`, `2m`, `1h`, `1m30s`, `1h15m`; within `min..=max`. The one form of
/// every duration of the manifest.
pub(super) fn duration(
    field: &str,
    text: Option<&str>,
    default: Duration,
    range: (Duration, Duration),
) -> Result<Duration, ManifestError> {
    Ok(optional_duration(field, text, range)?.unwrap_or(default))
}

/// [`duration`] of a field that has no default.
pub(super) fn optional_duration(
    field: &str,
    text: Option<&str>,
    (min, max): (Duration, Duration),
) -> Result<Option<Duration>, ManifestError> {
    let Some(text) = text else {
        return Ok(None);
    };
    match parse_duration(text) {
        Some(found) if (min..=max).contains(&found) => Ok(Some(found)),
        Some(_) | None => Err(invalid(
            field,
            format!(
                "expected a duration such as 30s, 2m, 1h or 1m30s from {} to {}",
                spelled(min),
                spelled(max)
            ),
        )),
    }
}

/// A bound as the manifest writes it.
fn spelled(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0 => "0s".to_owned(),
        _ if seconds.is_multiple_of(3600) => format!("{}h", seconds / 3600),
        _ if seconds.is_multiple_of(60) => format!("{}m", seconds / 60),
        _ => format!("{seconds}s"),
    }
}

const SECONDS: fn(u64) -> Duration = Duration::from_secs;

pub(super) fn service(
    field: &str,
    raw: document::Service,
    declared: &Declared,
    problems: &mut Problems<'_>,
) -> Option<Service> {
    declared.references(field, &raw, problems);
    let on_change = on_change(field, raw.on_change.as_deref(), problems);
    let artifact = artifact(field, raw.artifact, declared, problems);
    let command = optional(raw.command, |words| {
        problems.value(format!("{field}.command"), Argv::new(words))
    });
    let user = optional(raw.user, |user| {
        problems.value(format!("{field}.user"), ContainerUser::new(user))
    });
    let environment = environment(field, raw.environment, problems);
    let env_file = names(field, "env_file", raw.env_file, ConfigName::new, problems);
    let configs = mounts(field, "configs", raw.configs, ConfigName::new, problems);
    let volumes = mounts(field, "volumes", raw.volumes, LogicalName::new, problems);
    let tmpfs = tmpfs(field, raw.tmpfs, problems);
    let cap_add = capabilities(field, &raw.cap_add, problems);
    let ports = ports(field, raw.ports, problems);
    let networks = networks(field, raw.networks, problems);
    let depends_on = names(
        field,
        "depends_on",
        raw.depends_on,
        LogicalName::new,
        problems,
    );
    let healthcheck = optional(raw.healthcheck, |raw| healthcheck(field, raw, problems));
    let stop_grace_period = stop_grace_period(field, raw.stop_grace_period.as_deref(), problems);
    let limits = limits(field, raw.limits, problems);
    let service = Service {
        on_change: on_change?,
        artifact: artifact?,
        command: command?,
        user: user?,
        environment: environment?,
        env_file: env_file?,
        configs: configs?,
        volumes: volumes?,
        tmpfs: tmpfs?,
        read_only: raw.read_only.unwrap_or(true),
        cap_add: cap_add?,
        ports: ports?,
        networks: networks?,
        expects_network: raw.expects_network.unwrap_or(false),
        internet: raw.internet.unwrap_or(true),
        depends_on: depends_on?.into_iter().collect(),
        healthcheck: healthcheck?,
        stop_grace_period: stop_grace_period?,
        limits: limits?,
    };
    unique_mounts(field, &service, problems);
    Some(service)
}

fn artifact(
    field: &str,
    raw: Option<String>,
    declared: &Declared,
    problems: &mut Problems<'_>,
) -> Option<LogicalName> {
    let example = "artifact = \"NAME\" of an [artifacts.NAME]";
    let name = problems.required(field, "artifact", raw, example)?;
    let field = format!("{field}.artifact");
    let name = problems.value(&field, LogicalName::new(name))?;
    if !declared.artifacts.contains(name.as_str()) {
        problems.invalid(
            field,
            format!("{name} is not a declared artifact; add [artifacts.{name}]"),
        );
    }
    Some(name)
}

fn stop_grace_period(
    field: &str,
    raw: Option<&str>,
    problems: &mut Problems<'_>,
) -> Option<Duration> {
    let field = format!("{field}.stop_grace_period");
    let range = (SECONDS(1), SECONDS(300));
    problems.keep(duration(&field, raw, SECONDS(10), range))
}

fn on_change(field: &str, raw: Option<&str>, problems: &mut Problems<'_>) -> Option<OnChange> {
    match raw {
        None | Some("restart") => Some(OnChange::Restart),
        Some("confirm") => Some(OnChange::Confirm),
        Some(_) => {
            problems.invalid(format!("{field}.on_change"), "expected restart or confirm");
            None
        }
    }
}

fn environment(
    field: &str,
    raw: BTreeMap<String, String>,
    problems: &mut Problems<'_>,
) -> Option<BTreeMap<EnvName, String>> {
    all(raw.into_iter().map(|(key, text)| {
        let field = format!("{field}.environment.{key}");
        let name = problems.value(&field, EnvName::new(key));
        if text.chars().any(char::is_control) || text.len() > 4096 {
            problems.invalid(
                field,
                "expected at most 4096 bytes without control characters",
            );
            return None;
        }
        Some((name?, text))
    }))
}

fn names<T: PartialEq>(
    service: &str,
    key: &str,
    raw: Vec<String>,
    parse: fn(String) -> Result<T, crate::value::ValueError>,
    problems: &mut Problems<'_>,
) -> Option<Vec<T>> {
    let field = format!("{service}.{key}");
    let names: Vec<T> = all(raw
        .into_iter()
        .map(|name| problems.value(&field, parse(name))))?;
    if names
        .iter()
        .enumerate()
        .any(|(index, name)| names[..index].contains(name))
    {
        problems.invalid(field, "names an entry twice");
    }
    Some(names)
}

fn mounts<T: Ord>(
    service: &str,
    section: &str,
    raw: BTreeMap<String, String>,
    parse: fn(String) -> Result<T, crate::value::ValueError>,
    problems: &mut Problems<'_>,
) -> Option<BTreeMap<T, MountPath>> {
    all(raw.into_iter().map(|(key, path)| {
        let field = format!("{service}.{section}.{key}");
        let name = problems.value(&field, parse(key));
        let path = problems.value(field, MountPath::new(path));
        Some((name?, path?))
    }))
}

fn tmpfs(
    field: &str,
    raw: BTreeMap<String, String>,
    problems: &mut Problems<'_>,
) -> Option<BTreeMap<MountPath, MemoryLimit>> {
    all(raw.into_iter().map(|(path, size)| {
        let field = format!("{field}.tmpfs.{path}");
        let path = problems.value(&field, MountPath::new(path));
        let size = problems.value(field, MemoryLimit::new(&size));
        Some((path?, size?))
    }))
}

fn capabilities(
    field: &str,
    raw: &[String],
    problems: &mut Problems<'_>,
) -> Option<BTreeSet<Capability>> {
    all(raw.iter().map(|name| {
        let capability = Capability::parse(name);
        if capability.is_none() {
            problems.invalid(
                format!("{field}.cap_add"),
                format!("{name} is not a capability a service may add"),
            );
        }
        capability
    }))
}

fn ports(
    field: &str,
    raw: BTreeMap<String, u16>,
    problems: &mut Problems<'_>,
) -> Option<BTreeMap<LogicalName, u16>> {
    all(raw.into_iter().map(|(key, port)| {
        let field = format!("{field}.ports.{key}");
        let name = problems.value(&field, LogicalName::new(key));
        if port == 0 {
            problems.invalid(field, "expected a port from 1 to 65535");
        }
        Some((name?, port))
    }))
}

fn networks(
    field: &str,
    raw: Option<document::Networks>,
    problems: &mut Problems<'_>,
) -> Option<BTreeMap<LogicalName, BTreeSet<LogicalName>>> {
    let named: Vec<(String, Vec<String>)> = match raw {
        None => Vec::new(),
        Some(document::Networks::Joined(joined)) => {
            let joined = joined.into_iter();
            joined.map(|network| (network, Vec::new())).collect()
        }
        Some(document::Networks::Named(named)) => named.into_iter().collect(),
    };
    let section = format!("{field}.networks");
    let mut found = BTreeMap::new();
    for (network, aliases) in named {
        if network == "default" {
            problems.invalid(
                &section,
                "every service is on the private network of its Installation already; list only \
                 the networks it shares with other Installations",
            );
            return None;
        }
        let aliases = names(&section, &network, aliases, LogicalName::new, problems);
        let network = problems.value(&section, LogicalName::new(network))?;
        if found
            .insert(network, aliases?.into_iter().collect())
            .is_some()
        {
            problems.invalid(&section, "names an entry twice");
        }
    }
    Some(found)
}

fn healthcheck(
    field: &str,
    raw: document::HealthCheck,
    problems: &mut Problems<'_>,
) -> Option<HealthCheck> {
    let field = &format!("{field}.healthcheck");
    let example = "test = [\"PROGRAM\", \"ARGUMENT\"], run inside the container";
    let test = problems
        .required(field, "test", raw.test, example)
        .and_then(|words| problems.value(format!("{field}.test"), Argv::new(words)));
    let retries = raw.retries.unwrap_or(3);
    if !(1..=10).contains(&retries) {
        problems.invalid(format!("{field}.retries"), "expected 1 to 10");
    }
    let bounds = (SECONDS(1), SECONDS(300));
    let interval = problems.keep(duration(
        &format!("{field}.interval"),
        raw.interval.as_deref(),
        SECONDS(10),
        bounds,
    ));
    let timeout = problems.keep(duration(
        &format!("{field}.timeout"),
        raw.timeout.as_deref(),
        SECONDS(5),
        bounds,
    ));
    let start_period = problems.keep(duration(
        &format!("{field}.start_period"),
        raw.start_period.as_deref(),
        SECONDS(0),
        (SECONDS(0), SECONDS(600)),
    ));
    Some(HealthCheck {
        test: test?,
        interval: interval?,
        timeout: timeout?,
        retries,
        start_period: start_period?,
    })
}

fn limits(
    field: &str,
    raw: Option<document::Limits>,
    problems: &mut Problems<'_>,
) -> Option<Limits> {
    let raw = problems.required(field, "limits", raw, "limits = { memory = \"256m\" }")?;
    let field = &format!("{field}.limits");
    let memory = problems
        .required(field, "memory", raw.memory, "memory = \"256m\"")
        .and_then(|text| problems.value(format!("{field}.memory"), MemoryLimit::new(&text)));
    let cpus = optional(raw.cpus, |cpus| {
        problems.value(format!("{field}.cpus"), CpuLimit::new(cpus))
    });
    let pids = raw.pids.unwrap_or(512);
    if !(16..=65_536).contains(&pids) {
        problems.invalid(format!("{field}.pids"), "expected 16 to 65536");
    }
    Some(Limits {
        memory: memory?,
        cpus: cpus?,
        pids,
    })
}

fn unique_mounts(field: &str, service: &Service, problems: &mut Problems<'_>) {
    let paths: Vec<&MountPath> = service.mount_paths().collect();
    for (index, path) in paths.iter().enumerate() {
        for other in paths[index + 1..]
            .iter()
            .filter(|other| path.overlaps(other))
        {
            problems.invalid(field, format!("mounts at {path} and {other} overlap"));
        }
    }
}

/// The checks in their order, each with its name (D40): the one the
/// manifest gives, 1 to 32 lowercase letters, digits and `-`, or the default
/// after its service; unique within the manifest. `services` are the
/// declared ones.
pub(super) fn checks(
    raw: Vec<Option<document::Check>>,
    services: &BTreeSet<String>,
    problems: &mut Problems<'_>,
) -> Option<Vec<CheckSpec>> {
    let mut given: Vec<Option<CheckName>> = Vec::with_capacity(raw.len());
    let checks: Option<Vec<CheckSpec>> = all(raw.into_iter().enumerate().map(|(index, raw)| {
        let Some(raw) = raw else {
            given.push(None);
            return None;
        };
        let field = format!("checks[{index}].name");
        let name = optional(raw.name.as_deref(), |text| {
            problems.keep(declared_name(&field, text))
        });
        if let Some(Some(name)) = name
            && let Some(earlier) = given.iter().position(|other| other == &Some(name))
        {
            problems.invalid(
                field,
                format!(
                    "the check name {name} is also the name of checks[{earlier}]; give one of them another name"
                ),
            );
        }
        given.push(name.flatten());
        check(index, raw, services, problems)
    }));
    let mut checks = checks?;
    let named = crate::check::names(
        &given,
        checks.iter().map(|check: &CheckSpec| &check.service),
    );
    for (check, name) in checks.iter_mut().zip(named) {
        check.name = name;
    }
    Some(checks)
}

fn declared_name(field: &str, text: &str) -> Result<CheckName, ManifestError> {
    let rule =
        "expected 1 to 32 lowercase letters, digits and '-', starting with a letter or digit";
    if text.len() > DECLARED_CHECK_NAME_MAX {
        return Err(invalid(field, rule));
    }
    CheckName::new(text).map_err(|_| invalid(field, rule))
}

fn check(
    index: usize,
    raw: document::Check,
    services: &BTreeSet<String>,
    problems: &mut Problems<'_>,
) -> Option<CheckSpec> {
    let table = format!("checks[{index}]");
    let field = format!("{table}.service");
    let service = problems
        .required(
            &table,
            "service",
            raw.service,
            "service = \"NAME\" of a [services.NAME]",
        )
        .and_then(|name| problems.value(&field, LogicalName::new(name)));
    if let Some(service) = &service
        && !services.contains(service.as_str())
    {
        problems.invalid(field, format!("{service} is not a declared service"));
    }
    let example = "command = [\"PROGRAM\", \"ARGUMENT\"]";
    let command = problems
        .required(&table, "command", raw.command, example)
        .and_then(|words| problems.value(format!("{table}.command"), Argv::new(words)));
    let timeout = problems.keep(duration(
        &format!("{table}.timeout"),
        raw.timeout.as_deref(),
        SECONDS(30),
        (SECONDS(1), SECONDS(300)),
    ));
    let service = service?;
    Some(CheckSpec {
        name: CheckName::default_for(&service, 1),
        service,
        command: command?,
        timeout: timeout?,
    })
}
