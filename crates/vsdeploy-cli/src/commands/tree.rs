//! `vsd status` over everything this machine manages (D61): each server of
//! the Remote profiles, its Stores, their Projects and Installations. What
//! does not answer keeps its place in the tree with the reason, and the
//! command then exits 1.
use crate::{
    commands::remote::{AccessView, access_view},
    elsewhere::SeekError,
    error::{CliError, Problem, Result},
    output,
    progress::Ui,
};
use serde::Serialize;
use vsdeploy_domain::{ProjectId, ProjectName, StoreId, Version};
use vsdeploy_protocol::{InstallationEntry, OverviewRow, PROTOCOL, StoreDescription};
use vsdeploy_workspace::{
    WorkspaceError,
    fleet::{self, Asked, Fleet, Patience, StoreLook},
    home::Home,
    link::Endpoint,
    names::{KnownProject, Names},
    remote::{Remote, RemoteLoadError},
    target::Target,
};

/// The last level of the tree that gets lines of its own; it sums up what
/// is under it. A person may write its number instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, clap::ValueEnum)]
pub(crate) enum Depth {
    #[value(alias = "1")]
    Server,
    #[value(alias = "2")]
    Store,
    #[value(alias = "3")]
    Project,
    #[value(alias = "4")]
    Installation,
    #[value(alias = "5")]
    Service,
}

/// The asked servers with everything on them, whatever `depth` shows: the
/// document is always whole.
#[derive(Debug, Serialize)]
pub(crate) struct Tree {
    pub(crate) servers: Vec<ServerBranch>,
    #[serde(skip)]
    pub(crate) depth: Depth,
}

/// One Remote profile.
#[derive(Debug, Serialize)]
pub(crate) struct ServerBranch {
    pub(crate) remote: String,
    /// `None` when the profile cannot be read: nothing else is known then.
    pub(crate) connection: Option<ConnectionView>,
    /// The version of `vsd-server`; `None` when it did not say.
    pub(crate) version: Option<Version>,
    pub(crate) stores: Option<Vec<StoreBranch>>,
    /// Why no Store of the server answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<Problem>,
    /// `error` for a person, in one line, with what to do about it.
    #[serde(skip)]
    pub(crate) reason: Option<String>,
}

