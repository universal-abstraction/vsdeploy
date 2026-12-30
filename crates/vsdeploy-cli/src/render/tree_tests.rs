use super::*;
use crate::{
    commands::{
        remote::AccessView,
        tree::{BackendView, ConnectionView},
    },
    render::{
        fixed_id,
        tests::{healthy_service, staging},
    },
};
use vsdeploy_domain::{InstallationName, LogicalName, ProjectName, status::RunState};

fn service(name: &str, state: RunState, host: Option<&str>) -> (LogicalName, ServiceView) {
    let name = LogicalName::new(name).unwrap();
    let ports = host.map(|host| vsdeploy_domain::plan::PublishedPort {
        service: name.clone(),
        port: LogicalName::new("http").unwrap(),
        container_port: 80,
        binding: host.parse().unwrap(),
    });
    let view = ServiceView {
        state,
        ports: ports.into_iter().collect(),
        ..healthy_service()
    };
    (name, view)
}

/// Release 5 (1.0.1) with two services, of which `api` is in `state`.
fn entry(name: &str, state: RunState) -> InstallationEntry {
    let mut summary = staging().summary;
    summary.name = InstallationName::new(name).unwrap();
    let proxy = service("proxy", RunState::Running, Some("127.0.0.1:8080"));
    InstallationEntry {
        summary,
        runtime: RuntimeView::Observed {
            autostart: true,
            isolated: Some(true),
            unread: None,
            services: [service("api", state, None), proxy].into(),
        },
    }
}

fn project(number: u32, name: &str, installations: Vec<InstallationEntry>) -> ProjectBranch {
    ProjectBranch {
        id: fixed_id(number),
        name: ProjectName::new(name).unwrap(),
        installations,
    }
}

fn store(name: &str, projects: Option<Vec<ProjectBranch>>, reason: Option<&str>) -> StoreBranch {
    let answered = projects.is_some();
    StoreBranch {
        target: name.parse().unwrap(),
        id: fixed_id(9),
        protected: name == "box/main",
        backend: answered.then(|| BackendView {
            kind: "podman-quadlet",
            version: Some("5.4.2".parse().unwrap()),
        }),
        free_bytes: answered.then_some(41 << 30),
        projects,
        error: None,
        reason: reason.map(str::to_owned),
    }
}

fn server(remote: &str, stores: Vec<StoreBranch>, reason: Option<&str>) -> ServerBranch {
    ServerBranch {
        remote: remote.to_owned(),
        connection: Some(ConnectionView {
            transport: "ssh",
            host: format!("{remote}.example"),
            user: Some("admin".to_owned()),
            port: None,
            access: AccessView::Direct,
            destination: format!("admin@{remote}.example"),
        }),
        version: reason.is_none().then(|| "0.10.0".parse().unwrap()),
        stores: Some(stores),
        error: None,
        reason: reason.map(str::to_owned),
    }
}

/// A server with two Stores, one that is down, one without a Store and a
/// profile that cannot be read.
fn servers() -> Vec<ServerBranch> {
    let zapis = vec![
        entry("production", RunState::Running),
        entry("staging", RunState::Stopped),
    ];
    let projects = vec![
        project(1, "zapis", zapis),
        project(2, "blog", Vec::new()),
        project(3, "blog", Vec::new()),
    ];
    let stores = vec![
        store("box/main", Some(projects), None),
        store("box/try", None, Some("no answer in 15 s")),
    ];
    let mut broken = server("typo", Vec::new(), Some("missing field `host`"));
    (broken.connection, broken.stores) = (None, None);
    vec![
        server("box", stores, None),
        server(
            "lab",
            vec![store("lab/main", None, None)],
            Some("no answer in 5 s"),
        ),
        server("new", Vec::new(), None),
        broken,
    ]
}

fn drawn(depth: Depth) -> String {
    let tree = Tree {
        servers: servers(),
        depth,
    };
    tree.text(&Style::new(false)).unwrap()
}

/// One line for each part of an address; the columns of the Installations
/// line up over all servers, and Projects of one name show their IDs.
#[test]
fn the_tree_has_a_line_for_each_part_of_an_address() {
    assert_eq!(
        drawn(Depth::Installation),
        "\
box   ssh admin@box.example · vsd-server 0.10.0
├─ main  podman-quadlet 5.4.2 · 41 GiB free · protected
│  ├─ zapis
│  │  ├─ production  running       5 (1.0.1)  127.0.0.1:8080
│  │  └─ staging     degraded 1/2  5 (1.0.1)  127.0.0.1:8080  api is stopped but should run
│  ├─ blog (a0000002)  no Installation
│  └─ blog (a0000003)  no Installation
└─ try   no answer in 15 s
lab   ssh admin@lab.example · no answer in 5 s
└─ main
new   ssh admin@new.example · vsd-server 0.10.0 · no Store in the profile
typo  missing field `host`"
    );
    let services = drawn(Depth::Service);
    let staging = "\
│  │  └─ staging     degraded 1/2  5 (1.0.1)                        api is stopped but should run
│  │     ├─ api      stopped       healthy
│  │     └─ proxy    running       healthy    127.0.0.1:8080->http
";
    assert!(services.contains(staging), "{services}");
}

/// What is wrong under the last level is said on it.
#[test]
fn the_last_level_sums_up_what_is_under_it() {
    assert_eq!(
        drawn(Depth::Server),
        "\
box   ssh admin@box.example · vsd-server 0.10.0 · try: no answer in 15 s · 2 Installations: 1 degraded
lab   ssh admin@lab.example · no answer in 5 s
new   ssh admin@new.example · vsd-server 0.10.0 · no Store in the profile
typo  missing field `host`"
    );
    let stores = drawn(Depth::Store);
    let main =
        "├─ main  podman-quadlet 5.4.2 · 41 GiB free · protected · 2 Installations: 1 degraded\n";
    assert!(stores.contains(main), "{stores}");
    let projects = drawn(Depth::Project);
    let zapis = "│  ├─ zapis            2 Installations: 1 degraded\n";
    assert!(projects.contains(zapis), "{projects}");
}

/// Little space is said while the Store still opens: with none left nothing
/// answers.
#[test]
fn little_free_space_is_said_next_to_it() {
    let said = |free| {
        let mut store = store("box/main", Some(Vec::new()), None);
        store.free_bytes = Some(free);
        let tree = Tree {
            servers: vec![server("box", vec![store], None)],
            depth: Depth::Store,
        };
        tree.text(&Style::new(false)).unwrap()
    };
    let little = said(300 << 20);
    assert!(
        little.contains(" · only 300 MiB free: too little to publish · "),
        "{little}"
    );
    let enough = said(2 << 30);
    assert!(enough.contains(" · 2048 MiB free · "), "{enough}");
}
