use super::*;

const BASE: &str = r#"schema = 4

[project]
name = "example-service"
version = "1.0.0"

[sources]
include = ["app.py", "deploy/**"]
exclude = ["**/*.tmp"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
context = "."
file = "deploy/Containerfile"
pull = "refresh"
memory = "512m"
cpus = 1

[services.app]
on_change = "restart"
artifact = "app"
configs = { "settings.json" = "/config/settings.json" }
volumes = { data = "/data" }
ports = { http = 8080 }
limits = { memory = "256m" }

[configs."settings.json"]
example = "config/settings.json.example"

[resources.data]
storage = { type = "volume" }

[deployments.podman-quadlet]
schema = 2
"#;

fn parse(text: &str) -> Result<ProjectManifest, ManifestError> {
    ProjectManifest::parse(text.as_bytes())
}

fn replaced(old: &str, new: &str) -> Result<ProjectManifest, ManifestError> {
    assert!(BASE.contains(old), "{old}");
    parse(&BASE.replace(old, new))
}

/// Every problem of a manifest, as a person reads them.
fn problems(text: &str) -> Vec<String> {
    ProjectManifest::read(text.as_bytes())
        .unwrap_err()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn field_of(result: Result<ProjectManifest, ManifestError>) -> String {
    match result {
        Err(ManifestError::Invalid { field, .. } | ManifestError::ManagedResources { field }) => {
            field
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn a_complete_manifest_becomes_a_typed_definition() {
    let definition = parse(BASE).unwrap().into_definition().unwrap();
    assert_eq!(definition.sections().name().as_str(), "example-service");
    assert_eq!(definition.version().as_str(), "1.0.0");
    assert_eq!(definition.manifest_bytes(), BASE.as_bytes());
    let app = LogicalName::new("app").unwrap();
    let ArtifactSource::Build(build) = definition.sections().artifacts()[&app].source() else {
        panic!("a built artifact");
    };
    assert_eq!(build.context(), &BuildContext::ProjectRoot);
    assert_eq!(build.file().as_str(), "deploy/Containerfile");
    assert_eq!(build.pull(), PullPolicy::Refresh);
    assert_eq!(build.memory().as_str(), "512m");
    assert!((build.cpus().get() - 1.0).abs() < f64::EPSILON);
    assert_eq!(
        definition.sections().services()[&app].on_change(),
        OnChange::Restart
    );
    let config = &definition.sections().configs()[&ConfigName::new("settings.json").unwrap()];
    assert!(config.required() && !config.secret_hint());
    let data = &definition.sections().resources()[&LogicalName::new("data").unwrap()];
    assert_eq!(data.management(), Management::Unmanaged);
    let deployment = definition.deployment().unwrap();
    assert_eq!(deployment.kind(), BackendKind::PodmanQuadlet);
    assert!(deployment.section().contains("schema = 2"));
    assert_eq!(deployment.of_service(&app), BTreeMap::new());
    let service = &definition.sections().services()[&app];
    assert_eq!(service.artifact(), &app);
    assert!(service.read_only() && service.cap_add().is_empty());
    assert!(service.internet());
    assert_eq!(service.limits().memory().as_str(), "256m");
    assert_eq!(service.limits().pids(), 512);
    assert_eq!(service.stop_grace_period(), Duration::from_secs(10));
    assert_eq!(service.ports()[&LogicalName::new("http").unwrap()], 8080);
    let left = definition.sections().checks();
    assert!(left.is_empty(), "{left:?}");
    assert!(
        definition
            .sections()
            .sources()
            .selects("deploy/project.toml")
    );
    assert!(!definition.sections().sources().selects("deploy/x.tmp"));
    let inputs: Vec<_> = definition
        .sections()
        .required_inputs()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        inputs,
        [
            "deploy/.project-id",
            "deploy/project.toml",
            "deploy/Containerfile",
            "config/settings.json.example"
        ]
    );
}

#[test]
fn a_service_can_be_kept_from_the_internet() {
    let closed =
        crate::testing::MANIFEST.replace("[services.app]\n", "[services.app]\ninternet = false\n");
    let manifest = parse(&closed).unwrap();
    let app = LogicalName::new("app").unwrap();
    assert!(!manifest.sections().services()[&app].internet());
    let text = closed.replace("internet = false", "internet = \"no\"");
    let error = parse(&text).unwrap_err().to_string();
    assert!(error.contains("internet"), "{error}");
}

#[test]
fn a_service_names_the_networks_it_needs() {
    let with = |app: &str, db: &str| {
        let text = crate::testing::MANIFEST
            .replace("[services.app]\n", &format!("[services.app]\n{app}\n"))
            .replace("[services.db]\n", &format!("[services.db]\n{db}\n"));
        parse(&text)
    };
    let name = |text: &str| LogicalName::new(text).unwrap();
    let named = with(
        "networks = { edge = [\"shop\", \"store\"], mail = [] }",
        "networks = [\"edge\"]",
    )
    .unwrap();
    let services = named.sections().services();
    let edge = &services[&name("app")].networks()[&name("edge")];
    assert_eq!(*edge, [name("shop"), name("store")].into());
    assert!(services[&name("app")].networks()[&name("mail")].is_empty());
    assert!(services[&name("db")].networks()[&name("edge")].is_empty());
    // Its own name is no other service's.
    with("networks = { edge = [\"app\"] }", "").unwrap();
    for (app, db, expected) in [
        ("networks = [\"default\"]", "", "already"),
        ("networks = [\"Edge\"]", "", "logical name"),
        ("networks = [\"edge\", \"edge\"]", "", "twice"),
        ("networks = { edge = [\"x\", \"x\"] }", "", "twice"),
        ("networks = \"edge\"", "", "expected networks = ["),
        (
            "networks = { edge = [\"db\"] }",
            "",
            "db is another service of the Project",
        ),
        (
            "networks = { edge = [\"shop\"] }",
            "networks = { edge = [\"shop\"] }",
            "service app has the name shop there",
        ),
    ] {
        let error = with(app, db).unwrap_err().to_string();
        assert!(error.contains(expected), "{app}: {error}");
    }
}

#[test]
fn incomplete_manifests_report_what_is_missing() {
    let minimal =
        parse("schema = 4\n[project]\nname = \"existing\"\n[sources]\ninclude = [\"deploy/**\"]\n")
            .unwrap();
    assert_eq!(minimal.missing(), ["project.version", "services"]);
    assert_eq!(
        minimal.into_definition().unwrap_err(),
        ManifestError::Incomplete(vec!["project.version".into(), "services".into()])
    );
    let without_backend = BASE.replace("\n[deployments.podman-quadlet]\nschema = 2\n", "");
    let definition = parse(&without_backend).unwrap().into_definition().unwrap();
    assert!(definition.deployment().is_none());
    let without_version = replaced("version = \"1.0.0\"\n", "").unwrap();
    assert_eq!(without_version.missing(), ["project.version"]);
}

#[test]
fn managed_resources_are_refused_at_the_boundary() {
    let driver = "\n[management.driver]\ncontract = 1\nartifact = \"app\"\ncommand = [\"x\"]\n";
    let error = parse(&format!("{BASE}{driver}")).unwrap_err();
    assert_eq!(
        error.to_string(),
        "management: managed resources are not supported yet"
    );
    assert!(parse(&format!("{BASE}\n[management]\n")).is_err());
    let managed = replaced(
        "storage = { type = \"volume\" }",
        "storage = { type = \"volume\" }\nmanagement = { enabled = true, kind = \"database\", provider = \"sqlite\" }",
    );
    assert_eq!(field_of(managed), "resources.data.management");
}

#[test]
fn identity_and_unknown_sections_are_refused() {
    assert!(
        replaced(
            "name = \"example-service\"",
            "id = \"x\"\nname = \"example-service\""
        )
        .is_err()
    );
    assert!(parse(&format!("{BASE}\n[backup]\nbefore_promote = true\n")).is_err());
    assert_eq!(
        replaced("schema = 4", "schema = 3").unwrap_err(),
        ManifestError::Schema
    );
    assert_eq!(
        ProjectManifest::parse(b"\xff").unwrap_err(),
        ManifestError::NotUtf8
    );
    assert!(matches!(parse("[project"), Err(ManifestError::Syntax(_))));
    // A person finds a syntax or type error by file, line and column.
    let Err(ManifestError::Syntax(located)) = parse("schema = 4\n\n[project]\nname = 1\n") else {
        panic!("a wrong type is a syntax error");
    };
    assert!(
        located.starts_with("deploy/project.toml:4:8: "),
        "{located}"
    );
    // A duration written as a number is refused at its place, naming the form.
    let Err(ManifestError::Syntax(located)) = replaced("cpus = 1", "cpus = 1\ntimeout = 900")
    else {
        panic!("a number for a duration is a type error");
    };
    assert!(located.starts_with("deploy/project.toml:"), "{located}");
    assert!(
        located.contains(r#"expected a duration such as "30s", "2m", "1h" or "1m30s""#),
        "{located}"
    );
}

/// A syntax or type error names its field as the other errors do, and the
/// kind of value it expected in TOML's words, not Rust's.
#[test]
fn a_type_error_names_its_table_and_field() {
    for (old, new, expected) in [
        (
            "on_change = \"restart\"",
            "on_change = \"restart\"\ncolour = 1",
            "services.app.colour: unknown field `colour`",
        ),
        (
            "memory = \"512m\"",
            "memory = 512",
            "artifacts.app.build.memory: invalid type: integer `512`, expected a string",
        ),
        (
            "cpus = 1",
            "cpus = \"one\"",
            "artifacts.app.build.cpus: invalid type: string \"one\", expected a number",
        ),
        (
            "limits = { memory = \"256m\" }",
            "limits = { memory = \"256m\", pids = \"x\" }",
            "services.app.limits.pids: invalid type: string \"x\", expected a whole number",
        ),
        (
            "limits = { memory = \"256m\" }",
            "limits = { }",
            "services.app.limits: missing field `memory`; add memory = \"256m\"",
        ),
        (
            "include = [\"app.py\", \"deploy/**\"]",
            "include = \"app.py\"",
            "sources.include: invalid type: string \"app.py\", expected an array",
        ),
        (
            "ports = { http = 8080 }",
            "ports = [\"8000\"]",
            "services.app.ports: name each port the service listens on: ports = { http = 8000 }",
        ),
        (
            "ports = { http = 8080 }",
            "environment = { ports = [\"8000\"] }",
            "services.app.environment.ports: invalid type: sequence, expected a string",
        ),
    ] {
        let located = problems(&BASE.replace(old, new)).join("\n");
        assert!(located.contains(expected), "{located}");
        assert!(located.starts_with("deploy/project.toml:"), "{located}");
    }
}

/// `vsd project check` is run once, not once per mistake: every missing
/// field, wrong value and unknown name is named with its place, in the order
/// of the file.
#[test]
fn every_problem_of_a_manifest_is_named_at_once() {
    let text = r#"schema = 4

[project]
name = "shop"

[sources]
include = ["app/[ab]", "deploy/**"]

[artifacts.web]
kind = "oci-image"
build = { context = "." }

[artifacts.job]
kind = "oci-image"
build = { pull = "always", memory = 512, cpus = 1 }

[services.web]
artifact = "web"
user = "app"
configs = { "app.env" = "/config/app.env" }
depends_on = ["job"]
limits = { cpus = 1 }

[services.job]
artifact = "worker"
limits = { memory = "64" }

[configs."app.env"]
required = true

[surprise]
"#;
    assert_eq!(
        problems(text),
        [
            "deploy/project.toml:7:12: sources.include[0]: \"app/[ab]\": only literals, '*', '?' and a standalone '**' are supported",
            "deploy/project.toml:11:1: artifacts.web.build: missing field `pull`; add pull = \"refresh\" (new base images at every publish) or pull = \"pinned\"",
            "deploy/project.toml:11:1: artifacts.web.build: missing field `memory`; add memory = \"1g\"",
            "deploy/project.toml:11:1: artifacts.web.build: missing field `cpus`; add cpus = 2",
            "deploy/project.toml:15:37: artifacts.job.build.memory: invalid type: integer `512`, expected a string",
            "deploy/project.toml:19:1: services.web.user: invalid container user: expected a numeric UID[:GID], such as \"1000:1000\"",
            "deploy/project.toml:22:1: services.web.limits: missing field `memory`; add memory = \"256m\"",
            "deploy/project.toml:25:1: services.job.artifact: worker is not a declared artifact; add [artifacts.worker]",
            "deploy/project.toml:26:12: services.job.limits.memory: invalid memory limit: expected digits followed by m or g, such as \"512m\" or \"2g\"",
            "deploy/project.toml:28:10: configs.app.env: missing field `example`; add example = \"config/NAME.example\", a file of the Project",
            "deploy/project.toml:31:2: surprise: unknown section",
        ]
    );
}

/// A mistake in one entry is not repeated as one of those that name it.
#[test]
fn a_broken_entry_still_counts_as_declared() {
    let broken = BASE.replace("kind = \"oci-image\"", "kind = 1");
    let found = problems(&format!("{broken}\n[[checks]]\nservice = \"app\"\n"));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("artifacts.app.kind"), "{found:?}");
    assert!(
        found[1].contains("checks[0]: missing field `command`"),
        "{found:?}"
    );
}

/// (text in BASE, replacement, field named by the error)
const FIELD_CASES: &[(&str, &str, &str)] = &[
    (
        "name = \"example-service\"",
        "name = \"bad\\u007fname\"",
        "project.name",
    ),
    ("version = \"1.0.0\"", "version = \"-1\"", "project.version"),
    (
        "include = [\"app.py\", \"deploy/**\"]",
        "include = []",
        "sources.include",
    ),
    ("\"deploy/**\"]", "\"deploy/[ab]*\"]", "sources.include[1]"),
    (
        "exclude = [\"**/*.tmp\"]",
        "exclude = [\"a**\"]",
        "sources.exclude[0]",
    ),
    (
        "[artifacts.app]\nkind = \"oci-image\"\n\n[artifacts.app.build]",
        "[artifacts.App]\nkind = \"oci-image\"\n\n[artifacts.App.build]",
        "artifacts.App",
    ),
    (
        "kind = \"oci-image\"",
        "kind = \"registry-image\"",
        "artifacts.app.kind",
    ),
    (
        "context = \".\"",
        "context = \"../x\"",
        "artifacts.app.build.context",
    ),
    (
        "file = \"deploy/Containerfile\"",
        "file = \"/Containerfile\"",
        "artifacts.app.build.file",
    ),
    (
        "pull = \"refresh\"",
        "pull = \"always\"",
        "artifacts.app.build.pull",
    ),
    (
        "memory = \"512m\"",
        "memory = \"0512m\"",
        "artifacts.app.build.memory",
    ),
    (
        "memory = \"512m\"",
        "memory = \"512k\"",
        "artifacts.app.build.memory",
    ),
    ("cpus = 1", "cpus = 0", "artifacts.app.build.cpus"),
    ("cpus = 1", "cpus = 65", "artifacts.app.build.cpus"),
    (
        "cpus = 1",
        "cpus = 1\ntimeout = \"61m\"",
        "artifacts.app.build.timeout",
    ),
    (
        "on_change = \"restart\"",
        "on_change = \"defer\"",
        "services.app.on_change",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"other\"",
        "services.app.artifact",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\ncommand = []",
        "services.app.command",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nuser = \"app\"",
        "services.app.user",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nenvironment = { \"1X\" = \"a\" }",
        "services.app.environment.1X",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nenvironment = { X = \"a\\nb\" }",
        "services.app.environment.X",
    ),
    (
        "\"/config/settings.json\" }",
        "\"config/settings.json\" }",
        "services.app.configs.settings.json",
    ),
    (
        "\"/config/settings.json\" }",
        "\"/config/a b\" }",
        "services.app.configs.settings.json",
    ),
    (
        "volumes = { data = \"/data\" }",
        "volumes = { data = \"/config\" }",
        "services.app",
    ),
    (
        "volumes = { data = \"/data\" }",
        "volumes = { other = \"/data\" }",
        "services.app.volumes.other",
    ),
    (
        "configs = { \"settings.json\" = \"/config/settings.json\" }",
        "configs = { \"other.json\" = \"/config/settings.json\" }",
        "services.app.configs.other.json",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nenv_file = [\"settings.json\", \"settings.json\"]",
        "services.app.env_file",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\ntmpfs = { \"/tmp\" = \"lots\" }",
        "services.app.tmpfs./tmp",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\ncap_add = [\"SYS_ADMIN\"]",
        "services.app.cap_add",
    ),
    (
        "ports = { http = 8080 }",
        "ports = { http = 0 }",
        "services.app.ports.http",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\ndepends_on = [\"app\"]",
        "services.app.depends_on",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\ndepends_on = [\"db\"]",
        "services.app.depends_on[0]",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nstop_grace_period = \"10h\"",
        "services.app.stop_grace_period",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nstop_grace_period = \"301s\"",
        "services.app.stop_grace_period",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nhealthcheck = { test = [\"true\"], retries = 11 }",
        "services.app.healthcheck.retries",
    ),
    (
        "artifact = \"app\"",
        "artifact = \"app\"\nhealthcheck = { test = [\"true\"], interval = \"0s\" }",
        "services.app.healthcheck.interval",
    ),
    (
        "limits = { memory = \"256m\" }",
        "limits = { memory = \"256m\", pids = 1 }",
        "services.app.limits.pids",
    ),
    (
        "limits = { memory = \"256m\" }",
        "limits = { memory = \"256\" }",
        "services.app.limits.memory",
    ),
    (
        "[configs.\"settings.json\"]",
        "[configs.\"a/b\"]",
        "configs.a/b",
    ),
    (
        "example = \"config/settings.json.example\"",
        "example = \"\"",
        "configs.settings.json.example",
    ),
    (
        "type = \"volume\"",
        "type = \"bind\"",
        "resources.data.storage.type",
    ),
];

#[test]
fn every_field_rule_names_its_field() {
    for (old, new, field) in FIELD_CASES {
        assert!(BASE.contains(old), "{old}");
        let found = problems(&BASE.replace(old, new));
        let named = |problem: &String| problem.contains(&format!(": {field}: "));
        assert!(found.iter().any(named), "{new}: {found:?}");
    }
}

#[test]
fn types_are_checked_by_the_document_shape() {
    for (old, new) in [
        ("memory = \"512m\"", "memory = 32"),
        ("on_change = \"restart\"", "on_change = []"),
        (
            "example = \"config/settings.json.example\"",
            "example = false",
        ),
        (
            "example = \"config/settings.json.example\"",
            "required = true",
        ),
        ("limits = { memory = \"256m\" }", ""),
        (
            "storage = { type = \"volume\" }",
            "storage = { type = \"volume\", name = \"data\" }",
        ),
        ("ports = { http = 8080 }", "ports = { http = 70000 }"),
    ] {
        assert!(
            matches!(
                replaced(old, new),
                Err(ManifestError::Syntax(_) | ManifestError::Missing { .. })
            ),
            "{new}"
        );
    }
}

#[test]
fn on_change_is_restart_unless_a_service_asks_for_confirmation() {
    let db_service = "\n[services.db]\non_change = \"confirm\"\nartifact = \"app\"\nlimits = { memory = \"128m\" }\n";
    let both = format!("{BASE}{db_service}");
    let manifest = parse(&both).unwrap();
    let db = LogicalName::new("db").unwrap();
    assert_eq!(
        manifest.sections().services()[&db].on_change(),
        OnChange::Confirm
    );
    let default = replaced("on_change = \"restart\"\n", "").unwrap();
    let app = LogicalName::new("app").unwrap();
    assert_eq!(
        default.sections().services()[&app].on_change(),
        OnChange::Restart
    );
    let only_confirm = BASE.replace("on_change = \"restart\"", "on_change = \"confirm\"");
    assert!(parse(&only_confirm).is_ok(), "no service has to restart");
}

#[test]
fn dependencies_are_declared_and_acyclic() {
    let services = |app: &str, db: &str| {
        let text = BASE.replace(
            "artifact = \"app\"\nconfigs",
            &format!("artifact = \"app\"\n{app}configs"),
        );
        parse(&format!(
            "{text}\n[services.db]\non_change = \"confirm\"\nartifact = \"app\"\nlimits = {{ memory = \"128m\" }}\n{db}"
        ))
    };
    let manifest = services("depends_on = [\"db\"]\n", "").unwrap();
    let app = &manifest.sections().services()[&LogicalName::new("app").unwrap()];
    assert!(app.depends_on().contains(&LogicalName::new("db").unwrap()));
    assert!(
        services("", "depends_on = [\"app\"]\n").is_ok(),
        "any service may wait for another"
    );
    let cycle = services("depends_on = [\"db\"]\n", "depends_on = [\"app\"]\n");
    assert_eq!(field_of(cycle), "services.app.depends_on");
    assert_eq!(
        field_of(services("", "depends_on = [\"cache\"]\n")),
        "services.db.depends_on[0]"
    );
    let waits = services("", "").unwrap();
    assert!(
        waits.sections().services()[&LogicalName::new("db").unwrap()]
            .depends_on()
            .is_empty()
    );
    let cycle = format!(
        "{BASE}\n[services.worker]\nartifact = \"app\"\ndepends_on = [\"web\"]\nlimits = {{ memory = \"64m\" }}\n\n[services.web]\nartifact = \"app\"\ndepends_on = [\"worker\"]\nlimits = {{ memory = \"64m\" }}\n"
    );
    assert!(field_of(parse(&cycle)).ends_with(".depends_on"));
    assert!(
        problems(&cycle)[0].ends_with("the dependencies form a cycle: web -> worker -> web"),
        "{:?}",
        problems(&cycle)
    );
}

/// Each service is looked at once, so a long chain is read as fast as many
/// services alone.
#[test]
fn a_long_chain_of_dependencies_is_no_cycle() {
    use std::fmt::Write as _;
    let mut text = BASE.to_owned();
    for index in 0..3000 {
        writeln!(
            text,
            "[services.s{index}]\nartifact = \"app\"\nlimits = {{ memory = \"64m\" }}\ndepends_on = [\"s{}\"]",
            index + 1
        )
        .unwrap();
    }
    text.push_str("[services.s3000]\nartifact = \"app\"\nlimits = { memory = \"64m\" }\n");
    let start = std::time::Instant::now();
    assert!(parse(&text).is_ok());
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn services_take_compose_like_fields() {
    let fields = "user = \"999:999\"\nenvironment = { PORT = \"8080\" }\nenv_file = [\"settings.json\"]\ntmpfs = { \"/run/app\" = \"16m\" }\nread_only = false\ncap_add = [\"CAP_CHOWN\", \"SETUID\"]\nstop_grace_period = \"1m\"\nhealthcheck = { test = [\"curl\", \"-f\", \"http://127.0.0.1:8080/\"], start_period = \"20s\" }\n";
    let manifest = replaced(
        "artifact = \"app\"\n",
        &format!("artifact = \"app\"\n{fields}"),
    )
    .unwrap();
    let service = &manifest.sections().services()[&LogicalName::new("app").unwrap()];
    assert_eq!(service.user().unwrap().ids(), (999, Some(999)));
    assert_eq!(service.environment().len(), 1);
    assert_eq!(service.env_file().len(), 1);
    assert!(!service.read_only());
    assert_eq!(
        service
            .cap_add()
            .iter()
            .map(|c| c.name())
            .collect::<Vec<_>>(),
        ["CHOWN", "SETUID"]
    );
    assert_eq!(service.stop_grace_period(), Duration::from_mins(1));
    let health = service.healthcheck().unwrap();
    assert_eq!(health.interval(), Duration::from_secs(10));
    assert_eq!(health.retries(), 3);
    assert_eq!(health.deadline(), Duration::from_secs(20 + 3 * 15));
    let left = manifest.sections().warnings();
    assert!(left.is_empty(), "{left:?}");
    let unchecked = parse(BASE).unwrap();
    assert_eq!(unchecked.sections().warnings().len(), 1);
}

#[test]
fn checks_name_a_declared_service() {
    let check = |service: &str| {
        parse(&format!(
            "{BASE}\n[[checks]]\nservice = \"{service}\"\ncommand = [\"python\", \"check.py\"]\n"
        ))
    };
    let manifest = check("app").unwrap();
    let spec = &manifest.sections().checks()[0];
    assert_eq!(spec.timeout(), Duration::from_secs(30));
    assert_eq!(spec.command().program(), "python");
    assert_eq!(field_of(check("db")), "checks[0].service");
}

/// The base manifest with a second service and these checks, each with its
/// name if given and its service.
fn with_checks(entries: &[(Option<&str>, &str)]) -> Result<ProjectManifest, ManifestError> {
    let mut text = BASE.replace(
        "[resources.data]",
        "[services.worker]\nartifact = \"app\"\nlimits = { memory = \"64m\" }\n\n\
         [services.app-2]\nartifact = \"app\"\nlimits = { memory = \"64m\" }\n\n[resources.data]",
    );
    for (name, service) in entries {
        text.push_str("\n[[checks]]\n");
        if let Some(name) = name {
            text.push_str("name = \"");
            text.push_str(name);
            text.push_str("\"\n");
        }
        text.push_str("service = \"");
        text.push_str(service);
        text.push_str("\"\ncommand = [\"check\"]\n");
    }
    parse(&text)
}

fn check_names(result: Result<ProjectManifest, ManifestError>) -> Vec<String> {
    result
        .unwrap()
        .sections()
        .checks()
        .iter()
        .map(|check| check.name().to_string())
        .collect()
}

/// A check's name (D40): the one given, or its service's, numbered among
/// that service's checks.
#[test]
fn checks_have_names_given_or_after_their_service() {
    assert_eq!(
        check_names(with_checks(&[
            (None, "app"),
            (Some("files"), "app"),
            (None, "worker"),
            (None, "app"),
            (Some("2fa-token"), "worker"),
        ])),
        ["app", "files", "worker", "app-3", "2fa-token"]
    );
    assert_eq!(check_names(with_checks(&[])), Vec::<String>::new());
    let longest = "a".repeat(32);
    assert_eq!(
        check_names(with_checks(&[(Some(&longest), "app")])),
        [longest]
    );
}

/// A given name is 1 to 32 lowercase letters, digits and `-`, and unique
/// within the manifest; a refusal names the field of the name a person
/// wrote.
#[test]
fn check_names_out_of_rule_or_taken_twice_are_refused() {
    for bad in [
        "",
        "Files",
        "bot_token",
        "-files",
        "bot token",
        &"a".repeat(33),
    ] {
        let refused = with_checks(&[(None, "app"), (Some(bad), "app")]);
        assert_eq!(field_of(refused), "checks[1].name", "{bad:?}");
    }
    let twice = with_checks(&[(Some("files"), "app"), (Some("files"), "worker")]);
    assert_eq!(field_of(twice), "checks[1].name");
    // A given name is never refused for being another check's default:
    // that check takes the next free name of its service.
    let given = with_checks(&[(None, "app"), (None, "app"), (Some("app-2"), "worker")]);
    assert_eq!(check_names(given), ["app", "app-3", "app-2"]);
    let first = with_checks(&[(Some("app"), "worker"), (None, "app")]);
    assert_eq!(check_names(first), ["app", "app-2"]);
}

/// A manifest of 0.8.0 whose plain defaults would collide stays valid:
/// unnamed checks of `app`, `app` and `app-2` get one name each.
#[test]
fn unnamed_checks_whose_defaults_would_collide_get_one_name_each() {
    let manifest = with_checks(&[(None, "app"), (None, "app"), (None, "app-2")]);
    assert_eq!(check_names(manifest), ["app", "app-2", "app-2-2"]);
}

#[test]
fn optional_configs_and_secret_hints_are_kept() {
    let extra = "\n[configs.\"optional.env\"]\nexample = \"config/optional.env.example\"\nrequired = false\nsecret = true\n";
    let manifest = parse(&format!("{BASE}{extra}")).unwrap();
    let config = &manifest.sections().configs()[&ConfigName::new("optional.env").unwrap()];
    assert!(!config.required() && config.secret_hint());
}

#[test]
fn build_context_and_file_are_independent() {
    let manifest = replaced("context = \".\"", "context = \"app\"").unwrap();
    let ArtifactSource::Build(build) =
        manifest.sections().artifacts()[&LogicalName::new("app").unwrap()].source()
    else {
        panic!("a built artifact");
    };
    assert_eq!(
        build.context(),
        &BuildContext::Directory(RelativePath::new("app").unwrap())
    );
    assert_eq!(build.file().as_str(), "deploy/Containerfile");
}

#[test]
fn preparation_outputs_cannot_replace_deployment_inputs() {
    let step = |outputs: &str| {
        parse(&format!(
            "{BASE}\n[prepare]\ncommand = [\"make\"]\noutputs = {outputs}\ntimeout = \"1m\"\n"
        ))
    };
    let manifest = step("[\"build\"]").unwrap();
    let prepare = manifest.sections().prepare().unwrap();
    assert_eq!(prepare.timeout(), Some(Duration::from_mins(1)));
    assert!(prepare.promises("build") && prepare.promises("build/a.js"));
    assert!(!prepare.promises("builder"));
    assert_eq!(field_of(step("[]")), "prepare.outputs");
    for outputs in ["[\"deploy/x\"]", "[\".hidden\"]", "[\"../x\"]"] {
        assert_eq!(field_of(step(outputs)), "prepare.outputs[0]", "{outputs}");
    }
    assert!(parse(&format!("{BASE}\n[prepare]\n")).is_err());
    let empty_command = format!("{BASE}\n[prepare]\ncommand = []\noutputs = [\"build\"]\n");
    assert_eq!(field_of(parse(&empty_command)), "prepare.command");
}

#[test]
fn one_known_deployment_backend_is_accepted() {
    let other = BASE.replace("[deployments.podman-quadlet]", "[deployments.docker]");
    assert_eq!(
        parse(&other).unwrap_err(),
        ManifestError::UnsupportedBackend("docker".into())
    );
    let both = format!("{BASE}\n[deployments.docker]\nschema = 1\n");
    assert_eq!(
        parse(&both).unwrap_err(),
        ManifestError::UnsupportedBackend("docker".into())
    );
    assert_eq!(BackendKind::PodmanQuadlet.key(), "podman-quadlet");
}

#[test]
fn a_backend_kind_is_written_and_read_by_its_key() {
    assert_eq!("podman-quadlet".parse(), Ok(BackendKind::PodmanQuadlet));
    assert!("docker".parse::<BackendKind>().is_err());
    for kind in BackendKind::ALL {
        assert_eq!(kind.to_string().parse(), Ok(*kind));
    }
}

#[test]
fn a_registry_image_is_fully_qualified_and_pinned_by_digest() {
    use crate::manifest::ImageReference;
    let digest = "a".repeat(64);
    for valid in [
        format!("docker.io/library/postgres:17.9-alpine@sha256:{digest}"),
        format!("quay.io/minio/minio@sha256:{digest}"),
        format!("localhost:5000/team/app:1@sha256:{digest}"),
    ] {
        assert!(ImageReference::new(valid.as_str()).is_ok(), "{valid}");
    }
    for invalid in [
        "docker.io/library/postgres:17".to_owned(),
        format!("postgres:17@sha256:{digest}"),
        format!("docker.io/library/postgres@sha256:{}", "A".repeat(64)),
        format!("docker.io/library/postgres@sha256:{}", "a".repeat(63)),
        format!("docker.io/Library/postgres@sha256:{digest}"),
    ] {
        assert!(ImageReference::new(invalid.as_str()).is_err(), "{invalid}");
    }
    let build = "[artifacts.app.build]\ncontext = \".\"\nfile = \"deploy/Containerfile\"\n\
                 pull = \"refresh\"\nmemory = \"512m\"\ncpus = 1\n";
    assert!(BASE.contains(build));
    let image = format!("image = \"docker.io/library/python@sha256:{digest}\"\n");
    let pulled = ProjectManifest::parse(BASE.replace(build, &image).as_bytes()).unwrap();
    let ArtifactSource::Image(reference) =
        pulled.sections().artifacts()[&LogicalName::new("app").unwrap()].source()
    else {
        panic!("a registry image");
    };
    assert!(
        reference
            .as_str()
            .starts_with("docker.io/library/python@sha256:")
    );
    assert!(
        !pulled
            .sections()
            .required_inputs()
            .iter()
            .any(|input| input.as_str() == "deploy/Containerfile"),
        "a registry image needs no Containerfile"
    );
    let both = BASE.replace(build, &format!("{image}{build}"));
    assert!(ProjectManifest::parse(both.as_bytes()).is_err());
    let neither = BASE.replace(build, "");
    assert!(ProjectManifest::parse(neither.as_bytes()).is_err());
}

/// Every duration of the manifest has one form: whole hours, minutes and
/// seconds, largest first.
#[test]
fn durations_have_one_form_with_hours_minutes_and_seconds() {
    use super::service::optional_duration;
    let range = (Duration::from_secs(1), Duration::from_hours(2));
    let parse = |text: &str| optional_duration("x", Some(text), range);
    for (text, seconds) in [
        ("30s", 30),
        ("2m", 120),
        ("1h", 3600),
        ("1m30s", 90),
        ("1h15m", 4500),
    ] {
        assert_eq!(
            parse(text).unwrap(),
            Some(Duration::from_secs(seconds)),
            "{text}"
        );
    }
    for text in ["", "30", "1s30m", "1m1m", "1.5h", "s", "-1s", "1d", "3h"] {
        assert!(parse(text).is_err(), "{text}");
    }
    assert_eq!(optional_duration("x", None, range).unwrap(), None);
}

fn refusals(text: &str) -> Vec<String> {
    parse(text)
        .unwrap()
        .refusals(&|directory| directory == "app")
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// What an earlier vsd published still parses, or its Releases could not be
/// read; publishing it again is refused before anything is built.
#[test]
fn rules_of_a_publish_do_not_close_stored_manifests() {
    let context = |path: &str| BASE.replace("context = \".\"", &format!("context = \"{path}\""));
    assert_eq!(refusals(BASE), Vec::<String>::new());
    assert_eq!(refusals(&context("app")), Vec::<String>::new());
    let digest = "a".repeat(64);
    let image = |name: &str| {
        let build = BASE.find("[artifacts.app.build]").unwrap();
        let service = BASE.find("[services.app]").unwrap();
        format!(
            "{}image = \"{name}@sha256:{digest}\"\n\n{}",
            &BASE[..build],
            &BASE[service..]
        )
    };
    for good in [
        "docker.io/library/postgres:17.9-alpine",
        "localhost:5000/team/app_x/a.b",
        "quay.io/a/b:V1_x",
    ] {
        assert_eq!(refusals(&image(good)), Vec::<String>::new(), "{good}");
    }
    let prepare = "\n[prepare]\ncommand = [\"make\"]\noutputs = [\"public\", \"deploy\"]\n";
    for (text, field) in [
        (
            context("nosuch"),
            "deploy/project.toml:15:1: artifacts.app.build.context: ",
        ),
        (
            BASE.replace("\"512m\"", "\"1m\""),
            "artifacts.app.build.memory: ",
        ),
        (
            BASE.replace("\"256m\"", "\"99999999999999999999999g\""),
            "services.app.limits.memory: ",
        ),
        (
            BASE.replace("cpus = 1", "cpus = 0.001"),
            "artifacts.app.build.cpus: ",
        ),
        (format!("{BASE}{prepare}"), "prepare.outputs[1]: "),
        (image("--tls-verify=false.x/a"), "artifacts.app.image: "),
        (image("DOCKER.io/a"), "artifacts.app.image: "),
        (image(":/a"), "artifacts.app.image: "),
        (image("a.b/-c"), "artifacts.app.image: "),
        (image("a.b/c:$(x);"), "artifacts.app.image: "),
    ] {
        let found = refusals(&text);
        assert_eq!(found.len(), 1, "{field}: {found:?}");
        assert!(found[0].contains(field), "{found:?}");
    }
}

#[test]
fn an_artifact_no_service_uses_is_a_warning() {
    let spare = "\n[artifacts.spare]\nkind = \"oci-image\"\n[artifacts.spare.build]\npull = \"refresh\"\nmemory = \"1g\"\ncpus = 1\n";
    let warnings = parse(&format!("{BASE}{spare}"))
        .unwrap()
        .sections()
        .warnings();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.starts_with("artifacts.spare is used by no service")),
        "{warnings:?}"
    );
}
