//! The lock on an operation's workspace: held by whoever handles the operation
//! right now (the session between acceptance and launch, then the worker).
//! An unfinished operation whose lock is free and whose worker the launcher
//! does not see is interrupted. `flock` is released by the kernel when the
//! holder dies, so a crash never leaves a stale lock.
use crate::store::{StoreError, StoreRoot, payloads};
use rustix::fs::{FlockOperation, flock};
use std::{fs::File, path::Path};
use vsdeploy_domain::OperationId;

/// An exclusive lock on `tmp/OPERATION_ID`; released when dropped.
#[derive(Debug)]
pub struct WorkspaceLock {
    _dir: File,
}
impl WorkspaceLock {
    /// Wait for the lock, creating the workspace if needed.
    pub fn acquire(root: &StoreRoot, operation: OperationId) -> Result<Self, StoreError> {
        Self::lock(root, operation, FlockOperation::LockExclusive).map(|lock| {
            lock.ok_or_else(|| StoreError::Io {
                context: format!("cannot lock the workspace of {operation}"),
                source: std::io::ErrorKind::WouldBlock.into(),
            })
        })?
    }

    /// Take the lock only if nobody holds it.
    pub fn try_acquire(
        root: &StoreRoot,
        operation: OperationId,
    ) -> Result<Option<Self>, StoreError> {
        Self::lock(root, operation, FlockOperation::NonBlockingLockExclusive)
    }

    fn lock(
        root: &StoreRoot,
        operation: OperationId,
        how: FlockOperation,
    ) -> Result<Option<Self>, StoreError> {
        loop {
            let path = payloads::create_workspace(root, operation)?;
            let io = |source: std::io::Error| StoreError::Io {
                context: format!("cannot lock {}", path.display()),
                source,
            };
            // A holder may remove the workspace between its creation and
            // this open: create it again.
            let dir = match File::open(&path) {
                Ok(dir) => dir,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io(error)),
            };
            match flock(&dir, how) {
                Ok(()) => {}
                Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
                Err(errno) => return Err(io(errno.into())),
            }
            // The holder we waited for may have removed the workspace: a lock
            // on a directory nobody can find again excludes nobody, so lock
            // the one at the path now.
            if is_at(&dir, &path).map_err(io)? {
                return Ok(Some(Self { _dir: dir }));
            }
        }
    }
}

/// Whether `path` still names the directory `dir` was opened from.
fn is_at(dir: &File, path: &Path) -> Result<bool, std::io::Error> {
    let held = rustix::fs::fstat(dir)?;
    match rustix::fs::stat(path) {
        Ok(now) => Ok(now.st_dev == held.st_dev && now.st_ino == held.st_ino),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(errno) => Err(errno.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::Fixture;

    #[test]
    fn a_removed_directory_is_not_the_one_at_its_path() {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("workspace");
        std::fs::create_dir(&path).unwrap();
        let opened = File::open(&path).unwrap();
        assert!(is_at(&opened, &path).unwrap());
        std::fs::remove_dir(&path).unwrap();
        assert!(!is_at(&opened, &path).unwrap());
        std::fs::create_dir(&path).unwrap();
        assert!(!is_at(&opened, &path).unwrap());
    }

    /// A waiter whose holder removes the workspace ends up holding the lock
    /// of the workspace at the path, whichever happened first.
    #[test]
    fn a_waiter_locks_the_workspace_that_exists_after_the_holder_removed_it() {
        let fixture = Fixture::new();
        let root = fixture.store.root().clone();
        let operation = OperationId::generate();
        let held = WorkspaceLock::acquire(&root, operation).unwrap();
        let waiter = {
            let root = root.clone();
            std::thread::spawn(move || WorkspaceLock::acquire(&root, operation).unwrap())
        };
        // Give the waiter time to block in flock; if it has not, it only
        // takes the other path to the same end.
        std::thread::sleep(std::time::Duration::from_millis(100));
        payloads::remove_workspace(&root, operation).unwrap();
        drop(held);
        let waiting = waiter.join().unwrap();
        assert!(
            WorkspaceLock::try_acquire(&root, operation)
                .unwrap()
                .is_none(),
            "the waiter holds the workspace that is at the path"
        );
        drop(waiting);
        assert!(
            WorkspaceLock::try_acquire(&root, operation)
                .unwrap()
                .is_some()
        );
    }
}
