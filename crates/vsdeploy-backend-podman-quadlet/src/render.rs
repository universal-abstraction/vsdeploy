//! Rendering a Plan (B8, D15, D20): every Quadlet file comes from the typed
//! service fields; nothing of a template is copied. The plan text is JSON the
//! backend reads back when it starts, stops or observes the Plan.
use crate::{
    PodmanQuadletDeployment,
    inspect::{ImageInfo, inspect, require_podman},
    native::{
        DIGEST_LABEL, INSTALLATION_LABEL, Native, QUADLET, SERVICE_LABEL, STORE_LABEL, UnitValue,
    },
    networks::{self, Network, Within},
    runtime::run,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};
use vsdeploy_backend::{BackendError, PlanInput, Rendered, Work};
use vsdeploy_domain::{
    Argv, ConfigName, Digest, InstallationId, InstanceIndex, LogicalName, MountPath,
    attachment::Attachment,
    exec::CommandLine,
    manifest::Service,
    plan::{BackendPlan, DigestParts, Plan, PublishedPort, ServicePlan},
};

/// The format of the plan text.
const SCHEMA: u32 = 1;

/// The backend's part of a Plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativePlan {
    pub(crate) schema: u32,
    /// The service files of the Installation's unit directory, by file name;
    /// its networks have theirs from [`Network`].
    pub(crate) units: BTreeMap<String, String>,
    /// The autostart target of the instance.
    pub(crate) target: String,
    pub(crate) services: BTreeMap<LogicalName, NativeService>,
    /// Whether a service must not reach the internet, so that the services
    /// meet on a closed network (D57). A Plan of an earlier version has none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) closed: bool,
    /// Native names of the volumes the services mount.
    pub(crate) volumes: Vec<String>,
    /// The declared checks as `podman run` arguments.
    pub(crate) checks: Vec<NativeCheck>,
}

/// One declared check: a one-off container of its service without volumes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeCheck {
    /// Its name (D40); a Plan prepared by 0.8.0 has none, and its checks
    /// take the default names ([`NativePlan::check_names`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<vsdeploy_domain::check::CheckName>,
    pub(crate) service: LogicalName,
    /// The command as the manifest declares it, for the Check's record.
    pub(crate) command: Vec<String>,
    pub(crate) arguments: Vec<String>,
    pub(crate) timeout: u64,
}

/// Seconds a stop of a unit may take beyond the stop grace period.
pub(crate) const STOP_MARGIN: u64 = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeService {
    /// The systemd unit Quadlet generates.
    pub(crate) unit: String,
    pub(crate) container: String,
    pub(crate) healthcheck: bool,
    /// Seconds a start or a stop of the unit may take.
    pub(crate) start_timeout: u64,
    pub(crate) stop_timeout: u64,
}

impl NativePlan {
    /// The names of the declared checks, in their order.
    pub(crate) fn check_names(&self) -> Vec<vsdeploy_domain::check::CheckName> {
        let given: Vec<_> = self.checks.iter().map(|check| check.name).collect();
        vsdeploy_domain::check::names(&given, self.checks.iter().map(|check| &check.service))
    }

    /// Decode and check the plan text of a stored Plan.
    pub(crate) fn of(plan: &Plan) -> Result<Self, BackendError> {
        let mut native: Self = serde_json::from_str(plan.backend().as_str()).map_err(|error| {
            BackendError::refused(format!("the stored plan text is invalid: {error}"))
        })?;
        // A Plan prepared by 0.8.0 also holds its network, as that version
        // made it.
        native
            .units
            .retain(|file, _| !file.ends_with(networks::EXTENSION));
        let same_services = native.services.keys().eq(plan.services().keys());
        if native.schema != SCHEMA || !same_services {
            return Err(BackendError::refused(
                "the stored plan text does not match its Plan",
            ));
        }
        Ok(native)
    }
    /// Every file of the Installation's unit directory: the services' and
    /// those of the networks they join.
    pub(crate) fn files(
        &self,
        networks: &[Network],
    ) -> Result<BTreeMap<String, String>, BackendError> {
        let mut files = self.units.clone();
        for network in networks {
            files.insert(network.file(), network.text()?);
        }
        Ok(files)
    }
    /// Units of `services` that the Plan has, in name order.
    pub(crate) fn units_of(&self, services: &BTreeSet<LogicalName>) -> Vec<String> {
        self.services
            .iter()
            .filter(|(name, _)| services.contains(*name))
            .map(|(_, service)| service.unit.clone())
            .collect()
    }
    /// Units of every service.
    pub(crate) fn units(&self) -> Vec<String> {
        self.services
            .values()
            .map(|service| service.unit.clone())
            .collect()
    }
}

