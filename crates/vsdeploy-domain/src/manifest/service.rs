//! Services of manifest schema 4 (D20, docs/contracts/project.md): how each
//! process runs, as typed fields the backend turns into its native files.
use super::{CpuLimit, ManifestError, MemoryLimit, document, invalid, value};
use crate::check::{CheckName, DECLARED_CHECK_NAME_MAX, default_names};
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

/// Capabilities a service may add: Podman's default set; every other one is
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
    /// The name without the `CAP_` prefix, as Podman and the manifest write it.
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

pub(super) fn service(field: &str, raw: document::Service) -> Result<Service, ManifestError> {
    let on_change = match raw.on_change.as_deref() {
        None | Some("restart") => OnChange::Restart,
        Some("confirm") => OnChange::Confirm,
        Some(_) => {
            return Err(invalid(
                format!("{field}.on_change"),
                "expected restart or confirm",
            ));
        }
    };
    let service = Service {
        on_change,
        artifact: value(format!("{field}.artifact"), LogicalName::new(raw.artifact))?,
        command: raw
            .command
            .map(|words| value(format!("{field}.command"), Argv::new(words)))
            .transpose()?,
        user: raw
            .user
            .map(|user| value(format!("{field}.user"), ContainerUser::new(user)))
            .transpose()?,
        environment: environment(field, raw.environment)?,
        env_file: names(&format!("{field}.env_file"), raw.env_file, ConfigName::new)?,
        configs: mounts(&format!("{field}.configs"), raw.configs, ConfigName::new)?,
        volumes: mounts(&format!("{field}.volumes"), raw.volumes, LogicalName::new)?,
        tmpfs: tmpfs(field, raw.tmpfs)?,
        read_only: raw.read_only.unwrap_or(true),
        cap_add: capabilities(field, &raw.cap_add)?,
        ports: ports(field, raw.ports)?,
        depends_on: names(
            &format!("{field}.depends_on"),
            raw.depends_on,
            LogicalName::new,
        )?
        .into_iter()
        .collect(),
        healthcheck: raw
            .healthcheck
            .map(|check| healthcheck(&format!("{field}.healthcheck"), check))
            .transpose()?,
        stop_grace_period: duration(
            &format!("{field}.stop_grace_period"),
            raw.stop_grace_period.as_deref(),
            SECONDS(10),
            (SECONDS(1), SECONDS(300)),
        )?,
        limits: limits(&format!("{field}.limits"), &raw.limits)?,
    };
    unique_mounts(field, &service)?;
    Ok(service)
}

fn environment(
    field: &str,
    raw: BTreeMap<String, String>,
) -> Result<BTreeMap<EnvName, String>, ManifestError> {
    raw.into_iter()
        .map(|(key, text)| {
            let field = format!("{field}.environment.{key}");
            if text.chars().any(char::is_control) || text.len() > 4096 {
                return Err(invalid(
                    field,
                    "expected at most 4096 bytes without control characters",
                ));
            }
            Ok((value(field, EnvName::new(key))?, text))
        })
        .collect()
}

fn names<T: Ord>(
    field: &str,
    raw: Vec<String>,
    parse: fn(String) -> Result<T, crate::value::ValueError>,
) -> Result<Vec<T>, ManifestError> {
    let mut seen = Vec::new();
    for name in raw {
        let name = value(field, parse(name))?;
        if seen.contains(&name) {
            return Err(invalid(field, "names an entry twice"));
        }
        seen.push(name);
    }
    Ok(seen)
}

fn mounts<T: Ord>(
    field: &str,
    raw: BTreeMap<String, String>,
    parse: fn(String) -> Result<T, crate::value::ValueError>,
) -> Result<BTreeMap<T, MountPath>, ManifestError> {
    raw.into_iter()
        .map(|(key, path)| {
            let field = format!("{field}.{key}");
            Ok((
                value(&field, parse(key))?,
                value(field, MountPath::new(path))?,
            ))
        })
        .collect()
}

fn tmpfs(
    field: &str,
    raw: BTreeMap<String, String>,
) -> Result<BTreeMap<MountPath, MemoryLimit>, ManifestError> {
    raw.into_iter()
        .map(|(path, size)| {
            let field = format!("{field}.tmpfs.{path}");
            Ok((
                value(&field, MountPath::new(path))?,
                value(field, MemoryLimit::new(&size))?,
            ))
        })
        .collect()
}

fn capabilities(field: &str, raw: &[String]) -> Result<BTreeSet<Capability>, ManifestError> {
    raw.iter()
        .map(|name| {
            Capability::parse(name).ok_or_else(|| {
                invalid(
                    format!("{field}.cap_add"),
                    format!("{name} is not one of Podman's default capabilities"),
                )
            })
        })
        .collect()
}

