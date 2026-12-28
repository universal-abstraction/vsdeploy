//! Files of this machine's state that only their user may read: the one way
//! the configuration copies, the context journal and the tickets are
//! created, replaced and locked. A file is written complete and durable
//! under another name first and then put in place, so a reader never sees
//! half of one. The unfinished file lies in a staging directory the caller
//! names, never among files a command reads by listing their directory.
use rustix::fs::FlockOperation;
use std::{
    fs,
    io::{ErrorKind, Read as _, Result, Write as _},
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

/// Create `directory` and its parents, each private to the user, and make
/// each new entry durable in its parent, so a file written into it later
/// does not lose its directory to a crash. Answers whether it was missing.
pub(crate) fn create_dir(directory: &Path) -> Result<bool> {
    let missing: Vec<&Path> = directory
        .ancestors()
        .take_while(|ancestor| !ancestor.as_os_str().is_empty() && !ancestor.exists())
        .collect();
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    for created in missing.iter().rev() {
        sync_directory(created.parent().unwrap_or(Path::new("")))?;
    }
    Ok(!missing.is_empty())
}

/// Make the entries of `directory` (a file removed or added) durable.
pub(crate) fn sync_directory(directory: &Path) -> Result<()> {
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    fs::File::open(directory)?.sync_all()
}

/// A complete, durable file with `bytes` in `staging`, not in place yet.
fn staged(staging: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(staging)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Create `path` with `bytes`, private to the user and durable, unless
/// something is there already: then nothing is written and the answer is
/// `false`. Atomic against another program creating the file meanwhile.
pub(crate) fn create(staging: &Path, path: &Path, bytes: &[u8]) -> Result<bool> {
    match staged(staging, bytes)?.persist_noclobber(path) {
        Ok(_) => {}
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error.error),
    }
    sync_directory(path.parent().unwrap_or(Path::new("")))?;
    Ok(true)
}

/// Replace `path` atomically with a file only the user can read, holding
/// `bytes`, and make the replacement durable.
pub(crate) fn replace(staging: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    staged(staging, bytes)?
        .persist(path)
        .map_err(|error| error.error)?;
    #[cfg(test)]
    faults::after_rename(path)?;
    sync_directory(path.parent().unwrap_or(Path::new("")))
}

/// Hold the lock file at `path` until the answer is dropped. State that is
/// replaced, not rewritten, needs a lock in a file of its own.
pub(crate) fn lock(path: &Path) -> Result<fs::File> {
    let lock = lock_file(path)?;
    rustix::fs::flock(&lock, FlockOperation::LockExclusive)?;
    Ok(lock)
}

/// [`lock`] for state that may be left as it is: an error when another
/// process, perhaps a stopped one, does not let go of it soon.
pub(crate) fn lock_soon(path: &Path) -> Result<fs::File> {
    const TRIES: u32 = 20;
    let lock = lock_file(path)?;
    for _ in 1..TRIES {
        match rustix::fs::flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Err(rustix::io::Errno::WOULDBLOCK) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            taken => {
                taken?;
                return Ok(lock);
            }
        }
    }
    Err(std::io::ErrorKind::WouldBlock.into())
}

fn lock_file(path: &Path) -> Result<fs::File> {
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
}

/// At most `limit` bytes of a file; a larger one is an error.
pub(crate) fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!("larger than {limit} bytes")));
    }
    Ok(bytes)
}

/// A directory for unfinished files, in use until this is dropped. What a
/// killed command left in it, possibly secrets, is removed by the next one
/// that finds nobody else using it.
#[derive(Debug)]
pub(crate) struct Staging {
    directory: PathBuf,
    /// Held shared: the directory is swept only when no command uses it.
    _used: fs::File,
}
impl Staging {
    /// Use `directory`, whose parent exists; its lock lies beside it.
    pub(crate) fn open(directory: PathBuf) -> Result<Self> {
        create_dir(&directory)?;
        let used = lock_file(&directory.with_extension("lock"))?;
        match rustix::fs::flock(&used, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => sweep(&directory)?,
            Err(rustix::io::Errno::WOULDBLOCK) => {}
            Err(error) => return Err(error.into()),
        }
        rustix::fs::flock(&used, FlockOperation::LockShared)?;
        Ok(Self {
            directory,
            _used: used,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.directory
    }

    /// A file with `bytes` that is removed when the answer is dropped: the
    /// content of an upload.
    pub(crate) fn file(&self, bytes: &[u8]) -> Result<NamedTempFile> {
        staged(&self.directory, bytes)
    }
}

/// Remove every file of a staging directory nobody uses.
fn sweep(directory: &Path) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        fs::remove_file(entry?.path())?;
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn files(directory: &Path) -> usize {
        fs::read_dir(directory).unwrap().count()
    }

    /// What a killed command left is removed by the next one, and never
    /// while another command still uses the directory.
    #[test]
    fn leftovers_of_a_killed_command_are_swept_when_nobody_uses_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let tmp = root.path().join("tmp");
        let first = Staging::open(tmp.clone()).unwrap();
        let (_, left) = first.file(b"secret").unwrap().keep().unwrap();
        let second = Staging::open(tmp.clone()).unwrap();
        assert!(left.exists(), "another command uses the directory");
        drop((first, second));
        // A child another test is starting shares the lock until it execs, so
        // one open may find the directory in use; a later one sweeps it.
        let mut next = Staging::open(tmp.clone()).unwrap();
        for _ in 0..100 {
            if !left.exists() {
                break;
            }
            drop(next);
            std::thread::sleep(std::time::Duration::from_millis(10));
            next = Staging::open(tmp.clone()).unwrap();
        }
        assert!(!left.exists());
        let upload = next.file(b"x").unwrap();
        assert_eq!(files(&tmp), 1);
        let mode = upload.as_file().metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        drop(upload);
        assert_eq!(files(&tmp), 0);
    }

    #[test]
    fn a_created_file_replaces_nothing_and_a_replaced_one_is_whole() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state");
        assert!(create(root.path(), &path, b"one").unwrap());
        assert!(!create(root.path(), &path, b"two").unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"one");
        replace(root.path(), &path, b"three").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert_eq!(files(root.path()), 1, "no unfinished file is left");
    }
}
