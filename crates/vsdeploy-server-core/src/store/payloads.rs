//! Payload files addressed by their SHA-256 (source archives; configuration
//! files per Installation) and the private workspaces of operations under
//! `tmp/`. A payload is complete and durable under its name before any
//! transaction references it: written, fsynced, renamed and the directory
//! fsynced (docs/contracts/store.md, "Durability"). Content put before a
//! command arrives through [`super::content`].
use super::{StoreError, StoreRoot, files};
use std::{collections::BTreeMap, fs::File, io::Write, path::PathBuf};
use vsdeploy_domain::{
    ConfigName, Digest, InstallationId, OperationId, RelativePath,
    config_set::{CONFIG_SET_MAX_BYTES, ConfigSet},
};

impl StoreRoot {
    /// The private workspace of an operation: `tmp/OPERATION_ID`.
    pub(crate) fn workspace(&self, operation: OperationId) -> PathBuf {
        self.tmp().join(operation.to_string())
    }
    pub(crate) fn source(&self, digest: Digest) -> PathBuf {
        self.sources().join(digest.to_string())
    }
}

/// Create the workspace of an operation (mode 0700) if it does not exist.
pub(crate) fn create_workspace(
    root: &StoreRoot,
    operation: OperationId,
) -> Result<PathBuf, StoreError> {
    let path = root.workspace(operation);
    if !path.exists() {
        files::create_private_dir(&path)?;
    }
    Ok(path)
}

/// The operations that have a workspace.
pub(crate) fn workspaces(root: &StoreRoot) -> Result<Vec<OperationId>, StoreError> {
    let tmp = root.tmp();
    let entries = std::fs::read_dir(&tmp).map_err(files::io("cannot read", &tmp))?;
    let mut found = Vec::new();
    for entry in entries {
        let name = entry.map_err(files::io("cannot read", &tmp))?.file_name();
        found.extend(
            name.to_str()
                .and_then(|name| name.parse::<OperationId>().ok()),
        );
    }
    Ok(found)
}

/// Remove the workspace of an operation and everything in it.
pub(crate) fn remove_workspace(root: &StoreRoot, operation: OperationId) -> Result<(), StoreError> {
    files::remove_dir(&root.workspace(operation))
}

impl StoreRoot {
    /// The configuration payloads of one Installation.
    pub(crate) fn installation_configs(&self, installation: InstallationId) -> PathBuf {
        self.configs().join(installation.to_string())
    }
    pub(crate) fn config(&self, installation: InstallationId, digest: Digest) -> PathBuf {
        self.installation_configs(installation)
            .join(digest.to_string())
    }
}

/// Store each file of a configuration set under its digest in the
/// Installation's directory (mode 0600) before the transaction that
/// references them: written in the operation's workspace, fsynced, renamed,
/// and the directory fsynced.
pub(crate) fn store_configs(
    root: &StoreRoot,
    operation: OperationId,
    installation: InstallationId,
    set: &ConfigSet,
) -> Result<(), StoreError> {
    let directory = root.installation_configs(installation);
    if !directory.exists() {
        files::create_private_dir(&directory)?;
        files::sync_dir(&root.configs())?;
    }
    let workspace = create_workspace(root, operation)?;
    for bytes in set.files().values() {
        let digest = Digest::of(bytes);
        let target = root.config(installation, digest);
        if target.exists() {
            continue;
        }
        let part = workspace.join(format!("config-{digest}"));
        let mut file = files::create_private_file(&part)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(files::io("cannot write", &part))?;
        drop(file);
        std::fs::rename(&part, &target).map_err(files::io("cannot rename to", &target))?;
    }
    files::sync_dir(&directory)
}

/// Read the configuration of a Revision; each file must still carry its
/// digest.
pub(crate) fn load_configs(
    root: &StoreRoot,
    installation: InstallationId,
    config: &BTreeMap<ConfigName, Digest>,
) -> Result<ConfigSet, StoreError> {
    let mut files = BTreeMap::new();
    for (name, digest) in config {
        files.insert(name.clone(), read_config(root, installation, *digest)?);
    }
    ConfigSet::new(files).map_err(|error| StoreError::Record {
        record: "configuration payload",
        reason: error.to_string(),
    })
}

/// Read one configuration payload, which must still carry its digest.
pub(crate) fn read_config(
    root: &StoreRoot,
    installation: InstallationId,
    digest: Digest,
) -> Result<Vec<u8>, StoreError> {
    let path = root.config(installation, digest);
    let bytes = std::fs::read(&path).map_err(files::io("cannot read", &path))?;
    if Digest::of(&bytes) != digest {
        return Err(StoreError::Record {
            record: "configuration payload",
            reason: format!("{} does not match its digest", path.display()),
        });
    }
    Ok(bytes)
}

/// Remove the configuration payloads of an Installation that no digest in
/// `keep` names; files that are not digests are not payloads and stay.
/// Answers how many went.
pub(crate) fn retain_configs(
    root: &StoreRoot,
    installation: InstallationId,
    keep: &std::collections::BTreeSet<Digest>,
) -> Result<usize, StoreError> {
    let directory = root.installation_configs(installation);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(files::io("cannot read", &directory)(error)),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry.map_err(files::io("cannot read", &directory))?;
        let stale = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<Digest>().ok())
            .is_some_and(|digest| !keep.contains(&digest));
        if stale {
            let path = entry.path();
            std::fs::remove_file(&path).map_err(files::io("cannot remove", &path))?;
            removed += 1;
        }
    }
    if removed > 0 {
        files::sync_dir(&directory)?;
    }
    Ok(removed)
}

/// Remove every configuration payload of an Installation and the sets put for
/// it that no push took; already absent counts as done (invariant 7). The
/// Installation is `Deleting`, so no further set is stored
/// ([`super::content::IncomingWriter::store`]).
pub(crate) fn remove_configs(
    root: &StoreRoot,
    installation: InstallationId,
) -> Result<(), StoreError> {
    for (directory, parent) in [
        (root.installation_configs(installation), root.configs()),
        (root.installation_sets(installation), root.sets()),
    ] {
        files::remove_dir(&directory)?;
        files::sync_dir(&parent)?;
    }
    Ok(())
}

/// Open a stored source archive for reading.
pub(crate) fn open_source(root: &StoreRoot, digest: Digest) -> Result<File, StoreError> {
    let path = root.source(digest);
    File::open(&path).map_err(files::io("cannot open", &path))
}

/// Read the members `paths` of a stored source archive (verified when it was
/// published); each is bounded by the size of a configuration set.
pub(crate) fn read_source_members(
    root: &StoreRoot,
    digest: Digest,
    paths: &std::collections::BTreeSet<RelativePath>,
) -> Result<BTreeMap<RelativePath, Vec<u8>>, StoreError> {
    use std::io::Read;
    let path = root.source(digest);
    let archive = open_source(root, digest)?;
    let io = |error| files::io("cannot read", &path)(error);
    let mut found = BTreeMap::new();
    for entry in tar::Archive::new(archive).entries().map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let Some(member) = paths.iter().find(|wanted| wanted.as_str() == name) else {
            continue;
        };
        let mut bytes = Vec::new();
        entry
            .take(CONFIG_SET_MAX_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(io)?;
        found.insert(member.clone(), bytes);
    }
    Ok(found)
}
