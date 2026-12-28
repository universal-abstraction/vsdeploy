//! Source capture: one immutable snapshot of the selected Project files, from the
//! working directory or from one Git commit.
mod directory;
pub(crate) mod git;

use super::description::{Authoring, Checks};
use crate::{ProjectId, Result, error::source};
use std::{collections::BTreeMap, path::Path};
use vsdeploy_domain::{
    RelativePath,
    manifest::{IDENTITY_PATH, MANIFEST_PATH, RESERVED_MANIFEST_DIRECTORY, parse_identity_file},
    release::SourceProvenance,
    source::{ARCHIVE_MAX_BYTES, FileMode, InventoryError, MEMBERS_MAX},
};

#[derive(Clone, Debug, Default)]
pub struct SourceOptions {
    /// Capture this Git commit, tag or branch instead of the working directory.
    pub revision: Option<String>,
}

#[derive(Clone)]
pub(super) struct SourceFile {
    pub(super) bytes: Vec<u8>,
    pub(super) mode: FileMode,
}

pub(super) type Files = BTreeMap<RelativePath, SourceFile>;

pub(super) struct Capture {
    pub(super) project: Authoring,
    pub(super) project_id: ProjectId,
    pub(super) files: Files,
    pub(super) source: SourceProvenance,
    /// Links to directories that no pattern selects, though one could select
    /// what lies below: nothing there is captured.
    pub(super) linked_directories: Vec<String>,
    /// Paths next to captured files that no pattern selects or excludes.
    pub(super) passed_over: Vec<String>,
}

pub(crate) fn capture(root: &Path, options: &SourceOptions, checks: Checks) -> Result<Capture> {
    let root = root.canonicalize()?;
    match &options.revision {
        Some(revision) => git::capture(&root, revision, checks),
        None => directory::capture(&root, checks, || {}),
    }
}

/// The refusal of a Project that has the reserved manifest directory.
fn reserved() -> crate::ProjectError {
    source(format!(
        "{RESERVED_MANIFEST_DIRECTORY}/ is reserved for a manifest split over files, which \
         vsd does not read yet: only {MANIFEST_PATH} is read, so a service written there would \
         be published but not deployed; move its content into {MANIFEST_PATH} and remove the \
         directory"
    ))
}

/// The refusal of a directory that `include` names as if it were a file.
fn directory_named_as_file(path: &str) -> String {
    format!("{path} is a directory; to publish its files, write \"{path}/**\" in [sources].include")
}

/// Byte and member limits shared by all members of one archive.
#[derive(Default)]
pub(super) struct Budget {
    bytes: u64,
    members: usize,
}
impl Budget {
    /// The budget already used by `files`.
    pub(super) fn of(files: &Files) -> Result<Self> {
        let mut budget = Self::default();
        for (path, file) in files {
            budget.admit(path.as_str(), file.bytes.len() as u64)?;
        }
        Ok(budget)
    }
    /// Count `path` in, before its bytes are read.
    pub(super) fn admit(&mut self, path: &str, size: u64) -> Result<()> {
        self.bytes = self.bytes.saturating_add(size);
        self.members += 1;
        let error = if self.bytes > ARCHIVE_MAX_BYTES {
            InventoryError::TooLarge(self.bytes)
        } else if self.members > MEMBERS_MAX {
            InventoryError::TooMany
        } else {
            return Ok(());
        };
        Err(source(format!("with {path} ({size} bytes), {error}")))
    }
}

/// Identity and manifest read from a snapshot, before its members.
pub(super) struct Head {
    identity: Vec<u8>,
    document: Vec<u8>,
}
impl Head {
    pub(super) fn new(identity: Vec<u8>, document: Vec<u8>) -> Self {
        Self { identity, document }
    }
    pub(super) fn parse(&self, checks: Checks) -> Result<(ProjectId, Authoring)> {
        Ok((
            parse_identity_file(&self.identity)?,
            Authoring::parse(&self.document, checks)?,
        ))
    }
    /// The members must carry the same identity and manifest bytes.
    pub(super) fn verify(&self, files: &Files) -> Result<()> {
        for (path, bytes) in [
            (IDENTITY_PATH, &self.identity),
            (MANIFEST_PATH, &self.document),
        ] {
            match files.get(path) {
                None => {
                    return Err(source(format!(
                        "{path} is not among the selected sources; add \"deploy/**\" to \
                         [sources].include of {MANIFEST_PATH}"
                    )));
                }
                Some(file) if &file.bytes != bytes => {
                    return Err(source(format!(
                        "{path} changed while the sources were read; run the command again"
                    )));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}