/// What every unit of one Plan shares.
struct Context<'a> {
    native: &'a Native,
    installation: InstallationId,
    instance: InstanceIndex,
    input: &'a PlanInput<'a>,
    extras: PodmanQuadletDeployment,
    images: BTreeMap<LogicalName, ImageInfo>,
}

/// Render the Plan of `input` and check it with the Quadlet generator.
pub(crate) fn render(
    native: &Native,
    input: &PlanInput<'_>,
    work: &mut dyn Work,
) -> Result<Rendered, BackendError> {
    require_podman(native, work)?;
    let sections = input.definition.sections();
    let extras = PodmanQuadletDeployment::parse(input.definition.deployment(), sections)
        .map_err(BackendError::refused)?;
    let mut images = BTreeMap::new();
    for (name, identity) in input.artifacts {
        images.insert(name.clone(), inspect(native, identity, work)?);
    }
    let context = Context {
        native,
        installation: input.installation,
        instance: input.instance,
        input,
        extras,
        images,
    };
    let mut plan = NativePlan {
        schema: SCHEMA,
        units: BTreeMap::new(),
        target: String::new(),
        services: BTreeMap::new(),
        closed: context.closed(),
        volumes: input
            .volumes
            .values()
            .map(|id| native.volume(input.installation, *id))
            .collect(),
        checks: Vec::new(),
    };
    let mut parts = BTreeMap::new();
    for (name, service) in sections.services() {
        let (file, text, service_parts) = context.service(name, service)?;
        plan.units.insert(file, text);
        plan.services
            .insert(name.clone(), context.native_service(name, service));
        parts.insert(name.clone(), service_parts);
    }
    plan.target = context.target_file(&plan)?;
    for check in sections.checks() {
        plan.checks.push(context.check(check)?);
    }
    let networks = networks::joined(native, input.installation, plan.closed, input.networks);
    check_with_generator(native, input.scratch, &plan, &networks, work)?;
    let text = serde_json::to_string(&plan)
        .map_err(|error| BackendError::refused(format!("cannot encode the plan: {error}")))?;
    let backend = BackendPlan::new(text).map_err(BackendError::refused)?;
    Ok(Rendered {
        backend,
        services: parts,
    })
}

/// What `podman run` takes to run a command once in a container of a service
/// of `input`.
pub(crate) fn command_arguments(
    native: &Native,
    input: &PlanInput<'_>,
    (name, command): (&LogicalName, &CommandLine),
    work: &mut dyn Work,
) -> Result<Vec<String>, BackendError> {
    let sections = input.definition.sections();
    let unknown = || BackendError::refused(format!("the active Plan has no service {name}"));
    let service = sections.services().get(name).ok_or_else(unknown)?;
    let artifact = service.artifact();
    let identity = input.artifacts.get(artifact).ok_or_else(|| {
        BackendError::refused(format!("services.{name}: its artifact has no image"))
    })?;
    let extras = PodmanQuadletDeployment::parse(input.definition.deployment(), sections)
        .map_err(BackendError::refused)?;
    let image = inspect(native, identity, work)?;
    let context = Context {
        native,
        installation: input.installation,
        instance: input.instance,
        input,
        extras,
        images: BTreeMap::from([(artifact.clone(), image)]),
    };
    context.command(name, service, command)
}

