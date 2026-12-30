//! The deploy capabilities against a scripted `Work`, without Podman.
use super::*;
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
use vsdeploy_backend::{Completed, NativeCommand, RunError};
use vsdeploy_domain::{
    ConfigName, Digest, LogicalName, OperationId, ResourceId, RevisionId, Timestamp,
    attachment::Attachment,
    check::{CheckResult, CheckRunOutcome},
    exec::CommandLine,
    manifest::ProjectManifest,
    plan::{BackendPlan, DigestParts, PublishedPort, ServicePlan, Strategy},
    release::ArtifactIdentity,
    status::HealthCheck,
    symptom::{Symptom, Trouble},
};

const MANIFEST: &str = r#"schema = 4

[project]
name = "shop"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.web]
kind = "oci-image"
build = { pull = "pinned", memory = "512m", cpus = 1 }

[artifacts.postgres]
kind = "oci-image"
build = { pull = "pinned", memory = "512m", cpus = 1, file = "deploy/postgres.Containerfile" }

[configs."web.env"]
example = "deploy/web.env.example"

[resources.pgdata]
storage = { type = "volume" }

[services.db]
on_change = "confirm"
artifact = "postgres"
user = "999:999"
volumes = { pgdata = "/var/lib/postgresql/data" }
tmpfs = { "/var/run/postgresql" = "16m" }
limits = { memory = "256m" }
healthcheck = { test = ["pg_isready", "-U", "shop"] }

[services.web]
artifact = "web"
command = ["gunicorn", "--bind", "0.0.0.0:8000"]
env_file = ["web.env"]
configs = { "web.env" = "/etc/shop/web.env" }
ports = { http = 8000 }
depends_on = ["db"]
limits = { memory = "128m", cpus = 0.5 }

[[checks]]
service = "web"
command = ["python", "-m", "shop.check"]
"#;

/// A `Work` that answers each command with a function of its words.
struct Script<F> {
    answer: F,
    commands: Vec<String>,
    notes: Vec<String>,
}
impl<F: FnMut(&str) -> Result<Completed, RunError>> Script<F> {
    fn new(answer: F) -> Self {
        Self {
            answer,
            commands: Vec::new(),
            notes: Vec::new(),
        }
    }
}
impl<F: FnMut(&str) -> Result<Completed, RunError>> Work for Script<F> {
    fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError> {
        let mut line = std::iter::once(command.program())
            .chain(command.arguments().iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        // The capture that keeps the first bytes, which few commands ask
        // for, is part of what a test sees.
        if command.capture() == vsdeploy_backend::Capture::Head {
            line.push_str(" [head]");
        }
        if command.runs_despite_cancel() {
            line.push_str(" [despite cancel]");
        }
        self.commands.push(line.clone());
        (self.answer)(&line)
    }
    fn note(&mut self, line: &str) {
        self.notes.push(line.to_owned());
    }
    fn wait(&mut self, _: Duration) -> Result<(), RunError> {
        Ok(())
    }
    /// Port 81 needs a privilege, 82 is used, the host has no other address
    /// than 127.0.0.1 and no IPv6.
    fn try_listen(&mut self, address: SocketAddr) -> std::io::Result<()> {
        Err(match (address.ip(), address.port()) {
            (_, 81) => ErrorKind::PermissionDenied,
            (_, 82) => ErrorKind::AddrInUse,
            (IpAddr::V6(_), _) => ErrorKind::Unsupported,
            (ip, _) if !ip.is_loopback() => ErrorKind::AddrNotAvailable,
            _ => return Ok(()),
        }
        .into())
    }
}

#[allow(clippy::unnecessary_wraps, reason = "an answer of the scripted Work")]
fn ok(output: &str) -> Result<Completed, RunError> {
    Ok(Completed::new(Some(0), output.as_bytes().to_vec()))
}

#[allow(clippy::unnecessary_wraps, reason = "an answer of the scripted Work")]
fn exit(code: i32) -> Result<Completed, RunError> {
    Ok(Completed::new(Some(code), Vec::new()))
}

/// The answer of `systemctl show` for the units `line` asks about, each in
/// `state`; the host has no network yet.
fn all(line: &str, state: &str) -> Result<Completed, RunError> {
    if line.contains("network ls") {
        return ok("[]");
    }
    let units = line
        .split(' ')
        .filter(|word| word.ends_with(".service") || word.ends_with(".target"))
        .count();
    ok(&format!("ActiveState={state}\nResult=success\nExecMainStatus=0\n\n").repeat(units))
}

const IMAGE: &str = r#"[{"RootFS":{"Layers":["sha256:1"]},"Config":{"User":"1000:1000"}}]"#;
const POSTGRES: &str = r#"[{"RootFS":{"Layers":["sha256:2"]},"Config":{"User":"postgres","Volumes":{"/var/lib/postgresql/data":{}}}}]"#;

fn postgres_id() -> Digest {
    Digest::of(b"pg")
}

/// Answers of a healthy host: Podman 5.4, one image, the generator agrees.
fn host(line: &str) -> Result<Completed, RunError> {
    if line.starts_with("podman version") {
        return ok("5.4.2\n");
    }
    if line.starts_with("podman image inspect") {
        let postgres = line.ends_with(&postgres_id().to_string());
        return ok(if postgres { POSTGRES } else { IMAGE });
    }
    ok("")
}

fn operation() -> OperationId {
    "01234567-89ab-cdef-0123-456789abcdef".parse().unwrap()
}

struct Fixture {
    runtime: PodmanRuntime,
    definition: ProjectDefinition,
    artifacts: BTreeMap<LogicalName, ArtifactIdentity>,
    configs: BTreeMap<ConfigName, Digest>,
    volumes: BTreeMap<LogicalName, ResourceId>,
    published: Vec<PublishedPort>,
    networks: Vec<Attachment>,
    installation: InstallationId,
    scratch: tempfile::TempDir,
    home: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::with_manifest(MANIFEST)
    }
    fn with_manifest(manifest: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let account = RuntimeAccount {
            name: "vsd".into(),
            uid: 1001,
            home: home.path().to_path_buf(),
        };
        let name = |text: &str| LogicalName::new(text).unwrap();
        let mut runtime = PodmanRuntime::new(&account, StoreId::generate());
        runtime.native.journal = home.path().to_path_buf();
        Self {
            runtime,
            definition: ProjectManifest::parse(manifest.as_bytes())
                .unwrap()
                .into_definition()
                .unwrap(),
            artifacts: [
                (
                    name("web"),
                    ArtifactIdentity::new(Digest::of(b"image"), Digest::of(b"web")),
                ),
                (
                    name("postgres"),
                    ArtifactIdentity::new(postgres_id(), Digest::of(b"postgres")),
                ),
            ]
            .into(),
            configs: [(ConfigName::new("web.env").unwrap(), Digest::of(b"keyed"))].into(),
            volumes: [(name("pgdata"), ResourceId::generate())].into(),
            published: vec![PublishedPort {
                service: name("web"),
                port: name("http"),
                container_port: 8000,
                binding: "127.0.0.1:8080".parse::<HostBinding>().unwrap(),
            }],
            networks: Vec::new(),
            installation: InstallationId::generate(),
            scratch: tempfile::tempdir().unwrap(),
            home,
        }
    }
    fn input(&self) -> PlanInput<'_> {
        PlanInput {
            installation: self.installation,
            instance: InstanceIndex::FIRST,
            definition: &self.definition,
            artifacts: &self.artifacts,
            configs: &self.configs,
            volumes: &self.volumes,
            published: &self.published,
            networks: &self.networks,
            scratch: self.scratch.path(),
        }
    }
    fn render(&self) -> Rendered {
        let mut work = Script::new(host);
        self.runtime.render(&self.input(), &mut work).unwrap()
    }
    /// The Plan of a first deploy: every service is new and starts.
    fn plan(&self, rendered: Rendered) -> Plan {
        use vsdeploy_domain::effect::{Action, Cause, Difference, ServiceEffect};
        let services: vsdeploy_domain::plan::Services = rendered
            .services
            .iter()
            .map(|(name, parts)| {
                let service = &self.definition.sections().services()[name];
                (name.clone(), ServicePlan::new(service, *parts))
            })
            .collect();
        let started = ServiceEffect {
            action: Action::Start,
            cause: Cause::Difference(Difference::New),
        };
        let record = vsdeploy_domain::plan::PlanRecord {
            id: vsdeploy_domain::PlanId::generate(),
            prepared_against: None,
            installation_id: self.installation,
            revision_id: RevisionId::generate(),
            strategy: Strategy::replace(std::collections::BTreeSet::new()),
            instance: InstanceIndex::FIRST,
            effects: services
                .keys()
                .map(|name| (name.clone(), started))
                .collect(),
            services,
            published: self.published.clone(),
            networks: self.networks.clone(),
            backend: rendered.backend,
            created_at: Timestamp::from_unix_millis(1),
            created_by: OperationId::generate(),
        };
        Plan::restore(record).unwrap()
    }
    fn check(
        &self,
        plan: &Plan,
        work: &mut dyn Work,
        progress: &mut dyn vsdeploy_backend::CheckProgress,
    ) -> Result<CheckResult, BackendError> {
        let request = vsdeploy_backend::CheckRequest {
            operation: operation(),
            plan,
            configs: &[],
        };
        self.runtime.check(&request, work, progress)
    }
}

fn unit(rendered: &Rendered, service: &str) -> String {
    let plan: crate::render::NativePlan = serde_json::from_str(rendered.backend.as_str()).unwrap();
    plan.units
        .into_iter()
        .find(|(file, _)| file.ends_with(&format!("-{service}.container")))
        .unwrap()
        .1
}

#[test]
fn a_plan_renders_complete_quadlet_units_from_the_typed_services() {
    let fixture = Fixture::new();
    let rendered = fixture.render();
    let web = unit(&rendered, "web");
    for line in [
        "Pull=never",
        "NetworkAlias=web",
        "Exec=\"gunicorn\" \"--bind\" \"0.0.0.0:8000\"",
        "PublishPort=127.0.0.1:8080:8000/tcp",
        "ReadOnly=true",
        "DropCapability=ALL",
        "NoNewPrivileges=true",
        "PodmanArgs=--memory=128m",
        "CPUQuota=50%",
        "UserNS=keep-id:uid=1000,gid=1000",
        ":/etc/shop/web.env:ro,z",
        "Restart=on-failure",
    ] {
        assert!(web.contains(line), "{line} in\n{web}");
    }
    assert!(
        !web.contains("PartOf="),
        "the core stops services, not the target"
    );
    assert!(web.contains("Requires=") && web.contains("-db.service"));
    let db = unit(&rendered, "db");
    assert!(db.contains("ExecStartPre=/usr/bin/podman volume exists"));
    assert!(db.contains("HealthCmd=[\"pg_isready\",\"-U\",\"shop\"]"));
    assert!(db.contains("Notify=healthy") && db.contains("HealthOnFailure=kill"));
    assert!(!db.contains("Exec="));
}

#[test]
fn digest_parts_change_only_with_what_they_cover() {
    let mut fixture = Fixture::new();
    let first = fixture.render().services;
    assert_eq!(
        fixture.render().services,
        first,
        "rendering is deterministic"
    );
    fixture
        .configs
        .insert(ConfigName::new("web.env").unwrap(), Digest::of(b"other"));
    let second = fixture.render().services;
    let web = LogicalName::new("web").unwrap();
    let db = LogicalName::new("db").unwrap();
    let (before, after): (&DigestParts, &DigestParts) = (&first[&web], &second[&web]);
    assert_eq!(after.differences(before), ["configuration"]);
    assert_eq!(second[&db], first[&db], "the database sees no web config");
}

#[test]
fn a_config_the_revision_leaves_out_is_neither_mounted_nor_read() {
    let mut fixture = Fixture::new();
    let with = fixture.render();
    fixture.configs.clear();
    let without = fixture.render();
    let web = unit(&without, "web");
    assert!(!web.contains("EnvironmentFile="), "{web}");
    assert!(!web.contains("/etc/shop/web.env"), "{web}");
    assert!(!web.contains("absent"), "{web}");
    let plan: crate::render::NativePlan = serde_json::from_str(without.backend.as_str()).unwrap();
    let check = plan.checks.first().unwrap().arguments.join(" ");
    assert!(
        !check.contains("--env-file") && !check.contains("web.env"),
        "{check}"
    );
    let name = LogicalName::new("web").unwrap();
    assert_ne!(
        with.services[&name], without.services[&name],
        "a config left out changes what the service sees"
    );
}