/// How the profile reaches the server.
#[derive(Debug, Serialize)]
pub(crate) struct ConnectionView {
    pub(crate) transport: &'static str,
    pub(crate) host: String,
    pub(crate) user: Option<String>,
    pub(crate) port: Option<u16>,
    pub(crate) access: AccessView,
    /// "admin@203.0.113.7:2222"
    #[serde(skip)]
    pub(crate) destination: String,
}
impl ConnectionView {
    fn of(remote: &Remote) -> Self {
        let settings = remote.connection();
        Self {
            transport: "ssh",
            host: settings.host.as_str().to_owned(),
            user: settings.user.as_ref().map(|it| it.as_str().to_owned()),
            port: settings.port.map(std::num::NonZero::get),
            access: access_view(remote.access()),
            destination: settings.destination(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct StoreBranch {
    pub(crate) target: Target,
    pub(crate) id: StoreId,
    pub(crate) protected: bool,
    pub(crate) backend: Option<BackendView>,
    /// What the runtime account can still write there.
    pub(crate) free_bytes: Option<u64>,
    /// `None` when the Store did not answer.
    pub(crate) projects: Option<Vec<ProjectBranch>>,
    /// Why, when it is not the server's `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<Problem>,
    #[serde(skip)]
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct BackendView {
    /// Its key in the manifest: "podman-quadlet".
    pub(crate) kind: &'static str,
    /// Of the software it drives.
    pub(crate) version: Option<Version>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ProjectBranch {
    pub(crate) id: ProjectId,
    pub(crate) name: ProjectName,
    pub(crate) installations: Vec<InstallationEntry>,
}

/// Ask the servers and print the tree: the Store of `target`, else all.
pub(crate) async fn show(home: &Home, target: Option<Target>, depth: Depth, ui: &Ui) -> Result<()> {
    let fleet = match target {
        Some(target) => Fleet::alone(Endpoint::of(&home.remotes(), target)?),
        None => Fleet::of(&home.remotes())?,
    };
    if fleet.servers.is_empty() && fleet.broken.is_empty() {
        return Err(SeekError::NoStore.into());
    }
    let asked = fleet::overview(fleet.servers, &home.tickets(), Patience::default()).await;
    let mut servers: Vec<ServerBranch> = asked.into_iter().map(ServerBranch::of).collect();
    let broken = fleet.broken.into_iter();
    servers.extend(broken.map(|(remote, error)| ServerBranch::broken(remote, error)));
    servers.sort_by(|one, other| one.remote.cmp(&other.remote));
    let tree = Tree { servers, depth };
    tree.remember(&home.names());
    output::result(&tree, ui.format)?;
    match tree.missing() {
        0 => Ok(()),
        missing => Err(CliError::Partial {
            missing,
            stores: tree.places(),
        }),
    }
}

impl Tree {
    /// Keep every name for completion.
    fn remember(&self, names: &Names) {
        for store in self.servers.iter().flat_map(|it| &it.stores).flatten() {
            let Some(projects) = &store.projects else {
                continue;
            };
            let known = projects.iter().map(|project| KnownProject {
                id: project.id,
                name: project.name.clone(),
                installations: (project.installations.iter())
                    .map(|it| it.summary.name.clone())
                    .collect(),
            });
            names.whole(&store.target, store.id, &known.collect::<Vec<_>>());
        }
    }

    /// The Stores, and the profiles that cannot say theirs.
    fn places(&self) -> usize {
        let count = |server: &ServerBranch| server.stores.as_ref().map_or(1, Vec::len);
        self.servers.iter().map(count).sum()
    }
    fn missing(&self) -> usize {
        let count = |server: &ServerBranch| {
            server.stores.as_ref().map_or(1, |stores| {
                stores.iter().filter(|it| it.projects.is_none()).count()
            })
        };
        self.servers.iter().map(count).sum()
    }
}

impl ServerBranch {
    fn of(asked: Asked<StoreLook>) -> Self {
        let Asked {
            server,
            answers,
            failed,
        } = asked;
        let mut version = match &failed {
            Some(WorkspaceError::OtherVersion { server, .. }) => Some(server.clone()),
            _ => None,
        };
        let mut answers = answers.into_iter();
        let stores = server.stores.iter().map(|endpoint| {
            let answer = answers.next();
            if let Some(Ok(look)) = &answer {
                version = Some(look.server.clone());
            }
            StoreBranch::of(endpoint, answer)
        });
        let stores = stores.collect();
        let name = server.name.to_string();
        Self {
            connection: Some(ConnectionView::of(&server.remote)),
            version,
            stores: Some(stores),
            reason: failed.as_ref().map(|error| reason(error, &name)),
            error: failed.map(|error| Problem::of(&error.into())),
            remote: name,
        }
    }

    fn broken(remote: String, error: RemoteLoadError) -> Self {
        Self {
            remote,
            connection: None,
            version: None,
            stores: None,
            reason: Some(one_line(&error.reason())),
            error: Some(Problem::of(&error.into())),
        }
    }
}

impl StoreBranch {
    /// Without an answer the server's reason is the Store's.
    fn of(
        endpoint: &Endpoint,
        answer: Option<std::result::Result<StoreLook, WorkspaceError>>,
    ) -> Self {
        let target = endpoint.target().clone();
        let mut branch = Self {
            id: endpoint.store(),
            protected: endpoint.protected(),
            backend: None,
            free_bytes: None,
            projects: None,
            error: None,
            reason: None,
            target,
        };
        match answer {
            Some(Ok(look)) => {
                let StoreDescription {
                    backend,
                    backend_version,
                    free_bytes,
                } = look.store;
                branch.backend = Some(BackendView {
                    kind: backend.key(),
                    version: backend_version,
                });
                branch.free_bytes = free_bytes;
                branch.projects = Some(projects(look.rows));
            }
            Some(Err(error)) => {
                branch.reason = Some(one_line(&error.to_string()));
                branch.error = Some(Problem::of(&error.into()));
            }
            None => {}
        }
        branch
    }
}

/// Why a server has nothing to show, in one line.
fn reason(error: &WorkspaceError, remote: &str) -> String {
    if let WorkspaceError::OtherVersion {
        server, protocol, ..
    } = error
    {
        return if *protocol < PROTOCOL {
            format!("vsd-server {server} is older: vsd server upgrade {remote}")
        } else {
            format!("vsd-server {server} is newer: upgrade vsd on this machine")
        };
    }
    // The line names the server already.
    if let WorkspaceError::Unreachable { failure, .. } = error {
        return one_line(&failure.to_string());
    }
    one_line(&error.to_string())
}

fn one_line(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.collect::<Vec<_>>().join("; ")
}

/// The rows of a Store as a tree; they come ordered by Project.
fn projects(rows: Vec<OverviewRow>) -> Vec<ProjectBranch> {
    let mut projects: Vec<ProjectBranch> = Vec::new();
    for row in rows {
        let known = projects.last().is_some_and(|it| it.id == row.project.id);
        if !known {
            projects.push(ProjectBranch {
                id: row.project.id,
                name: row.project.name,
                installations: Vec::new(),
            });
        }
        if let (Some(project), Some(entry)) = (projects.last_mut(), row.installation) {
            project.installations.push(entry);
        }
    }
    projects
}