impl Context<'_> {
    /// Whether some service must not reach the internet.
    fn closed(&self) -> bool {
        let services = self.input.definition.sections().services();
        services.values().any(|service| !service.internet())
    }

    fn native_service(&self, name: &LogicalName, service: &Service) -> NativeService {
        NativeService {
            unit: self
                .native
                .service_unit(self.installation, self.instance, name),
            container: self
                .native
                .container(self.installation, self.instance, name),
            healthcheck: service.healthcheck().is_some(),
            start_timeout: start_timeout(service),
            stop_timeout: service.stop_grace_period().as_secs() + STOP_MARGIN,
        }
    }

    /// The `podman run` arguments of a check: its service's user,
    /// environment, configs, memory and process limits and native options, no
    /// network, no volumes.
    fn check(
        &self,
        check: &vsdeploy_domain::manifest::CheckSpec,
    ) -> Result<NativeCheck, BackendError> {
        let name = check.service();
        let service = &self.input.definition.sections().services()[name];
        let image = &self.images[service.artifact()];
        let mut arguments = vec!["run".to_owned()];
        self.once(
            name,
            service,
            vec!["--network=none".to_owned()],
            &mut arguments,
        )?;
        arguments.push(format!("--entrypoint={}", check.command().program()));
        arguments.push(image.id.to_string());
        arguments.extend(check.command().args().iter().cloned());
        Ok(NativeCheck {
            name: Some(check.name()),
            service: name.clone(),
            command: check.command().words().to_vec(),
            arguments,
            timeout: check.timeout().as_secs(),
        })
    }

    /// The options of `podman run` that a one-off container of a service has
    /// in common, whatever it runs and whatever `networks` it joins: the
    /// service's user, environment, configs, memory and process limits and
    /// native options.
    fn once(
        &self,
        name: &LogicalName,
        service: &Service,
        networks: Vec<String>,
        arguments: &mut Vec<String>,
    ) -> Result<(), BackendError> {
        let user = self.images[service.artifact()].user_for(name, service)?;
        arguments.extend(["--rm", "--pull=never"].map(str::to_owned));
        arguments.extend(networks);
        arguments.extend(["--cap-drop=ALL", "--security-opt=no-new-privileges"].map(str::to_owned));
        for (label, value) in [
            (STORE_LABEL, self.native.store.to_string()),
            (INSTALLATION_LABEL, self.installation.to_string()),
        ] {
            arguments.push(format!("--label={label}={value}"));
        }
        if service.read_only() {
            arguments.push("--read-only".to_owned());
        }
        for capability in service.cap_add() {
            arguments.push(format!("--cap-add=CAP_{}", capability.name()));
        }
        let limits = service.limits();
        arguments.push(format!("--memory={}", limits.memory().as_str()));
        arguments.push(format!("--pids-limit={}", limits.pids()));
        if let Some(user) = user {
            let (uid, gid) = user.split_once(':').unwrap_or((&user, &user));
            if uid != "0" {
                arguments.push(format!("--userns=keep-id:uid={uid},gid={gid}"));
            }
            arguments.push(format!("--user={user}"));
        }
        arguments.extend(
            self.extras
                .extras(name)
                .filter_map(|(key, value)| key.check_argument(value)),
        );
        self.check_files(service, arguments);
        Ok(())
    }

    /// The arguments of the `podman` that runs a command once for a person
    /// or a script: [`Context::once`] with the volumes and networks of the
    /// service. Its output is the operation's, so Podman logs none of it.
    fn command(
        &self,
        name: &LogicalName,
        service: &Service,
        command: &CommandLine,
    ) -> Result<Vec<String>, BackendError> {
        let joined = networks::names(
            self.native,
            self.installation,
            self.within(service),
            &self.shared(name),
        );
        let joined = joined.iter().map(|network| format!("--network={network}"));
        let mut arguments = Vec::new();
        self.once(name, service, joined.collect(), &mut arguments)?;
        for (resource, path) in service.volumes() {
            arguments.push(format!("--volume={}:{path}", self.volume(resource)));
        }
        arguments.extend(["--no-healthcheck", "--log-driver=none"].map(str::to_owned));
        // As a list: Podman would read a word that looks like one as one.
        let program = serde_json::to_string(&[command.program()])
            .map_err(|error| BackendError::refused(format!("cannot name the program: {error}")))?;
        arguments.push(format!("--entrypoint={program}"));
        arguments.push(self.images[service.artifact()].id.to_string());
        arguments.extend(command.words().iter().skip(1).cloned());
        Ok(arguments)
    }

    fn within(&self, service: &Service) -> Within {
        match (self.closed(), service.internet()) {
            (false, _) => Within::Open,
            (true, true) => Within::Both,
            (true, false) => Within::Closed,
        }
    }

    /// The networks of the Store a service joins.
    fn shared(&self, name: &LogicalName) -> Vec<&Attachment> {
        let joined = self.input.networks.iter();
        joined.filter(|joined| &joined.service == name).collect()
    }

    fn check_files(&self, service: &Service, arguments: &mut Vec<String>) {
        let configs = self.native.config_dir(self.installation);
        for keyed in service.env_file().iter().filter_map(|c| self.present(c)) {
            let path = configs.join(keyed);
            arguments.push(format!("--env-file={}", path.display()));
        }
        for (key, value) in service.environment() {
            arguments.push(format!("--env={key}={value}"));
        }
        for (keyed, path) in self.mounted(service) {
            let source = configs.join(keyed);
            arguments.push(format!("--volume={}:{path}:ro,z", source.display()));
        }
        for (path, size) in service.tmpfs() {
            arguments.push(format!("--tmpfs={path}:rw,size={}", size.as_str()));
        }
    }

    /// The `.container` file of one service and its digest parts (D15).
    fn service(
        &self,
        name: &LogicalName,
        service: &Service,
    ) -> Result<(String, String, DigestParts), BackendError> {
        let image = self.images.get(service.artifact()).ok_or_else(|| {
            BackendError::refused(format!("services.{name}: its artifact has no image"))
        })?;
        // What the unit mounts: an optional config the Revision leaves out
        // covers nothing.
        let mounts = service
            .volumes()
            .values()
            .chain(self.mounted(service).map(|(_, path)| path))
            .map(MountPath::as_str)
            .chain(service.tmpfs().keys().map(MountPath::as_str));
        image.covered_by(name, mounts)?;
        let user = image.user_for(name, service)?;
        let generic = Values::Generic;
        let definition = Digest::of(
            self.unit(name, service, user.as_deref(), &generic)?
                .as_bytes(),
        );
        let parts = DigestParts {
            image: image.content,
            configuration: self.configuration_digest(service),
            definition,
        };
        let digest = ServicePlan::new(service, parts).digest();
        let real = Values::Real {
            image: image.id.to_string(),
            digest,
        };
        let text = self.unit(name, service, user.as_deref(), &real)?;
        let file = format!(
            "{}.container",
            self.native
                .container(self.installation, self.instance, name)
        );
        Ok((file, text, parts))
    }

    /// Digest of the configuration files a service sees, by keyed name.
    fn configuration_digest(&self, service: &Service) -> Digest {
        let mut seen = String::new();
        for (config, path) in service.configs() {
            let _ = writeln!(seen, "{path}={}", self.keyed(config));
        }
        for config in service.env_file() {
            let _ = writeln!(seen, "env={}", self.keyed(config));
        }
        Digest::of(seen.as_bytes())
    }

    fn keyed(&self, config: &ConfigName) -> String {
        self.present(config).unwrap_or_else(|| "absent".to_owned())
    }

    /// The keyed file name of a config the Revision has; `None` for an
    /// optional config it leaves out, which no unit or check names.
    fn present(&self, config: &ConfigName) -> Option<String> {
        self.input.configs.get(config).map(ToString::to_string)
    }

    /// The configs of a service the Revision has, by keyed name, with the
    /// path each is mounted at.
    fn mounted<'s>(
        &'s self,
        service: &'s Service,
    ) -> impl Iterator<Item = (String, &'s MountPath)> + 's {
        service
            .configs()
            .iter()
            .filter_map(|(config, path)| Some((self.present(config)?, path)))
    }

    fn unit(
        &self,
        name: &LogicalName,
        service: &Service,
        user: Option<&str>,
        values: &Values,
    ) -> Result<String, BackendError> {
        let mut unit = UnitText::default();
        self.unit_section(&mut unit, name, service);
        self.container_section(&mut unit, name, service, values);
        Self::runtime_section(&mut unit, service, user);
        self.mounts_section(&mut unit, service, values);
        Self::health_section(&mut unit, service);
        Self::service_section(&mut unit, service);
        unit.render(&format!("services.{name}"))
    }

    fn unit_section(&self, unit: &mut UnitText, name: &LogicalName, service: &Service) {
        unit.push(
            "Unit",
            "Description",
            format!(
                "vsdeploy service {name} of Installation {}",
                self.installation
            ),
        );
        for dependency in service.depends_on() {
            let other = self
                .native
                .service_unit(self.installation, self.instance, dependency);
            unit.push("Unit", "Requires", &other);
            unit.push("Unit", "After", &other);
        }
    }

    fn container_section(
        &self,
        unit: &mut UnitText,
        name: &LogicalName,
        service: &Service,
        values: &Values,
    ) {
        let container = self
            .native
            .container(self.installation, self.instance, name);
        let network = self.native.installation(self.installation);
        unit.push("Container", "ContainerName", container);
        unit.push("Container", "Image", values.image());
        unit.push("Container", "Pull", "never");
        let shared = self.shared(name);
        let within = self.within(service);
        if shared.is_empty() && within == Within::Open {
            // Byte for byte what 0.8.0 renders: an update restarts nothing.
            unit.push("Container", "Network", format!("{network}.network"));
            unit.push("Container", "NetworkAlias", name);
        } else {
            for value in networks::values(self.native, self.installation, name, within, &shared) {
                unit.push("Container", "Network", value);
            }
        }
        for (label, value) in [
            (STORE_LABEL, self.native.store.to_string()),
            (INSTALLATION_LABEL, self.installation.to_string()),
            (SERVICE_LABEL, name.to_string()),
        ] {
            unit.push("Container", "Label", format!("{label}={value}"));
        }
        if let Values::Real { digest, .. } = values {
            unit.push("Container", "Label", format!("{DIGEST_LABEL}={digest}"));
        }
        if let Some(command) = service.command() {
            let words = command.words().iter().map(String::as_str);
            unit.push_value("Container", "Exec", UnitValue::words(words));
        }
        for published in self.published(name) {
            unit.push("Container", "PublishPort", publish(published));
        }
        for (key, value) in self.extras.extras(name) {
            unit.push("Container", key.name(), value);
        }
    }

    fn published(&self, name: &LogicalName) -> impl Iterator<Item = &PublishedPort> {
        self.input
            .published
            .iter()
            .filter(move |published| &published.service == name)
    }

    fn runtime_section(unit: &mut UnitText, service: &Service, user: Option<&str>) {
        if let Some(user) = user {
            unit.push("Container", "User", user);
            let (uid, gid) = user.split_once(':').unwrap_or((user, user));
            if uid != "0" {
                unit.push(
                    "Container",
                    "UserNS",
                    format!("keep-id:uid={uid},gid={gid}"),
                );
            }
        }
        for (key, value) in service.environment() {
            let pair = format!("{key}={value}");
            let word = UnitValue::words([pair.as_str()]);
            unit.push_value("Container", "Environment", word);
        }
        unit.push("Container", "ReadOnly", service.read_only());
        unit.push("Container", "NoNewPrivileges", "true");
        unit.push("Container", "DropCapability", "ALL");
        for capability in service.cap_add() {
            unit.push(
                "Container",
                "AddCapability",
                format!("CAP_{}", capability.name()),
            );
        }
        let limits = service.limits();
        // Quadlet 5.4 has no `Memory=`: Podman's own limit, through its arguments.
        let memory = limits.memory().as_str();
        unit.push("Container", "PodmanArgs", format!("--memory={memory}"));
        unit.push("Container", "PidsLimit", limits.pids());
        let grace = service.stop_grace_period().as_secs();
        unit.push("Container", "StopTimeout", grace);
    }

    fn mounts_section(&self, unit: &mut UnitText, service: &Service, values: &Values) {
        let configs = self.native.config_dir(self.installation);
        for keyed in service.env_file().iter().filter_map(|c| self.present(c)) {
            let source = values.config(&configs, &keyed);
            unit.push("Container", "EnvironmentFile", source);
        }
        for (keyed, path) in self.mounted(service) {
            let source = values.config(&configs, &keyed);
            unit.push("Container", "Volume", format!("{source}:{path}:ro,z"));
        }
        for (resource, path) in service.volumes() {
            let volume = self.volume(resource);
            unit.push("Container", "Volume", format!("{volume}:{path}"));
            unit.push(
                "Service",
                "ExecStartPre",
                format!("/usr/bin/podman volume exists {volume}"),
            );
        }
        for (path, size) in service.tmpfs() {
            unit.push(
                "Container",
                "Tmpfs",
                format!("{path}:rw,size={}", size.as_str()),
            );
        }
    }

    fn volume(&self, resource: &LogicalName) -> String {
        self.input.volumes.get(resource).map_or_else(
            || format!("missing-{resource}"),
            |id| self.native.volume(self.installation, *id),
        )
    }

    fn health_section(unit: &mut UnitText, service: &Service) {
        let Some(health) = service.healthcheck() else {
            return;
        };
        unit.push("Container", "HealthCmd", health_command(health.test()));
        for (key, value) in [
            ("HealthInterval", health.interval()),
            ("HealthTimeout", health.timeout()),
            ("HealthStartPeriod", health.start_period()),
        ] {
            unit.push("Container", key, format!("{}s", value.as_secs()));
        }
        unit.push("Container", "HealthRetries", health.retries());
        unit.push("Container", "HealthOnFailure", "kill");
        unit.push("Container", "Notify", "healthy");
    }

    fn service_section(unit: &mut UnitText, service: &Service) {
        unit.push("Service", "Restart", "on-failure");
        unit.push("Service", "RestartSec", "5s");
        unit.push("Service", "TimeoutStartSec", start_timeout(service));
        let stop = service.stop_grace_period().as_secs() + 30;
        unit.push("Service", "TimeoutStopSec", stop);
        if let Some(cpus) = service.limits().cpus() {
            let percent = (cpus.get() * 100.0).round();
            unit.push_value("Service", "CPUQuota", UnitValue::percentage(percent));
        }
    }

    fn target_file(&self, plan: &NativePlan) -> Result<String, BackendError> {
        let mut unit = UnitText::default();
        unit.push(
            "Unit",
            "Description",
            format!(
                "vsdeploy Installation {} instance {}",
                self.installation, self.instance
            ),
        );
        let units = plan.units();
        unit.push("Unit", "Wants", units.join(" "));
        unit.push("Install", "WantedBy", "default.target");
        unit.render("the autostart target")
    }
}

