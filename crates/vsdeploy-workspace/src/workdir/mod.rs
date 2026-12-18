//! A Project's working copy as local state sees it: the directory a front
//! end found the Project in, and the private `.vsd/` in it, which holds the
//! configuration copies of its Installations ([`copy`]) and the journal of
//! the contexts its commands ran with ([`context`]). `.vsd/` is never
//! committed: it is kept out of Git before anything is written there.
pub mod context;
pub mod copy;
mod git;
pub(crate) mod settings_file;

use crate::target::Target;
use std::{
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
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
        Ok(context::Journal::at(&self.private()?, self.project))
    }
}

/// Create `directory` and its parents, each private to the user, and make
/// each new entry durable in its parent, so a file written into it later
/// does not lose its directory to a crash.
fn create_private_dir(directory: &Path) -> std::io::Result<()> {
    let missing: Vec<&Path> = directory
        .ancestors()
        .take_while(|ancestor| !ancestor.as_os_str().is_empty() && !ancestor.exists())
        .collect();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    for created in missing.iter().rev() {
        if let Some(parent) = created.parent() {
            sync_directory(parent)?;
        }
        if created.file_name() == Some(std::ffi::OsStr::new(".vsd")) {
            ignore_contents(created)?;
        }
    }
    Ok(())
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
    create_private(&path, IGNORE_EVERYTHING).map(|_| ())
}

/// Make the entries of `directory` (a file removed or added) durable.
fn sync_directory(directory: &Path) -> std::io::Result<()> {
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    std::fs::File::open(directory)?.sync_all()
}

/// Create `path` with `bytes`, private to the user and durable, unless
/// something is there already: then nothing is written and the answer is
/// `false`. Atomic against another program creating the file meanwhile.
fn create_private(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let directory = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => {}
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error.error),
    }
    sync_directory(directory)?;
    Ok(true)
}

/// Replace `path` atomically with a file only the user can read, holding
/// `bytes`, and make the replacement durable.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    #[cfg(test)]
    faults::after_rename(path)?;
    sync_directory(directory)
}

/// I/O failures a unit test injects at the write that fails.
#[cfg(test)]
pub(crate) mod faults {
    use std::{
        cell::RefCell,
        path::{Path, PathBuf},
    };

    thread_local! {
        static AFTER_RENAME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// The next write of `path` in this thread fails once its new file
    /// replaced the old one, where syncing the directory would fail.
    pub(crate) fn fail_after_rename(path: &Path) {
        AFTER_RENAME.with(|armed| *armed.borrow_mut() = Some(path.to_path_buf()));
    }

    pub(super) fn after_rename(path: &Path) -> std::io::Result<()> {
        let fire = AFTER_RENAME.with(|armed| {
            let mut armed = armed.borrow_mut();
            let fire = armed.as_deref() == Some(path);
            if fire {
                *armed = None;
            }
            fire
        });
        if fire {
            return Err(std::io::Error::other(
                "injected: the directory could not be synced",
            ));
        }
        Ok(())
    }
}

/// At most `limit` bytes of a file; a larger one is an error.
fn bounded_read(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!("larger than {limit} bytes")));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
