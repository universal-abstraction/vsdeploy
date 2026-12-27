//! `vsd status` over everything this machine manages (D61): each Store of
//! each Remote profile, its Projects and their Installations. A server that
//! does not answer keeps its place in the tree with the reason, and the
//! command then exits 1.
use crate::{
    elsewhere::SeekError,
    error::{CliError, Problem, Result},
    output,
    progress::Ui,
    run,
};
use serde::Serialize;
use vsdeploy_domain::{ProjectId, ProjectName};
use vsdeploy_protocol::{InstallationEntry, OverviewRow, PROTOCOL};
use vsdeploy_workspace::{
    WorkspaceError,
    fleet::{self, Fleet, Patience},
    home::Home,
    link::{Endpoint, Link},
    target::Target,
};

/// Everything the asked Stores run.
#[derive(Debug, Serialize)]
pub(crate) struct Tree {
    pub(crate) stores: Vec<StoreBranch>,
    /// Whether the text form lists the services; the document always does.
    #[serde(skip)]
    pub(crate) detailed: bool,
}

/// One Store, or a Remote profile that cannot be read.
#[derive(Debug, Serialize)]
pub(crate) struct StoreBranch {
    /// The Remote profile.
    pub(crate) remote: String,
    /// `None` when the profile cannot be read: its Stores are not known.
    pub(crate) target: Option<Target>,
    /// `None` when the server did not answer.
    pub(crate) projects: Option<Vec<ProjectBranch>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<Problem>,
    /// `error` for a person, in one line, with what to do about it.
    #[serde(skip)]
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ProjectBranch {
    pub(crate) id: ProjectId,
    pub(crate) name: ProjectName,
    pub(crate) installations: Vec<InstallationEntry>,
}

/// Ask the Stores and print the tree: the one of `target`, else all.
pub(crate) async fn show(
    home: &Home,
    target: Option<Target>,
    detailed: bool,
    ui: &Ui,
) -> Result<()> {
    let fleet = match target {
        Some(target) => Fleet {
            stores: vec![Endpoint::of(&home.remotes(), target)?],
            broken: Vec::new(),
        },
        None => Fleet::of(&home.remotes())?,
    };
    if fleet.stores.is_empty() && fleet.broken.is_empty() {
        return Err(SeekError::NoStore.into());
    }
    let mut stores: Vec<StoreBranch> = asked(home, &fleet)
        .await
        .into_iter()
        .map(|(target, answer)| branch(target, answer))
        .collect();
    stores.extend(fleet.broken.into_iter().map(|(remote, error)| {
        let reason = error.reason();
        StoreBranch {
            remote,
            target: None,
            projects: None,
            error: Some(Problem::of(&error.into())),
            reason: Some(reason),
        }
    }));
    stores.sort_by_key(|store| {
        (
            store.remote.clone(),
            store.target.as_ref().map(ToString::to_string),
        )
    });
    let missing = stores.iter().filter(|it| it.projects.is_none()).count();
    let tree = Tree { stores, detailed };
    output::result(&tree, ui.format)?;
    if missing > 0 {
        let stores = tree.stores.len();
        return Err(CliError::Partial { missing, stores });
    }
    Ok(())
}

type Answer = std::result::Result<Vec<OverviewRow>, WorkspaceError>;

async fn asked(home: &Home, fleet: &Fleet) -> Vec<(Target, Answer)> {
    // A single server is reached as every other command reaches it, so that
    // ssh may ask for a passphrase.
    if let [endpoint] = fleet.stores.as_slice() {
        let answer = alone(home, endpoint).await;
        return vec![(endpoint.target().clone(), answer)];
    }
    let asked = fleet::overview(fleet.stores.clone(), &home.tickets(), Patience::default()).await;
    let mut answers = Vec::new();
    for (endpoint, answer) in asked {
        let target = endpoint.target().clone();
        answers.push((target, answer.map(|(_, rows)| rows)));
    }
    answers
}

async fn alone(home: &Home, endpoint: &Endpoint) -> Answer {
    let mut link = Link::open(endpoint.clone(), None, home.tickets()).await?;
    let rows = fleet::look(&mut link).await?;
    run::close(link).await;
    Ok(rows)
}

fn branch(target: Target, answer: Answer) -> StoreBranch {
    let remote = target.remote().to_string();
    let (projects, error) = match answer {
        Ok(rows) => (Some(projects(rows)), None),
        Err(error) => (None, Some(error)),
    };
    StoreBranch {
        reason: error.as_ref().map(|error| reason(error, &target)),
        error: error.map(|error| Problem::of(&error.into())),
        projects,
        remote,
        target: Some(target),
    }
}

/// Why a Store has no Projects to show, in one line.
fn reason(error: &WorkspaceError, target: &Target) -> String {
    if let WorkspaceError::OtherVersion {
        server, protocol, ..
    } = error
    {
        return if *protocol < PROTOCOL {
            let remote = target.remote();
            format!("vsd-server {server} is older: vsd server upgrade {remote}")
        } else {
            format!("vsd-server {server} is newer: upgrade vsd on this machine")
        };
    }
    let text = error.to_string();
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