#[test]
fn an_image_volume_without_a_mount_is_refused() {
    let fixture = Fixture::new();
    let text = MANIFEST.replace("volumes = { pgdata = \"/var/lib/postgresql/data\" }\n", "");
    let definition = ProjectManifest::parse(text.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let input = PlanInput {
        definition: &definition,
        ..fixture.input()
    };
    let mut work = Script::new(host);
    let error = fixture.runtime.render(&input, &mut work).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("VOLUME /var/lib/postgresql/data"),
        "{error}"
    );
}

/// A `VOLUME` of the image counts as covered only by what the unit mounts:
/// an optional config the Revision leaves out mounts nothing there, so it
/// is refused as a missing mount is; given, it covers the path.
#[test]
fn an_image_volume_covered_only_by_a_config_left_out_is_refused() {
    let mut fixture = Fixture::new();
    let text = MANIFEST.replace(
        "volumes = { pgdata = \"/var/lib/postgresql/data\" }\n",
        "configs = { \"web.env\" = \"/var/lib/postgresql/data\" }\n",
    );
    let definition = ProjectManifest::parse(text.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let mut work = Script::new(host);
    let input = PlanInput {
        definition: &definition,
        ..fixture.input()
    };
    assert!(fixture.runtime.render(&input, &mut work).is_ok());
    fixture.configs.clear();
    let input = PlanInput {
        definition: &definition,
        ..fixture.input()
    };
    let error = fixture.runtime.render(&input, &mut work).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("VOLUME /var/lib/postgresql/data"),
        "{error}"
    );
}

#[test]
fn start_never_replaces_the_definition_of_a_running_unit() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut first = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut first)
        .unwrap();
    assert!(first.commands.iter().any(|c| c.contains("daemon-reload")));
    let started = first.commands.last().unwrap();
    assert!(started.starts_with("systemctl --user start") && started.contains("-web.service"));
    // The same Plan again changes no file: running units are no obstacle.
    let mut again = Script::new(|line: &str| all(line, "active"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut again)
        .unwrap();
    // Another Plan would change the running web unit: refused, nothing started.
    let mut changed = Fixture::new();
    changed.installation = fixture.installation;
    changed.runtime = fixture.runtime.clone();
    changed.volumes = fixture.volumes.clone();
    changed
        .configs
        .insert(ConfigName::new("web.env").unwrap(), Digest::of(b"new"));
    let next = changed.plan(changed.render());
    let mut running = Script::new(|line: &str| all(line, "active"));
    let error = changed
        .runtime
        .start(&next, &[], &mut Vec::new(), &mut running)
        .unwrap_err();
    assert!(error.to_string().contains("stop it first"), "{error}");
    assert!(!running.commands.iter().any(|c| c.contains(" start ")));
    drop(fixture.home);
}

/// What somebody changed on the server under a running service is told before
/// anything stops: an edited unit file and a drop-in beside it alike.
#[test]
fn a_running_service_whose_installed_files_are_not_the_plans_is_altered() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let altered = |state: &'static str| {
        let mut work = Script::new(move |line: &str| all(line, state));
        fixture.runtime.altered(&plan, &mut work).unwrap()
    };
    assert_eq!(altered("inactive"), BTreeSet::new(), "a first deploy");
    assert_eq!(altered("active").len(), 2, "running without any file");
    let mut work = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap();
    assert_eq!(altered("active"), BTreeSet::new(), "as installed");
    let native = &fixture.runtime.native;
    let directory = native.unit_dir(fixture.installation);
    let unit = |service: &str| {
        let name = native.installation(fixture.installation);
        directory.join(format!("{name}-0-{service}.container"))
    };
    let mut text = std::fs::read_to_string(unit("web")).unwrap();
    text.push_str("\n[Service]\nRestartSec=5\n");
    std::fs::write(unit("web"), text).unwrap();
    let dropins = unit("db").with_extension("container.d");
    std::fs::create_dir(&dropins).unwrap();
    std::fs::write(dropins.join("memory.conf"), "[Container]\n").unwrap();
    let names = |set: BTreeSet<LogicalName>| -> Vec<String> {
        set.iter().map(ToString::to_string).collect()
    };
    assert_eq!(names(altered("active")), ["db", "web"]);
    assert_eq!(names(altered("inactive")), [""; 0], "a start installs it");
    // Once stopped, a start puts back the files of the Plan, drop-in too.
    let mut work = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap();
    assert!(!dropins.exists());
    assert_eq!(altered("active"), BTreeSet::new());
}

/// Networks on the host as `podman network ls` prints them: `isolated` ones
/// carry vsd's labels and option, `open` ones only the labels, as before
/// 0.9.0.
fn network_ls(fixture: &Fixture, isolated: bool) -> String {
    let store = fixture.runtime.native.store;
    let installation = fixture.installation;
    let options = if isolated {
        r#","options":{"isolate":"strict"}"#
    } else {
        ""
    };
    format!(
        r#"[{{"name":"vsdeploy-{store}-{installation}","labels":{{"io.vsdeploy.store":"{store}","io.vsdeploy.installation":"{installation}"}}{options}}}]"#
    )
}

/// Start `plan` with these networks on the host while its services are in
/// `state`: the commands about networks, without their ID.
fn network_commands(
    fixture: &Fixture,
    plan: &Plan,
    networks: &str,
    state: &str,
) -> (Vec<String>, Vec<String>) {
    let mut work = Script::new(|line: &str| {
        if line.contains("network ls") {
            ok(networks)
        } else {
            all(line, state)
        }
    });
    fixture
        .runtime
        .start(plan, &[], &mut Vec::new(), &mut work)
        .unwrap();
    let name = fixture.runtime.native.installation(fixture.installation);
    let commands = work.commands.iter().filter(|line| {
        line.starts_with("podman network") && !line.contains(" ls ")
            || line.contains("-network.service")
    });
    (
        commands.map(|line| line.replace(&name, "NAME")).collect(),
        work.notes,
    )
}

/// The network's unit stays active when the network is gone, so the start
/// makes it; one from before 0.9.0 is made again, closed, once nothing runs
/// in it.
#[test]
fn a_start_makes_a_missing_network_and_closes_an_old_one() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let (missing, _) = network_commands(&fixture, &plan, "[]", "inactive");
    let [create] = missing.as_slice() else {
        panic!("one command: {missing:?}");
    };
    assert!(
        create.starts_with("podman network create --ignore --opt=isolate=strict --label=")
            && create.ends_with(" NAME"),
        "{create}"
    );
    let native = &fixture.runtime.native;
    let file = native.unit_dir(fixture.installation).join(format!(
        "{}.network",
        native.installation(fixture.installation)
    ));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\nOptions=isolate=strict\n"), "{text}");

    let current = network_ls(&fixture, true);
    let (kept, _) = network_commands(&fixture, &plan, &current, "active");
    assert_eq!(kept.len(), 0, "{kept:?}");

    // What 0.8.0 installed: the same services, the network without the option.
    std::fs::write(&file, text.replace("Options=isolate=strict\n", "")).unwrap();
    let old = network_ls(&fixture, false);
    let (busy, notes) = network_commands(&fixture, &plan, &old, "active");
    assert_eq!(busy.len(), 0, "{busy:?}");
    assert!(
        notes.iter().any(|note| note.contains("by address")),
        "{notes:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let (idle, _) = network_commands(&fixture, &plan, &old, "inactive");
    assert_eq!(
        idle[..2],
        [
            "systemctl --user stop NAME-network.service",
            "podman network rm NAME"
        ]
    );
    assert_eq!(idle[2..], missing);
}

/// A network of the same name that vsd did not make is refused before
/// anything stops.
#[test]
fn a_foreign_network_is_refused() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let name = fixture.runtime.native.installation(fixture.installation);
    let mut foreign = Script::new(|_: &str| ok(&format!(r#"[{{"name":"{name}"}}]"#)));
    let error = fixture
        .runtime
        .networks_usable(&plan, &mut foreign)
        .unwrap_err();
    assert!(
        error.to_string().contains("without vsd's labels"),
        "{error}"
    );
    let mut fresh = Script::new(|_: &str| ok("[]"));
    fixture.runtime.networks_usable(&plan, &mut fresh).unwrap();
}

fn attached(service: &str, network: NetworkId, aliases: &[&str]) -> Attachment {
    let name = |text: &str| LogicalName::new(text).unwrap();
    Attachment {
        service: name(service),
        network,
        name: "edge".parse().unwrap(),
        aliases: aliases.iter().map(|alias| name(alias)).collect(),
    }
}

/// Every name goes to its own network: `NetworkAlias=` would answer to the
/// name of the service on the networks of the Store too. A service that
/// joins none renders as before, whatever its neighbour does.
#[test]
fn an_attached_service_has_its_names_per_network() {
    let mut fixture = Fixture::new();
    let units = |fixture: &Fixture| {
        let text = fixture.render().backend;
        let plan: crate::render::NativePlan = serde_json::from_str(text.as_str()).unwrap();
        let named = |service: &str| {
            let (_, text) = plan
                .units
                .iter()
                .find(|(file, _)| file.ends_with(&format!("-{service}.container")))
                .unwrap();
            text.clone()
        };
        (named("web"), named("db"))
    };
    let (alone, db) = units(&fixture);
    let (edge, mon) = (NetworkId::generate(), NetworkId::generate());
    fixture.networks = vec![
        attached("web", edge, &["cart", "shop"]),
        attached("web", mon, &[]),
    ];
    let (web, same) = units(&fixture);
    assert_eq!(db, same);
    let private = fixture.runtime.native.installation(fixture.installation);
    let networks = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|line| line.starts_with("Network"));
        lines.map(|line| line.replace(&private, "NAME")).collect()
    };
    assert_eq!(
        networks(&alone),
        ["Network=NAME.network", "NetworkAlias=web"]
    );
    assert_eq!(
        networks(&web),
        [
            "Network=NAME.network:alias=web".to_owned(),
            format!("Network=NAME-net-{edge}.network:alias=cart,alias=shop"),
            format!("Network=NAME-net-{mon}.network"),
        ]
    );
}