/// A health check as `HealthCmd=` takes it. Podman reads a JSON list of several
/// words as an argument list, but hands a list of one word to a shell, which an
/// image may lack; `CMD WORD` runs that word itself. One word with spaces keeps
/// the shell: only a Release from before [`crate::intake`] refused it has one.
fn health_command(test: &Argv) -> String {
    match test.words() {
        [program] if !program.contains(char::is_whitespace) => format!("CMD {program}"),
        words => serde_json::to_string(words).unwrap_or_default(),
    }
}

/// Seconds a start may take: until healthy, or two minutes without a check.
fn start_timeout(service: &Service) -> u64 {
    service
        .healthcheck()
        .map_or(120, |health| health.deadline().as_secs() + 30)
}

/// `ADDRESS:HOST_PORT:CONTAINER_PORT/tcp`, with IPv6 addresses in brackets.
fn publish(published: &PublishedPort) -> String {
    let address = match published.binding.address() {
        std::net::IpAddr::V4(address) => address.to_string(),
        std::net::IpAddr::V6(address) => format!("[{address}]"),
    };
    format!(
        "{address}:{}:{}/tcp",
        published.binding.port(),
        published.container_port
    )
}

/// The values a unit's definition digest leaves out (D15): the image and the
/// configuration have digest parts of their own.
enum Values {
    Generic,
    Real { image: String, digest: Digest },
}
impl Values {
    fn image(&self) -> &str {
        match self {
            Self::Generic => "IMAGE",
            Self::Real { image, .. } => image,
        }
    }
    fn config(&self, directory: &std::path::Path, keyed: &str) -> String {
        match self {
            Self::Generic => "CONFIG".to_owned(),
            Self::Real { .. } => directory.join(keyed).display().to_string(),
        }
    }
}

