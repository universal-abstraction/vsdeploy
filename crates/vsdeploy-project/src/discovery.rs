//! Nearest identity/manifest candidates are independent of Git and readiness.
use super::{
    description::{Authoring, Checks},
    filesystem::Directory,
};
use crate::{ProjectError, ProjectId, Result};
use rustix::fs::FileType;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    str::FromStr,
};
use toml::de::DeTable;
use vsdeploy_domain::{
    ConfigName, LogicalName,
    config_set::CONFIG_SET_MAX_BYTES,
    manifest::{
        IDENTITY_FILE_LEN, IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH, parse_identity_file,
    },
};

/// The directory of the identity and the manifest, and their names in it.
const DEPLOY: &str = "deploy";
const IDENTITY: &str = ".project-id";
const MANIFEST: &str = "project.toml";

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
/// A Project's root and identity, whatever its manifest says.
#[derive(Clone, Debug)]
pub struct LocatedProject {
    pub root: PathBuf,
    pub project_id: ProjectId,
    /// The name of the manifest, if there is one that can be read so far.
    pub name: Option<String>,
    /// The services and the configs the manifest declares, as far as it can
    /// be read.
    pub services: Vec<LogicalName>,
    pub configs: Vec<ConfigName>,
}
/// Whether `root` holds an identity or a manifest. Only the right to pass
/// through the directories is needed, so a parent nobody may list, such as
/// `/home`, does not end the search.
fn candidate(root: &Path) -> Result<bool> {
    let directory = Directory::pass_through(root)?;
    let Some(deploy) = directory.entry(DEPLOY)? else {
        return Ok(false);
    };
    if deploy.kind == FileType::Symlink {
        return Err(DiscoveryError::Unsafe(root.to_path_buf()).into());
    }
    // A program or a file may be called `deploy`, too.
    if deploy.kind != FileType::Directory {
        return Ok(false);
    }
    let present = |path| directory.present(path);
    match present(IDENTITY_PATH).and_then(|found| Ok(found || present(MANIFEST_PATH)?)) {
        // Another user's private directory, such as the home of an account
        // called `deploy`, is no Project of this one.
        Err(ProjectError::File { error, .. })
            if error.kind() == std::io::ErrorKind::PermissionDenied
                && deploy.owner != rustix::process::geteuid().as_raw() =>
        {
            Ok(false)
        }
        found => found,
    }
}
pub fn selected_root(start: &Path, explicit: bool) -> Result<PathBuf> {
    let start = start.canonicalize().map_err(|error| ProjectError::File {
        path: start.to_path_buf(),
        error,
    })?;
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
/// The root of the Project at or above `start`, and its open `deploy/`.
fn find(start: &Path, explicit: bool) -> Result<(PathBuf, Directory)> {
    let root = selected_root(start, explicit)?;
    if !candidate(&root)? {
        return Err(DiscoveryError::NotFound(root).into());
    }
    let deploy = Directory::open(&root)?.directory(DEPLOY)?;
    if !deploy.present(IDENTITY)? {
        return Err(DiscoveryError::Partial(root).into());
    }
    Ok((root, deploy))
}
fn identity(root: &Path, deploy: &Directory) -> Result<ProjectId> {
    let invalid = || DiscoveryError::InvalidIdentity(root.to_path_buf());
    let bytes = match deploy.read(IDENTITY, IDENTITY_FILE_LEN as u64) {
        Ok((bytes, _)) => bytes,
        Err(ProjectError::Directory(_)) => return Err(invalid().into()),
        Err(error) => return Err(error),
    };
    parse_identity_file(&bytes).map_err(|_| invalid().into())
}
/// The Project at or above `start` by its identity alone, for a command that
/// needs nothing of the manifest: a missing or broken one does not matter.
pub fn locate(start: &Path) -> Result<LocatedProject> {
    let (root, deploy) = find(start, false)?;
    let project_id = identity(&root, &deploy)?;
    let manifest = deploy.read(MANIFEST, MANIFEST_MAX_BYTES as u64);
    let manifest = manifest.map_or_else(|_| Vec::new(), |(bytes, _)| bytes);
    // What can be read of a file that is being edited is enough.
    let text = std::str::from_utf8(&manifest).unwrap_or_default();
    let (document, _) = DeTable::parse_recoverable(text);
    let document = document.get_ref();
    Ok(LocatedProject {
        root,
        project_id,
        name: project_name(document),
        services: declared(document, "services"),
        configs: declared(document, "configs"),
    })
}
/// `project.name` of a manifest that may be wrong everywhere else.
fn project_name(document: &DeTable<'_>) -> Option<String> {
    let project = document.get("project")?.get_ref();
    let name = project.get("name")?.get_ref().as_str()?;
    Some(name.to_owned())
}
/// The names in a table of such a manifest, but for the invalid ones.
fn declared<Name: FromStr>(document: &DeTable<'_>, table: &str) -> Vec<Name> {
    let table = document.get(table).and_then(|it| it.get_ref().as_table());
    let names = table.into_iter().flat_map(DeTable::keys);
    names
        .filter_map(|name| name.get_ref().parse().ok())
        .collect()
}
/// The example of every config the manifest at `root` declares, as the files
/// are in the directory now; one that `[prepare]` still has to make is left
/// out.
pub fn examples(root: &Path, checks: Checks) -> Result<BTreeMap<ConfigName, Vec<u8>>> {
    let directory = Directory::open(root)?;
    let (document, _) = directory.read(MANIFEST_PATH, MANIFEST_MAX_BYTES as u64)?;
    let project = Authoring::parse(&document, checks)?;
    let mut examples = BTreeMap::new();
    for (name, config) in project.manifest().sections().configs() {
        match directory.read(config.example().as_str(), CONFIG_SET_MAX_BYTES) {
            Ok((bytes, _)) => {
                examples.insert(name.clone(), bytes);
            }
            Err(ProjectError::File { error, .. })
                if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(examples)
}
pub fn discover(start: &Path, explicit: bool, checks: Checks) -> Result<DiscoveredProject> {
    let (root, deploy) = find(start, explicit)?;
    if !deploy.present(MANIFEST)? {
        return Err(DiscoveryError::Partial(root).into());
    }
    let project_id = identity(&root, &deploy)?;
    let (document, _) = deploy.read(MANIFEST, MANIFEST_MAX_BYTES as u64)?;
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