/// With a service that must not reach the internet, all meet on a closed
/// network; the others keep the open one as their way out, without a name
/// there, so that a name has one address. Published ports stay.
#[test]
fn services_meet_a_closed_one_on_a_closed_network() {
    let manifest = MANIFEST.replace("[services.db]\n", "[services.db]\ninternet = false\n");
    assert_ne!(manifest, MANIFEST);
    let mut fixture = Fixture::with_manifest(&manifest);
    let edge = NetworkId::generate();
    fixture.networks = vec![attached("db", edge, &["store"])];
    let rendered = fixture.render();
    let native = fixture.runtime.native.clone();
    let private = native.installation(fixture.installation);
    let lines = |service: &str| -> Vec<String> {
        let text = unit(&rendered, service).replace(&private, "NAME");
        let lines = text
            .lines()
            .filter(|line| line.starts_with("Network") || line.starts_with("PublishPort"));
        lines.map(str::to_owned).collect()
    };
    assert_eq!(
        lines("web"),
        [
            "Network=NAME.network",
            "Network=NAME-closed.network:alias=web",
            "PublishPort=127.0.0.1:8080:8000/tcp",
        ]
    );
    assert_eq!(
        lines("db"),
        [
            "Network=NAME-closed.network:alias=db".to_owned(),
            format!("Network=NAME-net-{edge}.network:alias=store"),
        ]
    );

    fixture.networks.clear();
    let plan = fixture.plan(fixture.render());
    let current = network_ls(&fixture, true);
    let (made, _) = network_commands(&fixture, &plan, &current, "inactive");
    let [create] = made.as_slice() else {
        panic!("one command: {made:?}");
    };
    assert!(
        create.starts_with("podman network create --ignore --opt=isolate=strict --internal ")
            && create.ends_with(" NAME-closed"),
        "{create}"
    );
    let file = native
        .unit_dir(fixture.installation)
        .join(format!("{private}-closed.network"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\nInternal=true\n"), "{text}");

    // Without the mark again, the units are those of 0.8.0 and the file goes.
    let open = Fixture {
        definition: Fixture::new().definition,
        ..fixture
    };
    let plan = open.plan(open.render());
    let (left, _) = network_commands(&open, &plan, &current, "inactive");
    assert_eq!(left, ["systemctl --user stop NAME-closed-network.service"]);
    assert!(!file.exists());
}

/// A removal takes both networks of the Installation, also when its last
/// Plan used one; and others are kept out only when both keep them out.
#[test]
fn the_closed_network_belongs_to_its_installation() {
    let fixture = Fixture::new();
    let store = fixture.runtime.native.store;
    let installation = fixture.installation;
    let network = |suffix: &str, internal: bool, options: &str| {
        format!(
            r#"{{"name":"vsdeploy-{store}-{installation}{suffix}","internal":{internal},"labels":{{"io.vsdeploy.store":"{store}","io.vsdeploy.installation":"{installation}"}},"options":{options}}}"#
        )
    };
    let strict = r#"{"isolate":"strict"}"#;
    let closed = network("-closed", true, strict);
    for (open, isolated) in [(strict, true), ("{}", false)] {
        let private = network("", false, open);
        for listed in [
            format!("[{private},{closed}]"),
            format!("[{closed},{private}]"),
        ] {
            let mut work = Script::new(|_: &str| ok(&listed));
            let podman = fixture.runtime.native.podman();
            let found = crate::networks::isolation(podman, &mut work).unwrap();
            assert_eq!(found, [(installation, isolated)].into());
        }
    }
    let listed = format!("[{},{closed}]", network("", false, strict));
    let mut work = Script::new(|line: &str| {
        if line.contains("network ls") {
            ok(&listed)
        } else {
            host(line)
        }
    });
    crate::networks::remove(&fixture.runtime.native, installation, &mut work).unwrap();
    let removed: Vec<&String> = work
        .commands
        .iter()
        .filter(|line| line.starts_with("podman network rm "))
        .collect();
    assert_eq!(removed.len(), 2, "{removed:?}");
}

/// Each member brings its own file of the one network, so that no unit of an
/// Installation stops the services of another; one that leaves takes its
/// file away and leaves the network.
#[test]
fn a_network_of_the_store_is_made_by_its_members_and_outlives_them() {
    let mut fixture = Fixture::new();
    let edge = NetworkId::generate();
    fixture.networks = vec![attached("web", edge, &["shop"])];
    let joined = fixture.plan(fixture.render());
    let private = network_ls(&fixture, true);
    let (made, _) = network_commands(&fixture, &joined, &private, "inactive");
    let store = fixture.runtime.native.store;
    let shared = format!("vsdeploy-{store}-net-{edge}");
    assert_eq!(
        made,
        [format!(
            "podman network create --ignore --opt=isolate=strict --internal \
             --label=io.vsdeploy.store={store} --label=io.vsdeploy.network={edge} {shared}"
        )]
    );
    let native = &fixture.runtime.native;
    let stem = format!("{}-net-{edge}", native.installation(fixture.installation));
    let file = native
        .unit_dir(fixture.installation)
        .join(format!("{stem}.network"));
    let text = std::fs::read_to_string(&file).unwrap();
    for line in [
        format!("NetworkName={shared}"),
        "Internal=true".to_owned(),
        "Options=isolate=strict".to_owned(),
    ] {
        assert!(text.lines().any(|found| found == line), "{text}");
    }

    fixture.networks.clear();
    let left = fixture.plan(fixture.render());
    let (leaving, _) = network_commands(&fixture, &left, &private, "inactive");
    assert_eq!(
        leaving,
        [format!(
            "systemctl --user stop NAME-net-{edge}-network.service"
        )]
    );
    assert!(!file.exists());
}

/// A network of the Store with other options would let strangers in, or its
/// members out by a random way.
#[test]
fn a_network_of_the_store_is_checked_before_it_is_used_or_removed() {
    let mut fixture = Fixture::new();
    let edge = NetworkId::generate();
    fixture.networks = vec![attached("web", edge, &["shop"])];
    let plan = fixture.plan(fixture.render());
    let store = fixture.runtime.native.store;
    let listed = |id: NetworkId, internal: bool| {
        format!(
            r#"[{{"name":"vsdeploy-{store}-net-{edge}","internal":{internal},"labels":{{"io.vsdeploy.store":"{store}","io.vsdeploy.network":"{id}"}},"options":{{"isolate":"strict"}}}}]"#
        )
    };
    let usable = |listed: String| {
        let mut work = Script::new(|_: &str| ok(&listed));
        fixture.runtime.networks_usable(&plan, &mut work)
    };
    usable(listed(edge, true)).unwrap();
    let error = usable(listed(edge, false)).unwrap_err().to_string();
    assert!(error.contains("not internal"), "{error}");
    let foreign = listed(NetworkId::generate(), true);
    let error = usable(foreign.clone()).unwrap_err().to_string();
    assert!(error.contains("without vsd's labels"), "{error}");

    let remove = |listed: String| {
        let mut work = Script::new(|_: &str| ok(&listed));
        let removed = fixture.runtime.remove_network(edge, &mut work);
        (removed, work.commands.len())
    };
    assert!(matches!(remove("[]".to_owned()), (Ok(()), 1)));
    assert!(matches!(remove(listed(edge, true)), (Ok(()), 2)));
    assert!(matches!(remove(foreign), (Err(_), 1)));
}

/// A Plan prepared by 0.8.0 holds its network's file; the network is made as
/// this version makes it, and the files of its services stay as they are.
#[test]
fn a_plan_of_080_starts_with_the_network_of_this_version() {
    let fixture = Fixture::new();
    let rendered = fixture.render();
    let mut text: crate::render::NativePlan =
        serde_json::from_str(rendered.backend.as_str()).unwrap();
    let services = text.units.clone();
    let name = fixture.runtime.native.installation(fixture.installation);
    text.units.insert(
        format!("{name}.network"),
        format!("[Network]\nNetworkName={name}\n"),
    );
    let backend = BackendPlan::new(serde_json::to_string(&text).unwrap()).unwrap();
    let plan = fixture.plan(Rendered {
        backend,
        services: rendered.services,
    });
    let mut work = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap();
    let directory = fixture.runtime.native.unit_dir(fixture.installation);
    let read = |file: &str| std::fs::read_to_string(directory.join(file)).unwrap();
    for (file, text) in &services {
        assert_eq!(&read(file), text);
    }
    assert!(read(&format!("{name}.network")).contains("Options=isolate=strict"));
}

/// What another program or the host's settings take from a new version is
/// refused with the way out; what the host's answer does not settle is noted
/// and left to the start.
#[test]
fn a_binding_that_cannot_be_published_is_refused_with_the_reason() {
    let fixture = Fixture::new();
    let try_out = |bindings: &[&str]| {
        let bindings: Vec<HostBinding> = bindings.iter().map(|b| b.parse().unwrap()).collect();
        let mut work = Script::new(|_: &str| ok(""));
        let answer = fixture.runtime.publishable(&bindings, &mut work);
        assert!(work.commands.is_empty(), "{:?}", work.commands);
        (answer.map_err(|error| error.to_string()), work.notes)
    };
    assert_eq!(try_out(&["8080"]), (Ok(()), Vec::new()));
    for (binding, reason) in [
        ("81", "ip_unprivileged_port_start"),
        ("82", "127.0.0.1:82 is in use by another program"),
        ("10.0.0.5:8080", "no address 10.0.0.5"),
    ] {
        let refused = try_out(&["8080", binding]).0.unwrap_err();
        assert!(refused.contains(reason), "{refused}");
    }
    let (answer, notes) = try_out(&["[::]:8080"]);
    assert_eq!((answer, notes.len()), (Ok(()), 1), "{notes:?}");
}

/// The strategy names the services to stop; nothing named runs nothing.
#[test]
fn stop_stops_exactly_the_named_services() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=inactive\nResult=success\nExecMainStatus=0\n")
        } else {
            ok("")
        }
    });
    let db = [LogicalName::new("db").unwrap()].into();
    fixture
        .runtime
        .stop(&plan, &db, &mut Vec::new(), &mut work)
        .unwrap();
    assert_eq!(work.commands.len(), 2, "{:?}", work.commands);
    assert!(work.commands[0].starts_with("systemctl --user stop "));
    assert!(work.commands[1].starts_with("systemctl --user show "));
    assert!(
        work.commands[0].ends_with("-db.service"),
        "{:?}",
        work.commands
    );
    let mut idle = Script::new(|_: &str| ok(""));
    fixture
        .runtime
        .stop(
            &plan,
            &std::collections::BTreeSet::new(),
            &mut Vec::new(),
            &mut idle,
        )
        .unwrap();
    let left = idle.commands;
    assert!(left.is_empty(), "{left:?}");
}

/// A service killed after its stop grace period leaves its unit failed;
/// the stop asked for it, so the mark is cleared, and the operation and its
/// log say what happened.
#[test]
fn a_service_killed_while_stopping_reads_as_stopped() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=failed\nResult=exit-code\nExecMainStatus=137\n")
        } else {
            ok("")
        }
    });
    let db = [LogicalName::new("db").unwrap()].into();
    let mut notices = Vec::new();
    fixture
        .runtime
        .stop(&plan, &db, &mut notices, &mut work)
        .unwrap();
    let killed = vsdeploy_domain::Notice::Killed {
        service: LogicalName::new("db").unwrap(),
        grace_seconds: 10,
    };
    assert_eq!(notices, [killed]);
    assert_eq!(work.commands.len(), 3, "{:?}", work.commands);
    assert!(work.commands[2].starts_with("systemctl --user reset-failed "));
    assert!(work.commands[2].ends_with("-db.service"));
    assert!(
        work.notes.iter().any(|note| note.contains("status 137")),
        "{:?}",
        work.notes
    );
}

/// A program that ends on SIGTERM without handling it also leaves its unit
/// failed, but nobody had to kill it.
#[test]
fn a_service_that_ends_on_its_signal_was_not_killed() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=failed\nResult=exit-code\nExecMainStatus=143\n")
        } else {
            ok("")
        }
    });
    let db = [LogicalName::new("db").unwrap()].into();
    let mut notices = Vec::new();
    fixture
        .runtime
        .stop(&plan, &db, &mut notices, &mut work)
        .unwrap();
    assert_eq!(notices, []);
}

/// A start names the services it found running: it left them alone.
#[test]
fn a_start_names_the_services_that_ran_before() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut down = Script::new(|line: &str| all(line, "inactive"));
    let mut notices = Vec::new();
    fixture
        .runtime
        .start(&plan, &[], &mut notices, &mut down)
        .unwrap();
    assert_eq!(notices, []);
    let ran = vsdeploy_domain::Notice::AlreadyRan {
        services: plan.services().keys().cloned().collect(),
    };
    let mut up = Script::new(|line: &str| all(line, "active"));
    fixture
        .runtime
        .start(&plan, &[], &mut notices, &mut up)
        .unwrap();
    assert_eq!(notices, std::slice::from_ref(&ran));
    // Also when the start fails.
    notices.clear();
    let mut failing = Script::new(|line: &str| {
        if line.contains(" start ") {
            exit(1)
        } else {
            all(line, "active")
        }
    });
    let failed = fixture
        .runtime
        .start(&plan, &[], &mut notices, &mut failing);
    assert!(failed.is_err());
    assert_eq!(notices, [ran]);
}

/// systemd fails a stop that names a unit it does not know and stops the rest:
/// what does not run is stopped, and a stop that left something running fails.
#[test]
fn a_unit_systemd_does_not_know_is_already_stopped() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let both = plan.services().keys().cloned().collect();
    let answer = |state: &'static str| {
        move |line: &str| {
            if line.contains(" stop ") {
                exit(5)
            } else if line.contains("network ls") {
                ok("[]")
            } else if line.contains(" show ") {
                all(line, state)
            } else {
                ok("")
            }
        }
    };
    let mut start = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut start)
        .unwrap();

    let mut running = Script::new(answer("active"));
    let error = fixture
        .runtime
        .stop(&plan, &both, &mut Vec::new(), &mut running)
        .unwrap_err();
    assert!(error.to_string().contains("-db.service"), "{error}");
    let error = Lifecycle::remove(&fixture.runtime, fixture.installation, &mut running);
    assert!(error.unwrap_err().to_string().contains("still runs"));

    let mut gone = Script::new(answer("inactive"));
    fixture
        .runtime
        .stop(&plan, &both, &mut Vec::new(), &mut gone)
        .unwrap();
    Lifecycle::remove(&fixture.runtime, fixture.installation, &mut gone).unwrap();
    drop(fixture.home);
}

