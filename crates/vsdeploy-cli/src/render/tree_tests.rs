use super::*;
use crate::render::{
    fixed_id,
    tests::{healthy_service, staging},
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

fn store(remote: &str, projects: Option<Vec<ProjectBranch>>, reason: Option<&str>) -> StoreBranch {
    StoreBranch {
        remote: remote.to_owned(),
        target: Some(format!("{remote}/main").parse().unwrap()),
        projects,
        error: None,
        reason: reason.map(str::to_owned),
    }
}

/// The columns line up over all Stores, a sentence widens none, and
/// Projects of one name show their IDs.
#[test]
fn the_tree_of_every_store_lines_up() {
    let zapis = vec![
        entry("production", RunState::Running),
        entry("staging", RunState::Stopped),
    ];
    let projects = vec![
        project(1, "zapis", zapis),
        project(2, "blog", Vec::new()),
        project(3, "blog", Vec::new()),
    ];
    let mut tree = Tree {
        stores: vec![
            store("box", Some(projects), None),
            store("lab", None, Some("no answer in 5 s")),
        ],
        detailed: false,
    };
    let text = |tree: &Tree| tree.text(&Style::new(false)).unwrap();
    assert_eq!(
        text(&tree),
        "\
box/main
├─ zapis
│  ├─ production    running       5 (1.0.1)  127.0.0.1:8080
│  └─ staging       degraded 1/2  5 (1.0.1)  127.0.0.1:8080
├─ blog (a0000002)  no Installation
└─ blog (a0000003)  no Installation
lab/main            no answer in 5 s"
    );
    tree.detailed = true;
    assert_eq!(
        text(&tree),
        "\
box/main
├─ zapis
│  ├─ production    running       5 (1.0.1)
│  │  ├─ api        running       healthy
│  │  └─ proxy      running       healthy    127.0.0.1:8080->http
│  └─ staging       degraded 1/2  5 (1.0.1)
│     ├─ api        stopped       healthy
│     └─ proxy      running       healthy    127.0.0.1:8080->http
├─ blog (a0000002)  no Installation
└─ blog (a0000003)  no Installation
lab/main            no answer in 5 s"
    );
}
