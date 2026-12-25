//! File-system steps of the Store: private directories and files, fsync of
//! directory entries, and the permission check of a Store root.
use super::StoreError;
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub(super) const PRIVATE_DIR: u32 = 0o700;
pub(super) const PRIVATE_FILE: u32 = 0o600;
pub(super) const READ_ONLY_FILE: u32 = 0o400;

pub(super) fn io(
    context: impl std::fmt::Display,
    path: &Path,
) -> impl FnOnce(std::io::Error) -> StoreError {
    let context = format!("{context} {}", path.display());
    move |source| StoreError::Io { context, source }
}

/// Create one directory with mode 0700, whatever the umask.
pub(super) fn create_private_dir(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .mode(PRIVATE_DIR)
        .create(path)
        .map_err(io("cannot create", path))?;
    set_mode(path, PRIVATE_DIR)
}

/// Create missing ancestors and the directory itself; created ones get 0700.
pub(super) fn create_private_dirs(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .mode(PRIVATE_DIR)
        .recursive(true)
        .create(path)
        .map_err(io("cannot create", path))
}

/// Create a new file with mode 0600; refuses an existing one.
pub(super) fn create_private_file(path: &Path) -> Result<File, StoreError> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE)
        .open(path)
        .map_err(io("cannot create", path))?;
    file.set_permissions(Permissions::from_mode(PRIVATE_FILE))
        .map_err(io("cannot set the mode of", path))?;
    Ok(file)
}

pub(super) fn set_mode(path: &Path, mode: u32) -> Result<(), StoreError> {
    fs::set_permissions(path, Permissions::from_mode(mode))
        .map_err(io("cannot set the mode of", path))
}

/// Remove a directory and everything in it; already absent counts as done.
pub(super) fn remove_dir(path: &Path) -> Result<(), StoreError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io("cannot remove", path)(error)),
    }
}

/// Make the entries of a directory (creations, renames) durable.
pub(super) fn sync_dir(path: &Path) -> Result<(), StoreError> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(io("cannot sync", path))
}

/// Rename without replacing an existing target (Linux `RENAME_NOREPLACE`).
pub(super) fn rename_new(from: &Path, to: &Path) -> Result<(), std::io::Error> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        from,
        rustix::fs::CWD,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(std::io::Error::from)
}

/// A Store directory must be a directory of this account with mode 0700:
/// configuration payloads hold secrets (docs/contracts/store.md).
pub(super) fn check_private_dir(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path).map_err(io("cannot read", path))?;
    let unsafe_dir = |reason| StoreError::Unsafe {
        path: path.to_path_buf(),
        reason,
    };
    if !metadata.is_dir() {
        return Err(unsafe_dir("not a directory"));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(unsafe_dir("owned by another account"));
    }
    if metadata.mode() & 0o7777 != PRIVATE_DIR {
        return Err(unsafe_dir("mode must be 0700"));
    }
    Ok(())
}