/// systemd refuses to start a unit that was started too often in a short
/// time; only units that failed or restart are given a new count.
#[test]
fn a_start_forgets_earlier_failed_starts() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut first = Script::new(|line: &str| all(line, "inactive"));
    fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut first)
        .unwrap();
    for (state, reset) in [("failed", true), ("activating", true), ("active", false)] {
        let mut work = Script::new(|line: &str| all(line, state));
        fixture
            .runtime
            .start(&plan, &[], &mut Vec::new(), &mut work)
            .unwrap();
        let commands = &work.commands;
        assert_eq!(
            commands.iter().any(|c| c.contains(" reset-failed ")),
            reset,
            "{state}: {commands:?}"
        );
        assert!(commands.last().unwrap().contains(" start "), "{commands:?}");
    }
    drop(fixture.home);
}

/// `systemctl show` of two units as systemd 257 answers it: every value named,
/// an empty line between units.
const TWO_RUNNING: &str = "ActiveState=active\nNRestarts=0\n\nActiveState=active\nNRestarts=0\n";

/// D22: a Release that changes only the web image references the same
/// Postgres image as the one before, so the running database's unit is
/// byte-identical and `start` leaves it alone; another image is a change.
#[test]
fn a_dependency_shared_by_two_releases_keeps_its_unit_and_keeps_running() {
    let mut fixture = Fixture::new();
    let first = fixture.render();
    let plan = fixture.plan(first.clone());
    fixture
        .runtime
        .start(
            &plan,
            &[],
            &mut Vec::new(),
            &mut Script::new(|line| all(line, "inactive")),
        )
        .unwrap();
    let web = LogicalName::new("web").unwrap();
    let new_web = ArtifactIdentity::new(Digest::of(b"new web"), Digest::of(b"new web content"));
    fixture.artifacts.insert(web, new_web);
    let next = fixture.render();
    assert_eq!(unit(&first, "db"), unit(&next, "db"));
    assert_ne!(unit(&first, "web"), unit(&next, "web"));
    let next = fixture.plan(next);
    // The strategy stopped web; only its unit changes, so only it is asked.
    let mut work = Script::new(|line: &str| {
        let running = line.contains("-db.service");
        all(line, if running { "active" } else { "inactive" })
    });
    fixture
        .runtime
        .start(&next, &[], &mut Vec::new(), &mut work)
        .unwrap();
    let asked = work.commands.iter().find(|c| c.contains(" show ")).unwrap();
    assert!(asked.contains("-web.service") && !asked.contains("-db.service"));
    let postgres = LogicalName::new("postgres").unwrap();
    let other = ArtifactIdentity::new(Digest::of(b"other postgres"), Digest::of(b"other"));
    fixture.artifacts.insert(postgres, other);
    let mut render = Script::new(|line: &str| {
        host(&line.replace(
            &Digest::of(b"other postgres").to_string(),
            &postgres_id().to_string(),
        ))
    });
    let changed = fixture.plan(
        fixture
            .runtime
            .render(&fixture.input(), &mut render)
            .unwrap(),
    );
    let mut running = Script::new(|line: &str| all(line, "active"));
    let error = fixture
        .runtime
        .start(&changed, &[], &mut Vec::new(), &mut running)
        .unwrap_err();
    assert!(error.to_string().contains("-db.service runs"), "{error}");
}

#[test]
fn systemctl_show_is_read_per_unit_and_an_odd_answer_is_logged() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut ready = Script::new(|_: &str| ok(TWO_RUNNING));
    fixture.runtime.ready(&plan, &mut ready).unwrap();
    // The shape `--value` gives for two units is not taken for three values.
    let mut odd = Script::new(|_: &str| ok("active\n\nactive\n"));
    let error = fixture.runtime.ready(&plan, &mut odd).unwrap_err();
    assert!(
        error.to_string().contains("answer of systemctl show"),
        "{error}"
    );
    assert!(
        odd.notes
            .iter()
            .any(|note| note.contains(r#""active\n\nactive\n""#)),
        "{:?}",
        odd.notes
    );
    drop(fixture.home);
}

/// `podman container inspect` of two containers with `CONTAINER_FORMAT`, as
/// Podman 5.4 prints it: db healthy with a passing check, web without a check
/// and killed once for its memory.
fn inspected_containers(db: &str, web: &str) -> String {
    format!(
        concat!(
            r#"{{"Name":"{db}","State":{{"Running":true,"StartedAt":"2023-11-14T23:13:20.123456789+01:00","#,
            r#""OOMKilled":false,"Health":{{"Status":"healthy","FailingStreak":0,"Log":["#,
            r#"{{"Start":"2023-11-14T22:20:00.1Z","End":"2023-11-14T22:20:00.5Z","ExitCode":1,"Output":"not yet"}},"#,
            r#"{{"Start":"2023-11-14T22:20:10.1Z","End":"2023-11-14T22:20:10.4Z","ExitCode":0,"Output":"accepting connections\n"}}"#,
            r#"]}}}},"Digest":"{digest}"}}"#,
            "\n",
            r#"{{"Name":"{web}","State":{{"Running":true,"StartedAt":"2023-11-14T22:15:00Z","OOMKilled":true,"Health":null}},"Digest":""}}"#,
            "\n",
        ),
        db = db,
        web = web,
        digest = Digest::of(b"definition"),
    )
}

/// The answers of a host whose db and web run: `systemctl show` with the
/// properties observation reads, `podman ps` and `podman container inspect`.
fn observing_host(fixture: &Fixture) -> impl FnMut(&str) -> Result<Completed, RunError> + use<> {
    let container = |service: &str| {
        let name = LogicalName::new(service).unwrap();
        fixture
            .runtime
            .native
            .container(fixture.installation, InstanceIndex::FIRST, &name)
    };
    let (db_name, web_name) = (container("db"), container("web"));
    let listed = format!("{db_name}\nvsdeploy-of-another-plan\n{web_name}\n");
    let inspected = inspected_containers(&db_name, &web_name);
    let unit = |restarts: u32, result: &str, memory: &str| {
        format!(
            "LoadState=loaded\nActiveState=active\nNRestarts={restarts}\nUnitFileState=generated\n\
             Result={result}\nExecMainStatus=0\nMemoryCurrent={memory}\nCPUUsageNSec=[not set]\n\
             TasksCurrent=3\n"
        )
    };
    let target = "LoadState=loaded\nActiveState=active\nNRestarts=0\nUnitFileState=enabled\n";
    let shown = [
        unit(2, "success", "52428800"),
        unit(1, "exit-code", "[not set]"),
        target.to_owned(),
    ]
    .join("\n");
    let networks = network_ls(fixture, false);
    move |line: &str| {
        if line.starts_with("podman network ls") {
            ok(&networks)
        } else if line.starts_with("podman ps") {
            assert!(
                line.contains("--all") && line.contains("--format={{.Names}}"),
                "{line}"
            );
            ok(&listed)
        } else if line.starts_with("podman container inspect") {
            assert!(!line.contains("another-plan"), "{line}");
            ok(&inspected)
        } else if line.contains(" show ") {
            ok(&shown)
        } else {
            ok("")
        }
    }
}

/// D26: one `systemctl show`, one `podman ps`, one `podman container
/// inspect` and one `podman network ls` for every Plan, and only structured fields read.
#[test]
fn observation_reads_every_plan_in_four_commands_from_structured_sources() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(observing_host(&fixture));
    let observed = fixture.runtime.observe(&[&plan], &mut work).unwrap();
    assert_eq!(work.commands.len(), 4, "{:?}", work.commands);
    let status = &observed[&plan.id()];
    assert_eq!(status.isolated, Some(false));
    let digest = |name| status.services[&LogicalName::new(name).unwrap()].digest;
    assert_eq!(digest("db"), Some(Digest::of(b"definition")));
    assert_eq!(digest("web"), None);
    let db = &status.services[&LogicalName::new("db").unwrap()].facts;
    assert_eq!(db.health, Some(vsdeploy_domain::status::Health::Healthy));
    assert_eq!((db.restarts, db.failing_streak), (Some(2), Some(0)));
    // 23:13:20.123 at +01:00 is 22:13:20.123 UTC.
    assert_eq!(
        db.started_at,
        Some(Timestamp::from_unix_millis(1_700_000_000_123))
    );
    let check = db.last_check.as_ref().unwrap();
    assert_eq!(
        (check.exit_code, check.output.as_str()),
        (0, "accepting connections")
    );
    assert_eq!(
        (db.memory_bytes, db.cpu_nanos, db.tasks),
        (Some(52_428_800), None, Some(3))
    );
    assert_eq!(db.last_exit, None, "a run that ended well");
    let web = &status.services[&LogicalName::new("web").unwrap()].facts;
    assert_eq!(
        (web.health, web.last_check.as_ref(), web.restarts),
        (None, None, Some(1))
    );
    assert_eq!(
        web.last_exit,
        Some(vsdeploy_domain::status::LastExit::OutOfMemory)
    );
    assert_eq!(web.memory_bytes, None, "[not set] is not 0");
    assert!(status.autostart);
    let none = fixture.runtime.observe(&[], &mut work).unwrap();
    assert!(none.is_empty());
    assert_eq!(work.commands.len(), 4, "nothing to observe runs nothing");
    drop(fixture.home);
}

/// A Podman that does not answer leaves facts out and says so; the states,
/// which systemd tells, are there all the same.
#[test]
fn observation_says_why_facts_are_missing() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    for (silent, isolated) in [("podman ps", Some(false)), ("podman network ls", None)] {
        let mut host = observing_host(&fixture);
        let mut work = Script::new(|line: &str| {
            if line.starts_with(silent) {
                Err(RunError::TimedOut)
            } else {
                host(line)
            }
        });
        let observed = fixture.runtime.observe(&[&plan], &mut work).unwrap();
        let status = &observed[&plan.id()];
        assert_eq!(status.isolated, isolated);
        let reason = status.unread.as_deref().unwrap();
        assert!(reason.contains(silent), "{reason}");
        let db = &status.services[&LogicalName::new("db").unwrap()];
        assert_eq!(db.state, vsdeploy_domain::status::RunState::Running);
        assert_eq!(db.facts.health.is_none(), silent == "podman ps");
    }
    // An inspection that fails, and one that misses a container that went
    // away since it was listed.
    for (said, unread) in [
        ("Error: database is locked\n", true),
        ("Error: no such container web\n", false),
    ] {
        let mut host = observing_host(&fixture);
        let mut work = Script::new(|line: &str| {
            let mut completed = host(line)?;
            if line.starts_with("podman container inspect") {
                completed.code = Some(125);
                completed.log_tail = said.to_owned();
            }
            Ok(completed)
        });
        let observed = fixture.runtime.observe(&[&plan], &mut work).unwrap();
        assert_eq!(observed[&plan.id()].unread.is_some(), unread, "{said}");
    }
    let mut work = Script::new(observing_host(&fixture));
    let observed = fixture.runtime.observe(&[&plan], &mut work).unwrap();
    assert_eq!(observed[&plan.id()].unread, None);
    drop(fixture.home);
}