/// An INI-style unit with its sections in the order they were first used.
#[derive(Default)]
pub(crate) struct UnitText {
    sections: Vec<(&'static str, Vec<(&'static str, UnitValue)>)>,
}
impl UnitText {
    /// Add `key` with the text of `value` as it stands.
    pub(crate) fn push(
        &mut self,
        section: &'static str,
        key: &'static str,
        value: impl std::fmt::Display,
    ) {
        self.push_value(section, key, UnitValue::literal(value));
    }
    fn push_value(&mut self, section: &'static str, key: &'static str, value: UnitValue) {
        match self.sections.iter_mut().find(|(name, _)| *name == section) {
            Some((_, lines)) => lines.push((key, value)),
            None => self.sections.push((section, vec![(key, value)])),
        }
    }
    /// The text of the unit of `subject`, refused if a value would not stay
    /// on its own line: it could add keys nobody declared.
    pub(crate) fn render(&self, subject: &str) -> Result<String, BackendError> {
        let mut text = String::new();
        for (index, (name, lines)) in self.sections.iter().enumerate() {
            if index > 0 {
                text.push('\n');
            }
            let _ = writeln!(text, "[{name}]");
            for (key, value) in lines {
                let value = value.checked().map_err(|found| {
                    BackendError::refused(format!(
                        "{subject}: the value of {key} has {found}, which a unit file cannot hold"
                    ))
                })?;
                let _ = writeln!(text, "{key}={value}");
            }
        }
        Ok(text)
    }
}

