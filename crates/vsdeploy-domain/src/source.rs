//! The source archive contract between client and server: its limits and the
//! inventory file `vsdeploy-manifest.json` (schema 3) that describes every
//! member. The client builds it; the server intake decodes and re-checks it.
use crate::{
    id::ProjectId,
    release::{GitCommit, SourceProvenance},
    value::{Digest, RelativePath},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound of an archive and of all its member bytes.
pub const ARCHIVE_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// Upper bound of the number of members, the inventory not counted.
pub const MEMBERS_MAX: usize = 9999;
/// Upper bound of the encoded inventory.
pub const INVENTORY_MAX_BYTES: usize = 1024 * 1024;
/// Archive path of the inventory; no source file may use it.
pub const INVENTORY_PATH: &str = "vsdeploy-manifest.json";
const SCHEMA: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InventoryError {
    #[error("the source archive exceeds its limits")]
    Limits,
    #[error("{0} is reserved for the source inventory")]
    ReservedPath(String),
    #[error("generated path {0} is not an archive member")]
    UnknownGenerated(String),
    #[error("invalid source inventory: {0}")]
    Format(String),
}

/// The only file modes an archive member can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileMode {
    Regular,
    Executable,
}
impl FileMode {
    pub fn bits(self) -> u32 {
        match self {
            Self::Regular => 0o644,
            Self::Executable => 0o755,
        }
    }
    /// Executable if any execute bit is set.
    pub fn from_bits(bits: u32) -> Self {
        if bits & 0o111 == 0 {
            Self::Regular
        } else {
            Self::Executable
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InventoryEntry {
    mode: FileMode,
    size: u64,
    digest: Digest,
}
impl InventoryEntry {
    pub fn of(mode: FileMode, content: &[u8]) -> Self {
        Self {
            mode,
            size: content.len() as u64,
            digest: Digest::of(content),
        }
    }
    pub fn mode(&self) -> FileMode {
        self.mode
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

/// Every member of a source archive with its mode, size and digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceInventory {
    project_id: ProjectId,
    source: SourceProvenance,
    generated: BTreeSet<RelativePath>,
    files: BTreeMap<RelativePath, InventoryEntry>,
}
impl SourceInventory {
    /// `generated` names the members produced by the preparation step.
    pub fn new(
        project_id: ProjectId,
        source: SourceProvenance,
        files: BTreeMap<RelativePath, InventoryEntry>,
        generated: BTreeSet<RelativePath>,
    ) -> Result<Self, InventoryError> {
        let total = files
            .values()
            .try_fold(0_u64, |sum, e| sum.checked_add(e.size));
        if files.len() > MEMBERS_MAX || total.is_none_or(|total| total > ARCHIVE_MAX_BYTES) {
            return Err(InventoryError::Limits);
        }
        if let Some(path) = files.keys().find(|path| path.as_str() == INVENTORY_PATH) {
            return Err(InventoryError::ReservedPath(path.to_string()));
        }
        if let Some(path) = generated.iter().find(|path| !files.contains_key(*path)) {
            return Err(InventoryError::UnknownGenerated(path.to_string()));
        }
        Ok(Self {
            project_id,
            source,
            generated,
            files,
        })
    }
    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }
    pub fn source(&self) -> &SourceProvenance {
        &self.source
    }
    pub fn generated(&self) -> &BTreeSet<RelativePath> {
        &self.generated
    }
    pub fn files(&self) -> &BTreeMap<RelativePath, InventoryEntry> {
        &self.files
    }

    pub fn encode(&self) -> Result<Vec<u8>, InventoryError> {
        let document = Document::from(self);
        let bytes = serde_json::to_vec(&document)
            .map_err(|error| InventoryError::Format(error.to_string()))?;
        if bytes.len() > INVENTORY_MAX_BYTES {
            return Err(InventoryError::Limits);
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, InventoryError> {
        if bytes.len() > INVENTORY_MAX_BYTES {
            return Err(InventoryError::Limits);
        }
        let document: Document = serde_json::from_slice(bytes)
            .map_err(|error| InventoryError::Format(error.to_string()))?;
        document.try_into()
    }
}

/// The JSON shape of the inventory.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: u32,
    project_id: ProjectId,
    source: SourceDocument,
    generated: BTreeSet<RelativePath>,
    files: BTreeMap<RelativePath, EntryDocument>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case", tag = "kind")]
enum SourceDocument {
    Directory,
    Git { revision: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryDocument {
    mode: u32,
    size: u64,
    sha256: String,
}

impl From<&SourceInventory> for Document {
    fn from(inventory: &SourceInventory) -> Self {
        let source = match &inventory.source {
            SourceProvenance::Directory => SourceDocument::Directory,
            SourceProvenance::Git { commit } => SourceDocument::Git {
                revision: commit.to_string(),
            },
        };
        let files = inventory
            .files
            .iter()
            .map(|(path, entry)| {
                let document = EntryDocument {
                    mode: entry.mode.bits(),
                    size: entry.size,
                    sha256: entry.digest.to_string(),
                };
                (path.clone(), document)
            })
            .collect();
        Self {
            schema: SCHEMA,
            project_id: inventory.project_id,
            source,
            generated: inventory.generated.clone(),
            files,
        }
    }
}

impl TryFrom<Document> for SourceInventory {
    type Error = InventoryError;
    fn try_from(document: Document) -> Result<Self, InventoryError> {
        let format = |reason: &str| InventoryError::Format(reason.to_owned());
        if document.schema != SCHEMA {
            return Err(format("schema 3 required"));
        }
        let source = match document.source {
            SourceDocument::Directory => SourceProvenance::Directory,
            SourceDocument::Git { revision } => SourceProvenance::Git {
                commit: GitCommit::new(&revision).map_err(|_| format("invalid Git revision"))?,
            },
        };
        let mut files = BTreeMap::new();
        for (path, entry) in document.files {
            let mode = match entry.mode {
                0o644 => FileMode::Regular,
                0o755 => FileMode::Executable,
                _ => return Err(format("file mode must be 644 or 755")),
            };
            let digest = entry
                .sha256
                .parse()
                .map_err(|_| format("invalid SHA-256"))?;
            files.insert(
                path,
                InventoryEntry {
                    mode,
                    size: entry.size,
                    digest,
                },
            );
        }
        Self::new(document.project_id, source, files, document.generated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> RelativePath {
        RelativePath::new(value).unwrap()
    }

    fn inventory() -> SourceInventory {
        let files = [
            (
                path("app.py"),
                InventoryEntry::of(FileMode::Regular, b"print()"),
            ),
            (
                path("run.sh"),
                InventoryEntry::of(FileMode::Executable, b"#!/bin/sh"),
            ),
        ];
        let commit = GitCommit::new(&"a".repeat(40)).unwrap();
        SourceInventory::new(
            ProjectId::generate(),
            SourceProvenance::Git { commit },
            files.into(),
            [path("run.sh")].into(),
        )
        .unwrap()
    }

    #[test]
    fn the_inventory_round_trips_through_its_json_form() {
        let inventory = inventory();
        let bytes = inventory.encode().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(
            text.contains(r#""source":{"kind":"git","revision":"aaaa"#),
            "{text}"
        );
        assert!(text.contains(r#""mode":493"#), "{text}");
        assert_eq!(SourceInventory::decode(&bytes).unwrap(), inventory);
    }

    #[test]
    fn decoding_refuses_unknown_fields_modes_and_paths() {
        let text = String::from_utf8(inventory().encode().unwrap()).unwrap();
        for (old, new) in [
            (r#""schema":3"#, r#""schema":2"#),
            (r#""schema":3"#, r#""schema":3,"extra":1"#),
            (r#""mode":493"#, r#""mode":511"#),
            (r#""app.py""#, r#""../app.py""#),
            (r#""kind":"git""#, r#""kind":"svn""#),
        ] {
            assert!(text.contains(old), "{old}");
            let changed = text.replacen(old, new, 1);
            assert!(
                SourceInventory::decode(changed.as_bytes()).is_err(),
                "{new}"
            );
        }
    }

    #[test]
    fn limits_reserved_path_and_generated_members_are_checked() {
        let entry = InventoryEntry::of(FileMode::Regular, b"x");
        let new = |files: Vec<(RelativePath, InventoryEntry)>, generated: Vec<RelativePath>| {
            let files = files.into_iter().collect();
            let generated = generated.into_iter().collect();
            SourceInventory::new(
                ProjectId::generate(),
                SourceProvenance::Directory,
                files,
                generated,
            )
        };
        assert_eq!(
            new(vec![(path(INVENTORY_PATH), entry)], vec![]).unwrap_err(),
            InventoryError::ReservedPath(INVENTORY_PATH.into())
        );
        assert_eq!(
            new(vec![(path("a"), entry)], vec![path("b")]).unwrap_err(),
            InventoryError::UnknownGenerated("b".into())
        );
        let huge = InventoryEntry {
            size: ARCHIVE_MAX_BYTES + 1,
            ..entry
        };
        assert_eq!(
            new(vec![(path("a"), huge)], vec![]).unwrap_err(),
            InventoryError::Limits
        );
        let many = (0..=MEMBERS_MAX)
            .map(|i| (path(&format!("f{i}")), entry))
            .collect();
        assert_eq!(new(many, vec![]).unwrap_err(), InventoryError::Limits);
        assert_eq!(FileMode::from_bits(0o700), FileMode::Executable);
        assert_eq!(FileMode::from_bits(0o600), FileMode::Regular);
    }
}