#[test]
fn removal_reads_network_labels_as_podman_prints_them() {
    let fixture = Fixture::new();
    let store = fixture.runtime.native.store;
    let installation = fixture.installation;
    let network = fixture.runtime.native.installation(installation);
    // `podman network ls` of Podman 5.4: lower-case keys, unlike volumes.
    let ours = format!(
        r#"[{{"name":"{network}","driver":"bridge","labels":{{"io.vsdeploy.store":"{store}","io.vsdeploy.installation":"{installation}"}}}}]"#
    );
    let mut work = Script::new(|line: &str| {
        if line.contains("network ls") {
            ok(&ours)
        } else if line.contains("volume ls") {
            ok("[]")
        } else {
            ok("")
        }
    });
    Lifecycle::remove(&fixture.runtime, installation, &mut work).unwrap();
    assert!(
        work.commands
            .iter()
            .any(|c| c.starts_with("podman network rm vsdeploy-")),
        "{:?}",
        work.commands
    );
    // A network of the same name without our labels is left alone.
    let mut foreign = Script::new(|line: &str| {
        if line.contains("network ls") {
            ok(&format!(r#"[{{"name":"{network}","driver":"bridge"}}]"#))
        } else if line.contains("volume ls") {
            ok("[]")
        } else {
            ok("")
        }
    });
    let error = Lifecycle::remove(&fixture.runtime, installation, &mut foreign).unwrap_err();
    assert!(error.to_string().contains("nor removed"), "{error}");
    assert!(!foreign.commands.iter().any(|c| c.contains("network rm")));
    // Podman that cannot answer is not a network that is not there.
    let mut broken = Script::new(|line: &str| {
        if line.contains("network ls") {
            Ok(Completed {
                log_tail: "Error: database is locked\n".to_owned(),
                ..Completed::new(Some(125), Vec::new())
            })
        } else if line.contains("volume ls") {
            ok("[]")
        } else {
            ok("")
        }
    });
    let error = Lifecycle::remove(&fixture.runtime, installation, &mut broken).unwrap_err();
    assert_eq!(
        error.to_string(),
        "podman network ls failed: Error: database is locked"
    );
    drop(fixture.home);
}

fn symptom(service: &str, trouble: Trouble) -> Symptom {
    Symptom::new(LogicalName::new(service).unwrap(), trouble)
}

/// A start that fails names the services that are not active, as the
/// application's reason, not as a failed native step.
#[test]
fn a_failed_start_names_the_services_that_did_not_start() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut started = false;
    let mut work = Script::new(move |line: &str| {
        if line.starts_with("systemctl --user start ") {
            started = true;
            exit(1)
        } else if started && line.contains(" show ") {
            ok("ActiveState=active\n\nActiveState=failed\n")
        } else if line.contains(" show ") || line.contains("network ls") {
            all(line, "inactive")
        } else {
            ok("")
        }
    });
    let error = fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap_err();
    assert_eq!(
        error,
        BackendError::not_ready(vec![symptom("web", Trouble::DidNotStart)])
    );
    drop(fixture.home);
}

/// A service that does not start or become ready is named with the last lines
/// of its log, so the error says why without a second command; a journal that
/// cannot be read leaves the error as it is.
#[test]
fn a_readiness_error_carries_the_last_lines_of_the_services_log() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let native = crate::render::NativePlan::of(&plan).unwrap();
    let web = &native.services[&LogicalName::new("web").unwrap()];
    let entry = |micros: u64, message: &str| {
        serde_json::json!({
            "__REALTIME_TIMESTAMP": micros.to_string(),
            "_COMM": "conmon",
            "_TRANSPORT": "journal",
            "_SYSTEMD_USER_UNIT": web.unit,
            "CONTAINER_NAME": web.container,
            "MESSAGE": format!("{message}\n"),
        })
        .to_string()
    };
    let journal = [
        entry(1_000_000, "starting"),
        entry(
            2_000_000,
            "OSError: [Errno 30] Read-only file system: '/var/cache/app'",
        ),
    ]
    .join("\n");
    let mut started = false;
    let mut work = Script::new(move |line: &str| {
        if line.starts_with("systemctl --user start ") {
            started = true;
            exit(1)
        } else if started && line.contains(" show ") {
            ok("ActiveState=active\n\nActiveState=failed\n")
        } else if line.contains(" show ") || line.contains("network ls") {
            all(line, "inactive")
        } else if line.starts_with("journalctl") {
            assert!(
                line.contains("--lines=200") && line.contains("-0-web") && !line.contains("-0-db"),
                "{line}"
            );
            ok(&journal)
        } else {
            ok("")
        }
    });
    let started = (fixture.runtime).start(&plan, &[], &mut Vec::new(), &mut work);
    let error = started.unwrap_err();
    assert_eq!(
        error,
        BackendError::not_ready(vec![symptom("web", Trouble::DidNotStart).output(&[
            "starting".to_owned(),
            "OSError: [Errno 30] Read-only file system: '/var/cache/app'".to_owned(),
        ])])
    );
    drop(fixture.home);
}

/// An image somebody removed: what Podman says does not tell what to do.
#[test]
fn a_start_without_its_image_says_how_to_go_on() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let native = crate::render::NativePlan::of(&plan).unwrap();
    let web = &native.services[&LogicalName::new("web").unwrap()];
    let journal = serde_json::json!({
        "__REALTIME_TIMESTAMP": "1000000",
        "_COMM": "podman",
        "_TRANSPORT": "stdout",
        "_SYSTEMD_USER_UNIT": web.unit,
        "MESSAGE": "Error: 0123: image not known",
    })
    .to_string();
    let mut started = false;
    let mut work = Script::new(move |line: &str| {
        if line.starts_with("systemctl --user start ") {
            started = true;
            exit(1)
        } else if started && line.contains(" show ") {
            ok("ActiveState=active\n\nActiveState=failed\n")
        } else if line.contains(" show ") || line.contains("network ls") {
            all(line, "inactive")
        } else if line.starts_with("journalctl") {
            ok(&journal)
        } else {
            ok("")
        }
    });
    let started = (fixture.runtime).start(&plan, &[], &mut Vec::new(), &mut work);
    let error = started.unwrap_err();
    assert_eq!(
        error,
        BackendError::not_ready(vec![symptom("web", Trouble::DidNotStart).output(&[
            "podman: Error: 0123: image not known".to_owned(),
            "vsd: something other than vsd removed the image of this Release; publish its files \
             as a new Release and deploy that"
                .to_owned(),
        ])])
    );
}

/// A service that ended cleanly while another failed is down too; one that
/// never began, also when it ran at another time, only waited.
#[test]
fn a_service_that_ended_during_a_failed_start_is_named() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let named = |db_started: &'static str| {
        let mut started = false;
        let mut work = Script::new(move |line: &str| {
            if line.starts_with("systemctl --user start ") {
                started = true;
                exit(1)
            } else if started && line.contains(" show ") {
                ok(&format!(
                    "ActiveState=inactive\nExecMainStartTimestampMonotonic={db_started}\n\n\
                     ActiveState=failed\nExecMainStartTimestampMonotonic=9\n"
                ))
            } else if line.contains(" show ") {
                let units = line.split(' ').filter(|word| word.contains(".service"));
                let unit = "ActiveState=inactive\nExecMainStartTimestampMonotonic=5\n\n";
                ok(&unit.repeat(units.count() + line.matches(".target").count()))
            } else if line.contains("network ls") {
                all(line, "inactive")
            } else {
                ok("")
            }
        });
        fixture
            .runtime
            .start(&plan, &[], &mut Vec::new(), &mut work)
            .unwrap_err()
    };
    let web = symptom("web", Trouble::DidNotStart);
    assert_eq!(named("5"), BackendError::not_ready(vec![web.clone()]));
    let db = symptom("db", Trouble::DidNotKeepRunning);
    assert_eq!(named("8"), BackendError::not_ready(vec![db, web]));
}

/// A service that waits for another one is not what failed, and one whose
/// health check failed carries what the check said, read once systemd has
/// started it again.
#[test]
fn a_readiness_error_carries_what_the_failed_health_check_said() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let native = crate::render::NativePlan::of(&plan).unwrap();
    let mut services = native.services.iter();
    let (name, service) = services.find(|(_, it)| it.healthcheck).unwrap();
    let state = |each| ["inactive", "activating"][usize::from(each == name)];
    let states = native.services.keys().map(state);
    let states: Vec<String> = states.map(|it| format!("ActiveState={it}\n")).collect();
    let states = states.join("\n");
    let unhealthy = serde_json::json!({
        "__REALTIME_TIMESTAMP": "1000000",
        "PODMAN_EVENT": "health_status",
        "PODMAN_NAME": service.container,
        "PODMAN_HEALTH_STATUS": "unhealthy",
    })
    .to_string();
    let container = serde_json::json!({
        "Name": service.container,
        "State": { "Health": { "Status": "starting", "Log": [
            { "End": "2026-12-28T13:00:00Z", "ExitCode": 1, "Output": "connection refused\n" },
        ] } },
    })
    .to_string();
    let (mut started, mut looked) = (false, 0);
    let mut work = Script::new(move |line: &str| {
        if line.starts_with("systemctl --user start ") {
            started = true;
            exit(1)
        } else if started && line.contains(" show ") {
            ok(&states)
        } else if line.contains(" show ") || line.contains("network ls") {
            all(line, "inactive")
        } else if line.starts_with("journalctl") {
            ok(&unhealthy)
        } else if line.contains("container inspect") {
            looked += 1;
            let there = looked > 1;
            if there { ok(&container) } else { exit(125) }
        } else {
            ok("")
        }
    });
    let error = fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap_err();
    let at = vsdeploy_domain::Timestamp::parse_rfc3339("2026-12-28T13:00:00.000Z").unwrap();
    let check = HealthCheck::new(at, 1, "connection refused");
    assert_eq!(
        error,
        BackendError::not_ready(vec![
            symptom(name.as_str(), Trouble::DidNotBecomeHealthy).check(Some(check))
        ])
    );
    drop(fixture.home);
}

#[test]
fn check_outcomes_separate_the_application_from_podman() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let outcome = |answer: Result<Completed, RunError>| {
        let mut answer = Some(answer);
        let mut work = Script::new(move |line: &str| {
            if line.starts_with("podman run") {
                answer.take().unwrap_or_else(|| ok(""))
            } else {
                ok("")
            }
        });
        fixture.check(&plan, &mut work, &mut vsdeploy_backend::Unobserved)
    };
    let passed = outcome(ok("")).unwrap();
    assert!(passed.passed() && !passed.runs().is_empty());
    let run = |result: CheckResult| result.runs().last().unwrap().clone();
    let exited = run(outcome(exit(1)).unwrap());
    assert_eq!(exited.outcome, CheckRunOutcome::Exited { code: 1 });
    assert_eq!(exited.service, LogicalName::new("web").unwrap());
    assert!(!exited.command.is_empty(), "the declared command is kept");
    assert_eq!(
        run(outcome(exit(127)).unwrap()).outcome,
        CheckRunOutcome::Exited { code: 127 }
    );
    let timed_out = outcome(Err(RunError::TimedOut)).unwrap();
    assert!(!timed_out.passed());
    assert_eq!(run(timed_out).outcome, CheckRunOutcome::TimedOut);
    let podman = Completed {
        log_tail: "Error: lookup init binary: not found\n".to_owned(),
        ..Completed::new(Some(125), Vec::new())
    };
    assert_eq!(
        outcome(Ok(podman)).unwrap_err().to_string(),
        "podman run of a check failed: Error: lookup init binary: not found"
    );
    assert_eq!(
        outcome(Err(RunError::Cancelled)),
        Err(BackendError::Cancelled)
    );
}

/// What the core is told while a Check runs.
#[derive(Default)]
struct Told(Vec<String>);
impl vsdeploy_backend::CheckProgress for Told {
    fn starting(
        &mut self,
        index: u16,
        total: u16,
        name: vsdeploy_domain::check::CheckName,
    ) -> Result<(), BackendError> {
        self.0.push(format!("start {index}/{total} {name}"));
        Ok(())
    }
    fn finished(
        &mut self,
        index: u16,
        run: &vsdeploy_domain::check::CheckRun,
    ) -> Result<(), BackendError> {
        self.0.push(format!("end {index} {}", run.ended()));
        Ok(())
    }
}

/// Three checks, the second fails (D40): each is announced before it runs
/// and told when it ended, the third never starts, and the failed run keeps
/// its name and its output, cleaned.
#[test]
fn the_second_of_three_checks_fails_and_ends_the_check() {
    let manifest = format!(
        "{MANIFEST}\n[[checks]]\nname = \"files\"\nservice = \"web\"\ncommand = [\"check-files\"]\n\n\
         [[checks]]\nname = \"token\"\nservice = \"web\"\ncommand = [\"check-token\"]\n"
    );
    let fixture = Fixture::with_manifest(&manifest);
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(|line: &str| {
        if line.contains("check-files") {
            Ok(Completed {
                log_tail: "\u{1b}[1mcredential-master\u{1b}[0m: the file is missing\n".to_owned(),
                ..Completed::new(Some(2), Vec::new())
            })
        } else {
            ok("")
        }
    });
    let mut told = Told::default();
    let result = fixture.check(&plan, &mut work, &mut told).unwrap();
    assert_eq!(
        told.0,
        [
            "start 1/3 web",
            "end 1 passed",
            "start 2/3 files",
            "end 2 exited with 2"
        ]
    );
    let names: Vec<&str> = result
        .declared()
        .iter()
        .map(vsdeploy_domain::check::CheckName::as_str)
        .collect();
    assert_eq!(names, ["web", "files", "token"]);
    assert_eq!(result.runs().len(), 2);
    let failed = result.failed().unwrap();
    assert_eq!(failed.output, "credential-master: the file is missing\n");
    assert_eq!(result.reason().unwrap().as_str(), "files exited with 2");
    assert!(!work.commands.iter().any(|c| c.contains("check-token")));
}

