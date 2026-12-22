//! Nearest identity/manifest candidates are independent of Git and readiness.
use super::{
    description::{Authoring, Checks},
    filesystem::Directory,
};
use crate::{ProjectError, ProjectId, Result};
use std::path::{Path, PathBuf};
use vsdeploy_domain::manifest::{IDENTITY_FILE_LEN, MANIFEST_MAX_BYTES, parse_identity_file};
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("no Project candidate at {0}")]
    NotFound(PathBuf),
    #[error(
        "partial Project at {0}; run explicit project init only for identity-only initialization"
    )]
    Partial(PathBuf),
    #[error("unsafe Project candidate at {0}")]
    Unsafe(PathBuf),
    #[error("invalid Project identity at {0}")]
    InvalidIdentity(PathBuf),
    #[error("invalid Project manifest at {path}: {message}")]
    InvalidManifest { path: PathBuf, message: String },
}
#[derive(Clone, Debug)]
pub struct DiscoveredProject {
    pub root: PathBuf,
    pub project_id: ProjectId,
    pub name: String,
}
fn candidate(root: &Path) -> Result<bool> {
    let directory = Directory::open(root)?;
    if !directory.present("deploy")? {
        return Ok(false);
    }
    let deploy = directory
        .directory("deploy")
        .map_err(|_| ProjectError::from(DiscoveryError::Unsafe(root.to_path_buf())))?;
    Ok(deploy.present(".project-id")? || deploy.present("project.toml")?)
}
pub fn selected_root(start: &Path, explicit: bool) -> Result<PathBuf> {
    let start = start.canonicalize()?;
    if explicit {
        return Ok(start);
    }
    let mut current = start.clone();
    loop {
        if candidate(&current)? {
            return Ok(current);
        }
        if !current.pop() {
            return Ok(start);
        }
    }
}
pub fn discover(start: &Path, explicit: bool, checks: Checks) -> Result<DiscoveredProject> {
    let root = selected_root(start, explicit)?;
    if !candidate(&root)? {
        return Err(DiscoveryError::NotFound(root).into());
    }
    let directory = Directory::open(&root)?;
    let deploy = directory
        .directory("deploy")
        .map_err(|_| DiscoveryError::Unsafe(root.clone()))?;
    if !deploy.present(".project-id")? || !deploy.present("project.toml")? {
        return Err(DiscoveryError::Partial(root).into());
    }
    let identity = deploy
        .read(".project-id", IDENTITY_FILE_LEN as u64)
        .map_err(|_| DiscoveryError::InvalidIdentity(root.clone()))?
        .0;
    let project_id = parse_identity_file(&identity)
        .map_err(|_| DiscoveryError::InvalidIdentity(root.clone()))?;
    let document = deploy
        .read("project.toml", MANIFEST_MAX_BYTES as u64)
        .map_err(|_| DiscoveryError::Unsafe(root.clone()))?
        .0;
    let project =
        Authoring::parse(&document, checks).map_err(|error| DiscoveryError::InvalidManifest {
            path: root.clone(),
            message: error.to_string(),
        })?;
    Ok(DiscoveredProject {
        root,
        project_id,
        name: project.manifest().sections().name().to_string(),
    })
}

/// Explicit recovery scope reads only the authoritative identity, independently
/// of a missing or invalid authoring manifest. It never invents a Project UUID.
pub fn identity_at(root: &Path) -> Result<ProjectId> {
    let root = root.canonicalize()?;
    let deploy = Directory::open(&root)?
        .directory("deploy")
        .map_err(|_| DiscoveryError::Unsafe(root.clone()))?;
    let bytes = deploy
        .read(".project-id", IDENTITY_FILE_LEN as u64)
        .map_err(|_| DiscoveryError::InvalidIdentity(root.clone()))?
        .0;
    parse_identity_file(&bytes).map_err(|_| DiscoveryError::InvalidIdentity(root).into())
}