fn ports(
    field: &str,
    raw: BTreeMap<String, u16>,
) -> Result<BTreeMap<LogicalName, u16>, ManifestError> {
    raw.into_iter()
        .map(|(key, port)| {
            let field = format!("{field}.ports.{key}");
            if port == 0 {
                return Err(invalid(field, "expected a port from 1 to 65535"));
            }
            Ok((value(field, LogicalName::new(key))?, port))
        })
        .collect()
}

fn healthcheck(field: &str, raw: document::HealthCheck) -> Result<HealthCheck, ManifestError> {
    let retries = raw.retries.unwrap_or(3);
    if !(1..=10).contains(&retries) {
        return Err(invalid(format!("{field}.retries"), "expected 1 to 10"));
    }
    let bounds = (SECONDS(1), SECONDS(300));
    Ok(HealthCheck {
        test: value(format!("{field}.test"), Argv::new(raw.test))?,
        interval: duration(
            &format!("{field}.interval"),
            raw.interval.as_deref(),
            SECONDS(10),
            bounds,
        )?,
        timeout: duration(
            &format!("{field}.timeout"),
            raw.timeout.as_deref(),
            SECONDS(5),
            bounds,
        )?,
        retries,
        start_period: duration(
            &format!("{field}.start_period"),
            raw.start_period.as_deref(),
            SECONDS(0),
            (SECONDS(0), SECONDS(600)),
        )?,
    })
}

fn limits(field: &str, raw: &document::Limits) -> Result<Limits, ManifestError> {
    let pids = raw.pids.unwrap_or(512);
    if !(16..=65_536).contains(&pids) {
        return Err(invalid(format!("{field}.pids"), "expected 16 to 65536"));
    }
    Ok(Limits {
        memory: value(format!("{field}.memory"), MemoryLimit::new(&raw.memory))?,
        cpus: raw
            .cpus
            .map(|cpus| value(format!("{field}.cpus"), CpuLimit::new(cpus)))
            .transpose()?,
        pids,
    })
}

fn unique_mounts(field: &str, service: &Service) -> Result<(), ManifestError> {
    let paths: Vec<&MountPath> = service.mount_paths().collect();
    for (index, path) in paths.iter().enumerate() {
        if let Some(other) = paths[index + 1..].iter().find(|other| path.overlaps(other)) {
            return Err(invalid(
                field,
                format!("mounts at {path} and {other} overlap"),
            ));
        }
    }
    Ok(())
}

/// The checks in their order, each with its name (D40): the one the
/// manifest gives, 1 to 32 lowercase letters, digits and `-`, or the default
/// after its service; unique within the manifest.
pub(super) fn checks(raw: Vec<document::Check>) -> Result<Vec<CheckSpec>, ManifestError> {
    let mut checks = Vec::with_capacity(raw.len());
    let mut given = Vec::with_capacity(raw.len());
    for (index, raw) in raw.into_iter().enumerate() {
        let field = format!("checks[{index}].name");
        let name = raw
            .name
            .as_deref()
            .map(|text| declared_name(&field, text))
            .transpose()?;
        given.push(name);
        checks.push(check(index, raw)?);
    }
    let defaults = default_names(checks.iter().map(|check: &CheckSpec| &check.service));
    for ((check, given), default) in checks.iter_mut().zip(&given).zip(defaults) {
        check.name = given.unwrap_or(default);
    }
    for (index, check) in checks.iter().enumerate() {
        let Some(earlier) = checks[..index]
            .iter()
            .position(|other| other.name == check.name)
        else {
            continue;
        };
        // Name the field a person wrote: a given name wins over a default.
        let (at, other) = if given[index].is_some() {
            (index, earlier)
        } else {
            (earlier, index)
        };
        let field = if given[at].is_some() {
            format!("checks[{at}].name")
        } else {
            format!("checks[{at}]")
        };
        return Err(invalid(
            field,
            format!(
                "the check name {} is also the name of checks[{other}]; give one of them another name",
                check.name
            ),
        ));
    }
    Ok(checks)
}

fn declared_name(field: &str, text: &str) -> Result<CheckName, ManifestError> {
    let rule =
        "expected 1 to 32 lowercase letters, digits and '-', starting with a letter or digit";
    if text.len() > DECLARED_CHECK_NAME_MAX {
        return Err(invalid(field, rule));
    }
    CheckName::new(text).map_err(|_| invalid(field, rule))
}

fn check(index: usize, raw: document::Check) -> Result<CheckSpec, ManifestError> {
    let field = format!("checks[{index}]");
    let service = value(format!("{field}.service"), LogicalName::new(raw.service))?;
    Ok(CheckSpec {
        name: CheckName::default_for(&service, 1),
        service,
        command: value(format!("{field}.command"), Argv::new(raw.command))?,
        timeout: duration(
            &format!("{field}.timeout"),
            raw.timeout.as_deref(),
            SECONDS(30),
            (SECONDS(1), SECONDS(300)),
        )?,
    })
}