/// A check stopped at its time limit keeps what it printed until then.
#[test]
fn a_timed_out_check_keeps_its_output() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let mut work = Script::new(|line: &str| {
        if line.starts_with("podman run") {
            Ok(Completed {
                log_tail: "waiting for the database\n".to_owned(),
                timed_out: true,
                elapsed: Duration::from_secs(30),
                ..Completed::new(None, Vec::new())
            })
        } else {
            ok("")
        }
    });
    let result = fixture
        .check(&plan, &mut work, &mut vsdeploy_backend::Unobserved)
        .unwrap();
    let run = result.failed().unwrap();
    assert_eq!(run.outcome, CheckRunOutcome::TimedOut);
    assert_eq!(run.ended(), "timed out after 30s");
    assert_eq!(run.output, "waiting for the database\n");
}

/// A check runs under its operation's label. One stopped at its time limit
/// may ignore the signal: its container is removed before the Check goes on,
/// so nothing of it runs next to the application (D47).
#[test]
fn the_container_of_a_timed_out_check_is_removed() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let (mut timed_out, mut removals) = (false, 0);
    let mut work = Script::new(|line: &str| {
        if line.starts_with("podman run") {
            timed_out = true;
            Ok(Completed {
                timed_out: true,
                ..Completed::new(None, Vec::new())
            })
        } else if line.starts_with("podman ps --all") {
            // Podman fails the first removal after it lost the monitor.
            ok(if timed_out && removals < 2 {
                "c1\nc2\n"
            } else {
                ""
            })
        } else if line.starts_with("podman rm") {
            removals += 1;
            exit(125)
        } else {
            ok("")
        }
    });
    let result = fixture
        .check(&plan, &mut work, &mut vsdeploy_backend::Unobserved)
        .unwrap();
    assert!(!result.passed());
    let operation = operation();
    let label = format!("io.vsdeploy.check={operation}");
    let run = format!("podman run --label={label} --rm");
    assert!(
        work.commands.iter().any(|line| line.starts_with(&run)),
        "{:#?}",
        work.commands
    );
    let ended = work.commands.split_off(work.commands.len() - 5);
    let list = format!("podman ps --all --quiet --filter=label={label} [despite cancel]");
    let remove = "podman rm --force --time=0 c1 c2 [despite cancel]".to_owned();
    assert_eq!(
        ended,
        [&list, &remove, &list, &remove, &list].map(Clone::clone)
    );
}

/// A store of Podman with a working container of `operation()`'s build, one of
/// another build and one of a service.
fn podman_store(home: &Path) -> PathBuf {
    let root = home.join("storage");
    let record = |id: &str, slice: Option<String>| {
        let data = root.join(format!("overlay-containers/{id}/userdata"));
        std::fs::create_dir_all(&data).unwrap();
        if let Some(slice) = slice {
            let text = serde_json::json!({ "CommonBuildOpts": { "CgroupParent": slice } });
            std::fs::write(data.join("buildah.json"), text.to_string()).unwrap();
        }
    };
    let slice = crate::leftovers::build_slice;
    record("mine", Some(slice(operation())));
    record("other", Some(slice(OperationId::generate())));
    record("service", None);
    root
}

/// What a stopped operation leaves is killed and removed whatever the
/// operation was, and nothing else is touched (D47). The cancel request that
/// stopped it does not stop this.
#[test]
fn settling_ends_the_builds_and_checks_of_the_operation() {
    let fixture = Fixture::new();
    let root = podman_store(fixture.home.path());
    let slice = crate::leftovers::build_slice(operation());
    assert_eq!(slice, "vsdeploybuild0123456789abcdef0123456789abcdef.slice");
    let mut work = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=active\n")
        } else if line.starts_with("podman info") {
            ok(&format!("overlay {}\n", root.display()))
        } else if line.starts_with("podman rm") {
            std::fs::remove_dir_all(root.join("overlay-containers/mine")).unwrap();
            ok("")
        } else {
            ok("")
        }
    });
    Quiescence::settle(&fixture.runtime, operation(), &mut work).unwrap();
    for line in &work.commands {
        assert!(line.ends_with(" [despite cancel]"), "{line}");
    }
    let changing: Vec<&str> = work
        .commands
        .iter()
        .map(|line| line.trim_end_matches(" [despite cancel]"))
        .filter(|line| {
            [" kill ", " stop ", " rm "]
                .iter()
                .any(|verb| line.contains(verb))
        })
        .collect();
    assert_eq!(
        changing,
        [
            format!("systemctl --user kill --signal=SIGKILL {slice}").as_str(),
            format!("systemctl --user stop {slice}").as_str(),
            "podman rm --force --time=0 mine",
        ]
    );
}

/// Nothing left costs three questions and changes nothing; what cannot be
/// removed is an error, so the operation is not taken for ended.
#[test]
fn settling_without_leftovers_changes_nothing_and_a_stuck_one_is_an_error() {
    let fixture = Fixture::new();
    let mut nothing = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=inactive\n")
        } else if line.starts_with("podman info") {
            ok("overlay /nonexistent/storage\n")
        } else {
            assert!(line.starts_with("podman ps "), "{line}");
            ok("")
        }
    });
    Quiescence::settle(&fixture.runtime, operation(), &mut nothing).unwrap();
    assert_eq!(nothing.commands.len(), 3, "{:#?}", nothing.commands);

    let root = podman_store(fixture.home.path());
    let mut stuck = Script::new(|line: &str| {
        if line.contains(" show ") {
            ok("ActiveState=inactive\n")
        } else if line.starts_with("podman info") {
            ok(&format!("overlay {}\n", root.display()))
        } else {
            exit(125)
        }
    });
    let error = Quiescence::settle(&fixture.runtime, operation(), &mut stuck).unwrap_err();
    assert!(error.to_string().contains("podman rm"), "{error}");
}

/// A Plan prepared by 0.8.0 has unnamed checks: they take the default names.
#[test]
fn a_plan_of_080_names_its_checks_after_their_services() {
    let fixture = Fixture::new();
    let mut native: crate::render::NativePlan =
        serde_json::from_str(fixture.render().backend.as_str()).unwrap();
    native.checks.push(native.checks[0].clone());
    for check in &mut native.checks {
        check.name = None;
    }
    let names: Vec<String> = native
        .check_names()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(names, ["web", "web-2"]);
    let text = serde_json::to_string(&native).unwrap();
    assert!(!text.contains("\"name\""), "{text}");
}

#[test]
fn a_missing_or_foreign_volume_is_refused_and_never_created_empty() {
    let fixture = Fixture::new();
    let name = LogicalName::new("pgdata").unwrap();
    let volume = VolumeRef {
        resource: fixture.volumes[&name],
        name: &name,
        native: None,
    };
    let mut missing = Script::new(|_: &str| ok("[]"));
    let error = fixture
        .runtime
        .verify(fixture.installation, &[volume], &mut missing)
        .unwrap_err();
    assert!(error.to_string().contains("never recreates"), "{error}");
    let native = fixture
        .runtime
        .native
        .volume(fixture.installation, volume.resource);
    let mut foreign = Script::new(|_: &str| {
        ok(&format!(
            r#"[{{"Name":"{native}","Labels":{{"io.vsdeploy.store":"someone"}}}}]"#
        ))
    });
    assert!(
        fixture
            .runtime
            .create(fixture.installation, volume, &mut foreign)
            .is_err()
    );
    assert!(!foreign.commands.iter().any(|c| c.contains("volume create")));
}

/// The `[Container]` keys of Quadlet in Podman 5.4.2 (`supportedContainerKeys`
/// of pkg/systemd/quadlet/quadlet.go at v5.4.2); any other key makes the generator refuse the whole unit.
const QUADLET_5_4_CONTAINER_KEYS: &[&str] = &[
    "AddCapability",
    "AddDevice",
    "AddHost",
    "Annotation",
    "AutoUpdate",
    "CgroupsMode",
    "ContainerName",
    "ContainersConfModule",
    "DNS",
    "DNSOption",
    "DNSSearch",
    "DropCapability",
    "Entrypoint",
    "Environment",
    "EnvironmentFile",
    "EnvironmentHost",
    "Exec",
    "ExposeHostPort",
    "GIDMap",
    "GlobalArgs",
    "Group",
    "GroupAdd",
    "HealthCmd",
    "HealthInterval",
    "HealthLogDestination",
    "HealthMaxLogCount",
    "HealthMaxLogSize",
    "HealthOnFailure",
    "HealthRetries",
    "HealthStartPeriod",
    "HealthStartupCmd",
    "HealthStartupInterval",
    "HealthStartupRetries",
    "HealthStartupSuccess",
    "HealthStartupTimeout",
    "HealthTimeout",
    "HostName",
    "IP",
    "IP6",
    "Image",
    "Label",
    "LogDriver",
    "LogOpt",
    "Mask",
    "Mount",
    "Network",
    "NetworkAlias",
    "NoNewPrivileges",
    "Notify",
    "PidsLimit",
    "Pod",
    "PodmanArgs",
    "PublishPort",
    "Pull",
    "ReadOnly",
    "ReadOnlyTmpfs",
    "RemapGid",
    "RemapUid",
    "RemapUidSize",
    "RemapUsers",
    "Rootfs",
    "RunInit",
    "SeccompProfile",
    "Secret",
    "SecurityLabelDisable",
    "SecurityLabelFileType",
    "SecurityLabelLevel",
    "SecurityLabelNested",
    "SecurityLabelType",
    "ServiceName",
    "ShmSize",
    "StartWithPod",
    "StopSignal",
    "StopTimeout",
    "SubGIDMap",
    "SubUIDMap",
    "Sysctl",
    "Timezone",
    "Tmpfs",
    "UIDMap",
    "Ulimit",
    "Unmask",
    "User",
    "UserNS",
    "VolatileTmp",
    "Volume",
    "WorkingDir",
];
/// `supportedNetworkKeys` of the same file.
const QUADLET_5_4_NETWORK_KEYS: &[&str] = &[
    "ContainersConfModule",
    "DNS",
    "DisableDNS",
    "Driver",
    "Gateway",
    "GlobalArgs",
    "IPAMDriver",
    "IPRange",
    "IPv6",
    "Internal",
    "Label",
    "NetworkName",
    "Options",
    "PodmanArgs",
    "ServiceName",
    "Subnet",
];

/// The keys of `group` in a unit's text.
fn keys_of<'a>(text: &'a str, group: &str) -> Vec<&'a str> {
    let mut current = "";
    let mut keys = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name;
        } else if current == group
            && let Some((key, _)) = line.split_once('=')
        {
            keys.push(key);
        }
    }
    keys
}