/// Write the unit files into `scratch` and let the Quadlet generator check them.
fn check_with_generator(
    native: &Native,
    scratch: &std::path::Path,
    plan: &NativePlan,
    networks: &[Network],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let directory = scratch.join("quadlet");
    std::fs::create_dir_all(&directory)
        .map_err(|error| BackendError::failed(format!("cannot prepare the check: {error}")))?;
    for (file, text) in plan.files(networks)? {
        std::fs::write(directory.join(file), text)
            .map_err(|error| BackendError::failed(format!("cannot prepare the check: {error}")))?;
    }
    let command = native.quadlet_dryrun(&directory).capture_output();
    let completed = run(work, &command, "the Quadlet generator")?;
    if completed.code == Some(NOT_FOUND) {
        return Err(BackendError::refused(format!(
            "the Quadlet generator {QUADLET} is missing; Podman's package installs it"
        )));
    }
    if !completed.success() {
        return Err(BackendError::refused(format!(
            "the Quadlet generator refused the rendered units: {}",
            generator_errors(&completed.output)
        )));
    }
    Ok(())
}

/// The exit code of a shell whose program does not exist.
const NOT_FOUND: i32 = 127;

/// The generator's own messages about a refusal, without its prefix, at
/// most three; the rest of the output is the units it printed.
fn generator_errors(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let messages: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("quadlet-generator["))
        .filter_map(|line| line.split_once("]: ").map(|(_, message)| message))
        .collect();
    let errors: Vec<&str> = messages
        .iter()
        .copied()
        .filter(|message| message.contains("converting ") || message.contains("rror"))
        .collect();
    let chosen = if errors.is_empty() { messages } else { errors };
    let start = chosen.len().saturating_sub(3);
    match chosen[start..].join("; ") {
        joined if joined.is_empty() => "it gave no reason; see the operation log".to_owned(),
        joined => joined.chars().take(900).collect(),
    }
}
