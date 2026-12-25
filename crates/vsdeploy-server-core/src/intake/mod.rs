//! Intake of a received source archive (D3: validated once, at the edge).
//! The archive's bytes were already checked against the announced size and
//! SHA-256 when they were stored; here every member is checked, extracted into
//! the operation's workspace and compared with the archive's own inventory,
//! and the Project identity, the manifest and the backend section are checked
//! before anything is built from them.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use vsdeploy_backend::{BackendError, Definitions};
use vsdeploy_domain::{
    RelativePath,
    manifest::{
        IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH, ManifestError, ProjectDefinition,
        ProjectManifest, parse_identity_file,
    },
    source::{
        FileMode, INVENTORY_MAX_BYTES, INVENTORY_PATH, InventoryEntry, InventoryError, MEMBERS_MAX,
        SourceInventory, file_or_directory,
    },
};

/// Why a received archive is refused; nothing was built from it.
#[derive(Debug, thiserror::Error)]
pub(crate) enum IntakeError {
    #[error("invalid source archive: {0}")]
    Archive(String),
    #[error(transparent)]
    Inventory(#[from] InventoryError),
    #[error("the source archive does not match its inventory: {0}")]
    Mismatch(String),
    #[error("{MANIFEST_PATH}: {0}")]
    Manifest(#[from] ManifestError),
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error("cannot extract the source archive: {0}")]
    Io(#[from] std::io::Error),
}

/// A verified, extracted source snapshot.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) inventory: SourceInventory,
    pub(crate) definition: ProjectDefinition,
    /// The extracted files; the backend only reads them.
    pub(crate) directory: PathBuf,
}

/// Extract `archive` into `directory` (which must not exist) and verify it.
pub(crate) fn receive(
    archive: File,
    directory: &Path,
    definitions: &dyn Definitions,
) -> Result<Snapshot, IntakeError> {
    DirBuilder::new().mode(0o700).create(directory)?;
    let (members, inventory) = extract(archive, directory)?;
    let inventory = SourceInventory::decode(
        &inventory.ok_or_else(|| IntakeError::Archive(format!("{INVENTORY_PATH} is missing")))?,
    )?;
    compare(&members, &inventory)?;
    let files = read_files(directory, &inventory)?;
    let definition = check_project(&files, &inventory)?;
    let view = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    definitions.check(&definition, &view)?;
    Ok(Snapshot {
        inventory,
        definition,
        directory: directory.to_path_buf(),
    })
}

type Members = BTreeMap<RelativePath, InventoryEntry>;

/// Write every regular member under `directory`; return what was written and
/// the inventory bytes. Anything but a regular file is refused.
fn extract(archive: File, directory: &Path) -> Result<(Members, Option<Vec<u8>>), IntakeError> {
    let mut members = Members::new();
    let mut inventory = None;
    let mut archive = tar::Archive::new(archive);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if members.len() + usize::from(inventory.is_some()) > MEMBERS_MAX {
            return Err(InventoryError::TooMany.into());
        }
        let header = entry.header();
        if !matches!(header.entry_type(), tar::EntryType::Regular) {
            return Err(IntakeError::Archive(format!(
                "member {} is not a regular file",
                String::from_utf8_lossy(&entry.path_bytes())
            )));
        }
        let mode = FileMode::from_bits(header.mode()?);
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| IntakeError::Archive("a member path is not UTF-8".to_owned()))?;
        if name == INVENTORY_PATH {
            if inventory.is_some() {
                return Err(IntakeError::Archive(format!(
                    "{INVENTORY_PATH} appears twice"
                )));
            }
            // One byte more than allowed, so the decoder refuses it.
            let limit = INVENTORY_MAX_BYTES as u64 + 1;
            let mut bytes = Vec::new();
            (&mut entry).take(limit).read_to_end(&mut bytes)?;
            inventory = Some(bytes);
            continue;
        }
        let path = RelativePath::new(name.as_str())
            .map_err(|error| IntakeError::Archive(format!("member {name}: {error}")))?;
        if members.contains_key(&path) {
            return Err(IntakeError::Archive(format!("member {path} appears twice")));
        }
        file_or_directory(&members, &path)?;
        let written = write_member(&mut entry, directory, &path, mode)?;
        members.insert(path, written);
    }
    Ok((members, inventory))
}