#[test]
fn every_rendered_quadlet_key_is_known_to_podman_5_4() {
    let fixture = Fixture::new();
    let mut definition = MANIFEST.replace(
        "[[checks]]",
        "[deployments.podman-quadlet]\nschema = 2\nservices.web.container = { ShmSize = \"64m\", Ulimit = \"nofile=1024:2048\", RunInit = \"true\", Entrypoint = \"/bin/sh\", WorkingDir = \"/app\", StopSignal = \"SIGINT\" }\n\n[[checks]]",
    );
    definition = definition.replace(
        "user = \"999:999\"",
        "user = \"999:999\"\ncap_add = [\"CHOWN\"]\nenvironment = { A = \"1\" }",
    );
    let definition = ProjectManifest::parse(definition.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let input = PlanInput {
        definition: &definition,
        ..fixture.input()
    };
    let mut work = Script::new(host);
    let rendered = fixture.runtime.render(&input, &mut work).unwrap();
    let plan: crate::render::NativePlan = serde_json::from_str(rendered.backend.as_str()).unwrap();
    for (file, text) in &plan.units {
        let (group, known) = if file.ends_with(".network") {
            ("Network", QUADLET_5_4_NETWORK_KEYS)
        } else {
            ("Container", QUADLET_5_4_CONTAINER_KEYS)
        };
        let keys = keys_of(text, group);
        assert!(!keys.is_empty(), "{file}");
        for key in keys {
            assert!(
                known.contains(&key),
                "{file}: Quadlet 5.4 has no {group} key {key}"
            );
        }
    }
}

#[test]
fn a_generator_refusal_names_its_reason() {
    let fixture = Fixture::new();
    let mut work = Script::new(|line: &str| {
        if line.contains("quadlet") {
            Ok(Completed::new(
                Some(1),
                b"---x.service---\n[Unit]\nquadlet-generator[42]: converting \"x.container\": unsupported key 'Memory' in group 'Container' in /q/x.container\n".to_vec(),
            ))
        } else {
            host(line)
        }
    });
    let error = fixture
        .runtime
        .render(&fixture.input(), &mut work)
        .unwrap_err();
    assert_eq!(
        error,
        BackendError::refused(
            "the Quadlet generator refused the rendered units: converting \"x.container\": \
             unsupported key 'Memory' in group 'Container' in /q/x.container"
        )
    );
}

#[test]
fn retained_configuration_files_are_exactly_the_kept_keyed_names() {
    let fixture = Fixture::new();
    let directory = fixture.runtime.native.config_dir(fixture.installation);
    std::fs::create_dir_all(&directory).unwrap();
    let (kept, stale) = (Digest::of(b"kept"), Digest::of(b"stale"));
    let unfinished = format!("{kept}.vsdeploy-new");
    for name in [
        kept.to_string(),
        stale.to_string(),
        unfinished.clone(),
        "notes.txt".to_owned(),
    ] {
        std::fs::write(directory.join(name), b"x").unwrap();
    }
    let mut work = Script::new(|_: &str| ok(""));
    Lifecycle::retain_configs(
        &fixture.runtime,
        fixture.installation,
        &[kept].into(),
        &mut work,
    )
    .unwrap();
    assert!(directory.join(kept.to_string()).exists());
    assert!(!directory.join(stale.to_string()).exists());
    assert!(!directory.join(unfinished).exists());
    assert!(
        directory.join("notes.txt").exists(),
        "not a keyed name, not ours"
    );
    assert!(work.notes.iter().any(|note| note.contains("removed")));
    drop(fixture.home);
}

/// A journald cursor of entry `n`.
fn journal_cursor(n: u64) -> String {
    format!("s=ab;i={n:x};b=cd;m=ef;t={n:x};x=12")
}

/// Entry `n` of the service `web` as `journalctl --output=json` prints it.
fn journal_entry(plan: &Plan, n: u64) -> String {
    let native = crate::render::NativePlan::of(plan).unwrap();
    let web = &native.services[&LogicalName::new("web").unwrap()];
    serde_json::json!({
        "__CURSOR": journal_cursor(n),
        "__REALTIME_TIMESTAMP": (n * 1_000_000).to_string(),
        "_COMM": "conmon",
        "_TRANSPORT": "journal",
        "_SYSTEMD_USER_UNIT": web.unit,
        "CONTAINER_NAME": web.container,
        "MESSAGE": format!("line {n}\n"),
    })
    .to_string()
}

/// A log read of the Plan (`--since 10m`, 5 lines) after `after`, whose
/// first journalctl answers `answer` and any later one entry 9; with every
/// journalctl command line asked.
fn read_logs(
    fixture: &Fixture,
    plan: &Plan,
    answer: Result<Completed, RunError>,
    after: Option<&str>,
) -> (vsdeploy_backend::LogText, Vec<String>) {
    let later = journal_entry(plan, 9);
    read_logs_with(fixture, plan, (answer, ok(&later)), after, None)
}

/// [`read_logs`] with a `--grep` pattern; `answers` are those of the first
/// and of the second journalctl.
fn read_logs_with(
    fixture: &Fixture,
    plan: &Plan,
    answers: (Result<Completed, RunError>, Result<Completed, RunError>),
    after: Option<&str>,
    grep: Option<&str>,
) -> (vsdeploy_backend::LogText, Vec<String>) {
    use vsdeploy_backend::{LogRequest, Logs};
    use vsdeploy_domain::logs::{LogCursor, LogFilter, LogPattern, LogTime};
    let (answer, later) = answers;
    let mut answer = Some(answer);
    let mut later = Some(later);
    let mut asked = Vec::new();
    let mut work = Script::new(|line: &str| {
        if line.starts_with("journalctl") {
            asked.push(line.to_owned());
            answer
                .take()
                .or_else(|| later.take())
                .unwrap_or_else(|| ok(""))
        } else {
            ok("")
        }
    });
    let services = std::collections::BTreeSet::new();
    let filter = LogFilter {
        since: Some(LogTime::Ago(600)),
        grep: grep.map(|pattern| LogPattern::new(pattern).unwrap()),
        ..LogFilter::default()
    };
    let after = after.map(|text| LogCursor::new(text).unwrap());
    let request = LogRequest {
        services: &services,
        lines: 5,
        filter: &filter,
        after: after.as_ref(),
    };
    let text = fixture.runtime.read(plan, &request, &mut work).unwrap();
    drop(work);
    (text, asked)
}

/// The numbers of the lines a read answered.
fn line_numbers(text: &vsdeploy_backend::LogText) -> Vec<String> {
    String::from_utf8(text.text.clone())
        .unwrap()
        .lines()
        .map(|line| line.rsplit(' ').next().unwrap().to_owned())
        .collect()
}

/// D21: `logs --follow` reads after a cursor. A first read answers the
/// cursor of its newest line; a read after it starts at that line, which
/// it drops, and says lines may be missing when the line is gone or the
/// cursor cannot be used; a cursor of another form never reaches
/// journalctl.
#[test]
fn a_log_read_after_a_cursor_answers_only_what_came_since() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let (entry, cursor) = (|n| journal_entry(&plan, n), journal_cursor);
    let read = |answer, after: Option<&str>| read_logs(&fixture, &plan, answer, after);
    // A first read: the newest lines and the cursor of the last one.
    let (first, asked) = read(ok(&[entry(1), entry(2)].join("\n")), None);
    assert!(asked[0].contains("--lines=5") && asked[0].contains("--since"));
    assert_eq!(line_numbers(&first), ["1", "2"]);
    assert_eq!(first.cursor.as_ref().unwrap().as_str(), cursor(2));
    assert!(!first.lost);
    // After it: the line it ended with is not answered again; journalctl
    // takes `--cursor` without `--since`.
    let (next, asked) = read(ok(&[entry(2), entry(3)].join("\n")), Some(&cursor(2)));
    assert!(
        asked[0].contains(&format!("--cursor={}", cursor(2))),
        "{asked:?}"
    );
    assert!(!asked[0].contains("--lines") && !asked[0].contains("--since"));
    assert_eq!(line_numbers(&next), ["3"]);
    assert_eq!(next.cursor.unwrap().as_str(), cursor(3));
    assert!(!next.lost);
    // Nothing new: the cursor holds.
    let (quiet, _) = read(ok(&entry(3)), Some(&cursor(3)));
    assert!(line_numbers(&quiet).is_empty() && !quiet.lost);
    assert_eq!(quiet.cursor.unwrap().as_str(), cursor(3));
    // Its line is gone (rotated): what is left, marked.
    let (rotated, _) = read(ok(&entry(7)), Some(&cursor(3)));
    assert_eq!(line_numbers(&rotated), ["7"]);
    assert!(rotated.lost);
    // journalctl cannot seek to it: the oldest lines left, marked.
    let (refused, asked) = read(exit(1), Some(&cursor(4)));
    assert_eq!(asked.len(), 2, "read again without the cursor: {asked:?}");
    assert!(asked[1].contains("--lines=+5"), "{asked:?}");
    assert_eq!(line_numbers(&refused), ["9"]);
    assert!(refused.lost);
    // Not a cursor of this backend: never handed to journalctl.
    let (foreign, asked) = read(ok(&entry(9)), Some("--output=cat"));
    assert!(
        asked.iter().all(|line| !line.contains("--cursor")),
        "{asked:?}"
    );
    assert!(foreign.lost);
}

/// With `--grep`, a bounded first read comes from journalctl newest match
/// first (systemd v257 walks back from the tail): it is answered oldest
/// first, with the cursor of the newest match, so a follow after it
/// answers each later match once. A cursor whose entry was rotated away
/// starts at the oldest entries left, not at the newest, also when more
/// are left than the read's line count (D21).
#[test]
fn a_grep_read_is_in_order_and_a_rotated_cursor_resumes_at_the_oldest() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let (entry, cursor) = (|n| journal_entry(&plan, n), journal_cursor);
    let entries = |numbers: &[u64]| {
        let lines: Vec<String> = numbers.iter().map(|n| entry(*n)).collect();
        ok(&lines.join("\n"))
    };
    let read = |answer, later, after: Option<&str>| {
        read_logs_with(&fixture, &plan, (answer, later), after, Some("line"))
    };
    // The newest five matches, as journalctl prints them: 8, 7, 6, 5, 4.
    let (first, asked) = read(entries(&[8, 7, 6, 5, 4]), ok(""), None);
    assert!(asked[0].contains("--lines=5") && asked[0].contains("--grep=line"));
    // Past the capture limit the first bytes, the newest matches, stay.
    assert!(asked[0].ends_with(" [head]"), "{asked:?}");
    assert_eq!(line_numbers(&first), ["4", "5", "6", "7", "8"]);
    assert_eq!(first.cursor.as_ref().unwrap().as_str(), cursor(8));
    // Following it: journalctl answers from the cursor's entry on.
    let (next, asked) = read(entries(&[8, 9, 10]), ok(""), Some(&cursor(8)));
    assert!(!asked[0].contains("--lines"), "{asked:?}");
    assert!(!asked[0].ends_with(" [head]"), "in order: the tail stays");
    assert_eq!(line_numbers(&next), ["9", "10"]);
    assert_eq!(next.cursor.unwrap().as_str(), cursor(10));
    // Entry 10 was rotated away; 20 to 40 are left, more than five: the
    // read resumes at the oldest of them, marked.
    let mut refused = Completed::new(Some(1), Vec::new());
    refused.log_tail = "Failed to seek to cursor: Invalid argument\n".to_owned();
    let (rotated, asked) = read(
        Ok(refused),
        entries(&[20, 21, 22, 23, 24]),
        Some(&cursor(10)),
    );
    assert!(asked[1].contains("--lines=+5"), "{asked:?}");
    assert_eq!(line_numbers(&rotated), ["20", "21", "22", "23", "24"]);
    assert!(rotated.lost);
    assert_eq!(rotated.cursor.unwrap().as_str(), cursor(24));
}

