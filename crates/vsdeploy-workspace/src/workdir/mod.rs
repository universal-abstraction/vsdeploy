//! A Project's working copy as local state sees it: the directory a front
//! end found the Project in, and the private `.vsd/` in it, which holds the
//! configuration copies of its Installations ([`copy`]) and the journal of
//! the contexts its commands ran with ([`context`]). `.vsd/` is never
//! committed: it is kept out of Git before anything is written there.
pub mod context;
pub mod copy;
mod git;
pub(crate) mod settings_file;

use crate::{
    private_files::{self, Staging, create_dir},
    target::Target,
};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{InstallationId, InstallationName, ProjectId, ProjectName};

/// Why the private directory of a working copy cannot be used.
#[derive(Debug, thiserror::Error)]
#[error("{}: {reason}", path.display())]
pub struct PrivateError {
    pub path: PathBuf,
    pub reason: String,
    #[source]
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}
impl PrivateError {
    fn new(root: &Path, reason: impl Into<String>) -> Self {
        Self {
            path: root.join(".vsd"),
            reason: reason.into(),
            source: None,
        }
    }
    fn caused(
        root: &Path,
        reason: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            source: Some(Box::new(source)),
            ..Self::new(root, reason)
        }
    }
}

/// The working copy of one Project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkingCopy {
    root: PathBuf,
    project: ProjectId,
    name: ProjectName,
}
impl WorkingCopy {
    /// The working copy at `root` of the Project a front end found there
    /// (`vsdeploy-project`); `root` is absolute.
    pub fn new(root: PathBuf, project: ProjectId, name: ProjectName) -> Result<Self, PrivateError> {
        if !root.is_absolute() {
            return Err(PrivateError::new(
                &root,
                "the Project root must be absolute",
            ));
        }
        Ok(Self {
            root,
            project,
            name,
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn project(&self) -> ProjectId {
        self.project
    }
    pub fn name(&self) -> &ProjectName {
        &self.name
    }

    /// `.vsd/`, after it is kept out of Git; not created.
    fn private(&self) -> Result<PathBuf, PrivateError> {
        git::protect(&self.root)?;
        let directory = self.root.join(".vsd");
        if let Ok(info) = std::fs::symlink_metadata(&directory) {
            if !info.is_dir() {
                return Err(PrivateError::new(
                    &self.root,
                    ".vsd must be a real directory",
                ));
            }
            // What is under it (configuration copies with secrets, the
            // journal) is this user's alone: a `.vsd/` vsd did not create
            // that another account owns or may enter is refused, so no
            // group member can read or replace what a push sends.
            if info.uid() != rustix::process::getuid().as_raw() {
                return Err(PrivateError::new(
                    &self.root,
                    ".vsd belongs to another user",
                ));
            }
            if info.mode() & 0o077 != 0 {
                return Err(PrivateError::new(
                    &self.root,
                    ".vsd is open to other users; run `chmod 700 .vsd`",
                ));
            }
            ignore_contents(&directory).map_err(|source| {
                PrivateError::caused(&self.root, "cannot write .vsd/.gitignore", source)
            })?;
        }
        Ok(directory)
    }

    /// The configuration copy of an Installation on `target`.
    pub fn copy(
        &self,
        target: &Target,
        installation: InstallationId,
        name: &InstallationName,
    ) -> Result<copy::LocalCopy, PrivateError> {
        self.private()?;
        Ok(copy::LocalCopy::in_root(
            &self.root,
            target,
            installation,
            name,
        ))
    }

    /// The journal of the contexts this working copy's commands ran with.
    pub fn journal(&self) -> Result<context::Journal, PrivateError> {
        self.private()?;
        Ok(context::Journal::in_root(&self.root, self.project))
    }
}

/// The directory of `.vsd/` where files are written before they are put in
/// place: never inside a configuration copy, whose every file is a config.
fn staging(root: &Path) -> std::io::Result<Staging> {
    let private = root.join(".vsd");
    if create_dir(&private)? {
        ignore_contents(&private)?;
    }
    Staging::open(private.join("tmp"))
}

/// What `.vsd/.gitignore` holds: everything under `.vsd/`, itself included.
const IGNORE_EVERYTHING: &[u8] = b"# Private to this working copy: configuration copies and the context\n# journal. Never commit them.\n*\n";

/// Keep everything under the private directory out of Git with a
/// `.gitignore` of its own, also when the Project becomes a Git work tree
/// only after `.vsd/` was written: `info/exclude` is written only for a
/// work tree that exists. A `.gitignore` already there is left as it is.
fn ignore_contents(private: &Path) -> std::io::Result<()> {
    let path = private.join(".gitignore");
    if std::fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    private_files::create(private, &path, IGNORE_EVERYTHING).map(|_| ())
}

#[cfg(test)]
mod tests;