/// Create one member as a new file (never through an existing path) and
/// return its mode, size and digest.
fn write_member(
    content: &mut impl Read,
    directory: &Path,
    path: &RelativePath,
    mode: FileMode,
) -> Result<InventoryEntry, IntakeError> {
    let target = directory.join(path.as_str());
    for (end, _) in path.as_str().match_indices('/') {
        create_directory(&directory.join(&path.as_str()[..end]))?;
    }
    let mut bytes = Vec::new();
    content.read_to_end(&mut bytes)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .mode(mode.bits())
        .open(&target)?;
    file.write_all(&bytes)?;
    fs::set_permissions(&target, Permissions::from_mode(mode.bits()))?;
    Ok(InventoryEntry::of(mode, &bytes))
}

/// Create a directory of the sources unless it is there. A `COPY` takes its
/// mode into the image, so the server's umask must not change it.
fn create_directory(path: &Path) -> std::io::Result<()> {
    match DirBuilder::new().mode(0o755).create(path) {
        Ok(()) => fs::set_permissions(path, Permissions::from_mode(0o755)),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// The members must be exactly the inventory's files, with its modes, sizes
/// and digests.
fn compare(members: &Members, inventory: &SourceInventory) -> Result<(), IntakeError> {
    let listed: BTreeSet<_> = inventory.files().keys().collect();
    let present: BTreeSet<_> = members.keys().collect();
    if let Some(path) = present.difference(&listed).next() {
        return Err(IntakeError::Mismatch(format!("{path} is not listed")));
    }
    if let Some(path) = listed.difference(&present).next() {
        return Err(IntakeError::Mismatch(format!("{path} is missing")));
    }
    for (path, member) in members {
        if inventory.files().get(path) != Some(member) {
            return Err(IntakeError::Mismatch(format!(
                "{path} differs in mode, size or SHA-256"
            )));
        }
    }
    Ok(())
}

fn read_files(
    directory: &Path,
    inventory: &SourceInventory,
) -> Result<BTreeMap<RelativePath, Vec<u8>>, IntakeError> {
    inventory
        .files()
        .keys()
        .map(|path| Ok((path.clone(), fs::read(directory.join(path.as_str()))?)))
        .collect()
}

/// The identity file names the inventory's Project, and the manifest is a
/// complete definition that can be published, with its required inputs.
fn check_project(
    files: &BTreeMap<RelativePath, Vec<u8>>,
    inventory: &SourceInventory,
) -> Result<ProjectDefinition, IntakeError> {
    let file = |path: &str| {
        files
            .iter()
            .find(|(name, _)| name.as_str() == path)
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(|| IntakeError::Mismatch(format!("{path} is missing")))
    };
    let identity = parse_identity_file(file(IDENTITY_PATH)?)
        .map_err(|error| IntakeError::Archive(format!("{IDENTITY_PATH}: {error}")))?;
    if identity != inventory.project_id() {
        return Err(IntakeError::Mismatch(format!(
            "{IDENTITY_PATH} names Project {identity}, the inventory {}",
            inventory.project_id()
        )));
    }
    let manifest = file(MANIFEST_PATH)?;
    if manifest.len() > MANIFEST_MAX_BYTES {
        return Err(IntakeError::Archive(format!(
            "{MANIFEST_PATH} is too large"
        )));
    }
    let definition = ProjectManifest::parse(manifest)?.into_definition()?;
    if let Some(path) = definition
        .sections()
        .required_inputs()
        .iter()
        .find(|path| !files.contains_key(*path))
    {
        return Err(IntakeError::Mismatch(format!(
            "required input {path} is missing"
        )));
    }
    let holds = |directory: &str| {
        let inside = |path: &RelativePath| {
            path.as_str()
                .strip_prefix(directory)
                .is_some_and(|rest| rest.starts_with('/'))
        };
        files.keys().any(inside)
    };
    if let Some(problem) = definition.refusals(&holds).into_iter().next() {
        return Err(problem.into_error().into());
    }
    Ok(definition)
}

#[cfg(test)]
mod tests;