/// Values reach the container as the manifest gives them: Quadlet copies them
/// into a systemd command line, which would expand `$` and `%` and end a value
/// at a line break.
#[test]
fn unit_values_are_literal_and_cannot_add_lines() {
    let manifest = MANIFEST.replace(
        r#"command = ["gunicorn", "--bind", "0.0.0.0:8000"]"#,
        r#"command = ["sh", "-c", "echo ${HOME} 5%\nVolume=/:/host"]
environment = { PASSWORD = "p$HOME%h" }"#,
    );
    let fixture = Fixture::with_manifest(&manifest);
    let web = unit(&fixture.render(), "web");
    assert!(
        web.contains(r#"Exec="sh" "-c" "echo $${HOME} 5%%\nVolume=/:/host""#),
        "{web}"
    );
    assert!(
        web.contains(r#"Environment="PASSWORD=p$$HOME%%h""#),
        "{web}"
    );
    assert!(!web.lines().any(|line| line == "Volume=/:/host"), "{web}");
}

/// A Release published before the intake refused a value still renders, and a
/// health check of one word is a program, not a line for a shell.
#[test]
fn an_older_release_still_renders_and_a_one_word_health_check_is_a_program() {
    let rendered = |test: &str| {
        let manifest = MANIFEST.replace(r#"["pg_isready", "-U", "shop"]"#, test);
        unit(&Fixture::with_manifest(&manifest).render(), "db")
    };
    let one = rendered(r#"["/bin/check"]"#);
    assert!(one.contains("HealthCmd=CMD /bin/check\n"), "{one}");
    let compose = rendered(r#"["CMD-SHELL", "pg_isready || exit 1"]"#);
    assert!(
        compose.contains(r#"HealthCmd=["CMD-SHELL","pg_isready || exit 1"]"#),
        "{compose}"
    );
}

/// A missing image and a Podman that cannot answer are different failures.
#[test]
fn an_image_podman_cannot_read_is_not_called_missing() {
    let fixture = Fixture::new();
    let render = |list: Result<Completed, RunError>| {
        let mut list = Some(list);
        let mut work = Script::new(move |line: &str| {
            if line.starts_with("podman image inspect") {
                Ok(Completed {
                    log_tail: "Error: database is locked\n".to_owned(),
                    ..Completed::new(Some(125), Vec::new())
                })
            } else if line.starts_with("podman image ls") {
                list.take().unwrap_or_else(|| ok(""))
            } else {
                host(line)
            }
        });
        fixture
            .runtime
            .render(&fixture.input(), &mut work)
            .unwrap_err()
            .to_string()
    };
    let missing = render(ok(""));
    assert!(missing.contains("is not on this host"), "{missing}");
    let broken = render(exit(125));
    assert!(!broken.contains("is not on this host"), "{broken}");
}

/// The services start one after another, so the limit of `systemctl start`
/// covers them all; at that limit the services that are down are named.
#[test]
fn a_start_has_time_for_every_service_and_names_those_that_did_not_make_it() {
    struct Limited(Option<Duration>);
    impl Work for Limited {
        fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError> {
            let words = command.arguments().join(" ");
            if words.starts_with("--user start ") {
                self.0 = Some(command.time_limit());
                return Err(RunError::TimedOut);
            }
            if words.contains(" show ") {
                let units = words.matches(".service").count();
                let state = if self.0.is_some() {
                    "activating"
                } else {
                    "inactive"
                };
                return ok(&format!("ActiveState={state}\n\n").repeat(units));
            }
            if words.starts_with("network ls") {
                return ok("[]");
            }
            ok("")
        }
        fn note(&mut self, _: &str) {}
        fn wait(&mut self, _: Duration) -> Result<(), RunError> {
            Ok(())
        }
        fn try_listen(&mut self, _: std::net::SocketAddr) -> std::io::Result<()> {
            Ok(())
        }
    }
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let native = crate::render::NativePlan::of(&plan).unwrap();
    let mut work = Limited(None);
    let error = fixture
        .runtime
        .start(&plan, &[], &mut Vec::new(), &mut work)
        .unwrap_err();
    assert_eq!(
        error,
        BackendError::not_ready(vec![
            symptom("db", Trouble::DidNotStart),
            symptom("web", Trouble::DidNotStart),
        ])
    );
    let each: u64 = native.services.values().map(|s| s.start_timeout).sum();
    assert_eq!(native.services.len(), 2);
    assert_eq!(work.0, Some(Duration::from_secs(90 + each + 60)));
}

/// The IDs Podman prints are entries of the journal but not lines of a log, so
/// a read of N lines asks for older entries in their place.
#[test]
fn a_log_read_makes_up_for_the_container_ids_it_leaves_out() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let id = |n: u64| {
        journal_entry(&plan, n)
            .replace("conmon", "podman")
            .replace("CONTAINER_NAME", "_PID")
            .replace(&format!("line {n}"), &"8816c0f5".repeat(8))
    };
    let entry = |n| journal_entry(&plan, n);
    let first = [entry(4), entry(5), entry(6), id(7), id(8)];
    let second = [entry(1), entry(2), entry(3)]
        .into_iter()
        .chain(first.clone())
        .collect::<Vec<_>>();
    let answers = (
        ok(&(first.join("\n") + "\n")),
        ok(&(second.join("\n") + "\n")),
    );
    let (text, asked) = read_logs_with(&fixture, &plan, answers, None, None);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[1].contains("--lines=9"), "{asked:?}");
    assert_eq!(line_numbers(&text), ["2", "3", "4", "5", "6"]);
    assert_eq!(text.cursor.unwrap().as_str(), journal_cursor(8));
}

/// journalctl's JSON is several times the lines it becomes, so a bounded log
/// loses only what the lines themselves exceed.
#[test]
fn a_log_keeps_the_newest_lines_up_to_its_bound() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let long = "x".repeat(300_000);
    let entries: Vec<String> = (1..=5)
        .map(|n| journal_entry(&plan, n).replace("line ", &format!("{long} ")))
        .collect();
    let (text, _) = read_logs(&fixture, &plan, ok(&entries.join("\n")), None);
    assert!(text.truncated);
    assert_eq!(line_numbers(&text), ["3", "4", "5"]);
}

/// A check runs with the service's native options that mean something to it.
#[test]
fn a_check_gets_the_native_options_of_its_service() {
    let manifest = format!(
        "{MANIFEST}\n[deployments.podman-quadlet]\nschema = 2\nservices.web.container = {{ \
         ShmSize = \"64m\", Ulimit = \"nofile=1024\", RunInit = \"yes\", WorkingDir = \"/srv\", \
         StopSignal = \"SIGINT\" }}\n"
    );
    let fixture = Fixture::with_manifest(&manifest);
    let plan = fixture.plan(fixture.render());
    let native = crate::render::NativePlan::of(&plan).unwrap();
    let arguments = &native.checks[0].arguments;
    for option in [
        "--shm-size=64m",
        "--ulimit=nofile=1024",
        "--init=true",
        "--workdir=/srv",
    ] {
        assert!(arguments.iter().any(|a| a == option), "{arguments:?}");
    }
    assert!(!arguments.iter().any(|a| a.contains("SIGINT")));
}

/// Run `words` once in a container of `service`, on a host without networks
/// whose `podman run` ends with `answer`.
fn run_once(
    fixture: &Fixture,
    (service, words): (&str, &[&str]),
    mut answer: impl FnMut() -> Result<Completed, RunError>,
) -> (Result<OnceEnd, BackendError>, Vec<String>) {
    let plan = fixture.plan(fixture.render());
    let words = words.iter().map(|word| (*word).to_owned()).collect();
    let request = vsdeploy_backend::RunRequest {
        operation: operation(),
        plan: &plan,
        input: &fixture.input(),
        configs: &[],
        service: &LogicalName::new(service).unwrap(),
        command: &CommandLine::new(words).unwrap(),
        limit: "10m".parse().unwrap(),
    };
    let mut work = Script::new(|line: &str| {
        if line.starts_with("podman run") {
            answer()
        } else if line.starts_with("podman network ls") {
            ok("[]")
        } else {
            host(line)
        }
    });
    let end = fixture.runtime.run_once(&request, &mut work);
    (end, work.commands)
}

fn only_run(commands: &[String]) -> Vec<&str> {
    let mut runs = commands.iter().filter(|c| c.starts_with("podman run"));
    let run = runs.next().unwrap();
    assert!(runs.next().is_none(), "{commands:#?}");
    run.split(' ').collect()
}

/// The container has what the service has, and takes nothing of it: no
/// published port, no name on a network, no entrypoint of the image.
#[test]
fn a_command_runs_once_with_the_volumes_and_networks_of_its_service() {
    let manifest = MANIFEST.replace("[services.db]\n", "[services.db]\ninternet = false\n");
    let mut fixture = Fixture::with_manifest(&manifest);
    let edge = NetworkId::generate();
    fixture.networks = vec![
        attached("web", edge, &["shop"]),
        attached("db", NetworkId::generate(), &["store"]),
    ];
    let native = &fixture.runtime.native;
    let private = native.installation(fixture.installation);
    let (end, commands) = run_once(&fixture, ("web", &["./migrate", "--all"]), || exit(4));
    assert_eq!(end.unwrap(), OnceEnd::Exited(4));
    let run = only_run(&commands);
    let networks: Vec<_> = run.iter().filter(|a| a.starts_with("--network")).collect();
    let open = format!("--network={private}");
    let closed = format!("--network={private}-closed");
    let shared = format!("--network={}", native.network(edge));
    assert_eq!(networks, [&open, &closed, &shared]);
    for option in [
        "--rm",
        "--pull=never",
        "--no-healthcheck",
        "--log-driver=none",
    ] {
        assert!(run.contains(&option), "{option}: {run:?}");
    }
    for option in ["--publish", "--name", "--network-alias"] {
        assert!(!run.iter().any(|a| a.starts_with(option)), "{run:?}");
    }
    let program = run
        .iter()
        .position(|a| a.starts_with("--entrypoint"))
        .unwrap();
    assert_eq!(run[program], r#"--entrypoint=["./migrate"]"#);
    assert_eq!(run[program + 2..], ["--all"]);
    // Every network is there before the container that joins it.
    let created = |line: &&String| line.starts_with("podman network create");
    assert_eq!(commands.iter().filter(created).count(), 4);

    let (_, commands) = run_once(&fixture, ("db", &["pg_dump"]), || exit(0));
    let run = only_run(&commands);
    assert!(run.contains(&closed.as_str()) && !run.contains(&open.as_str()));
    let volume = native.volume(
        fixture.installation,
        fixture.volumes[&LogicalName::new("pgdata").unwrap()],
    );
    let mounted = format!("--volume={volume}:/var/lib/postgresql/data");
    assert!(run.contains(&mounted.as_str()), "{run:?}");
}

/// What Podman says of itself is no exit code of the command, and a command
/// at its limit is gone before anything else goes on.
#[test]
fn a_command_that_could_not_run_or_ran_too_long_is_told_apart() {
    let fixture = Fixture::new();
    let asked = ("web", &["true"][..]);
    let failed = || {
        Ok(Completed {
            log_tail: "Error: no space left\n".to_owned(),
            ..Completed::new(Some(125), Vec::new())
        })
    };
    let error = run_once(&fixture, asked, failed).0.unwrap_err();
    assert!(error.to_string().contains("no space left"), "{error}");
    assert!(
        run_once(&fixture, asked, || Ok(Completed::new(None, Vec::new())))
            .0
            .is_err()
    );
    let cancelled = run_once(&fixture, asked, || Err(RunError::Cancelled)).0;
    assert_eq!(cancelled, Err(BackendError::Cancelled));
    let late = || {
        Ok(Completed {
            timed_out: true,
            ..Completed::new(None, Vec::new())
        })
    };
    let (end, commands) = run_once(&fixture, asked, late);
    assert_eq!(end.unwrap(), OnceEnd::TimedOut);
    let label = format!("--filter=label=io.vsdeploy.check={}", operation());
    assert!(commands.last().unwrap().contains(&label), "{commands:#?}");
}

/// A command inside a service is found again by its mark, gets no key taken
/// away, and only the streams it was given.
#[test]
fn a_command_inside_a_service_is_marked() {
    let fixture = Fixture::new();
    let plan = fixture.plan(fixture.render());
    let web = LogicalName::new("web").unwrap();
    let mut work = Script::new(|line: &str| {
        ok(if line.starts_with("podman ps") {
            "c1\n"
        } else {
            ""
        })
    });
    let inside = fixture.runtime.inside(&plan, &web, &mut work).unwrap();
    let inside = inside.unwrap();
    assert!(fixture.runtime.still_runs(&inside, &mut work).unwrap());
    let name = fixture
        .runtime
        .native
        .container(fixture.installation, InstanceIndex::FIRST, &web);
    assert_eq!(
        work.commands,
        [
            format!("podman ps --no-trunc --quiet --filter=status=running --filter=name=^{name}$"),
            "podman ps --no-trunc --quiet --filter=status=running --filter=id=c1".to_owned(),
        ]
    );
    let exec = vsdeploy_domain::ExecId::generate();
    let command = CommandLine::new(vec!["sh".to_owned(), "--tty".to_owned()]).unwrap();
    for (input, terminal, options) in [
        (false, false, ""),
        (true, false, "--interactive "),
        (true, true, "--interactive --tty "),
    ] {
        let entered = fixture.runtime.enter(&vsdeploy_backend::EnterRequest {
            exec,
            inside: &inside,
            command: &command,
            input,
            terminal,
        });
        assert_eq!(
            entered.arguments().join(" "),
            format!("exec --detach-keys= --env=VSD_EXEC={exec} {options}c1 sh --tty")
        );
    }
    let mut left = Script::new(|_: &str| exit(1));
    assert!(fixture.runtime.end(exec, &mut left).is_err());
    let mark = format!("VSD_EXEC={exec} [despite cancel]");
    assert!(left.commands[0].ends_with(&mark), "{:?}", left.commands);
}
