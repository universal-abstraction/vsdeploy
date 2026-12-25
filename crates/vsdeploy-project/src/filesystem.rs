//! Linux descriptor-relative access; selected paths never traverse symlinks.
use super::relative;
use crate::{ProjectError, Result};
use rustix::{
    fs::{
        AtFlags, FileType, Mode, OFlags, RenameFlags, linkat, mkdirat, openat, renameat_with,
        statat, unlinkat,
    },
    io::Errno,
};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

/// What a directory holds under a name.
pub(super) struct Entry {
    pub(super) kind: FileType,
    pub(super) owner: u32,
}

fn unreadable(path: &Path, error: impl Into<std::io::Error>) -> ProjectError {
    ProjectError::File {
        path: path.to_path_buf(),
        error: error.into(),
    }
}

fn open_directory(path: &Path, access: OFlags) -> std::io::Result<File> {
    let flags = access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

/// An open directory and the path it was opened at, for the errors.
pub(super) struct Directory {
    file: File,
    path: PathBuf,
}
impl Directory {
    pub(super) fn try_clone(&self) -> Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
            path: self.path.clone(),
        })
    }
    /// The error of a file system call on `name` in this directory.
    fn failed(&self, name: impl AsRef<Path>, error: impl Into<std::io::Error>) -> ProjectError {
        unreadable(&self.path.join(name), error)
    }
    pub(super) fn metadata(&self, name: &str) -> Result<std::fs::Metadata> {
        relative(name)?;
        let (parent, leaf) = name
            .rsplit_once('/')
            .map_or((None, name), |(p, n)| (Some(p), n));
        let parent = parent.map(|p| self.directory(p)).transpose()?;
        let directory = parent.as_ref().unwrap_or(self);
        fs::symlink_metadata(format!(
            "/proc/self/fd/{}/{}",
            directory.file.as_raw_fd(),
            leaf
        ))
        .map_err(|error| self.failed(name, error))
    }
    pub(super) fn same(&self, other: &Self) -> Result<bool> {
        let (left, right) = (self.file.metadata()?, other.file.metadata()?);
        Ok(left.dev() == right.dev() && left.ino() == right.ino())
    }
    pub(super) fn open(path: &Path) -> Result<Self> {
        let failed = |error| unreadable(path, error);
        let canonical = path.canonicalize().map_err(failed)?;
        let file = open_directory(&canonical, OFlags::RDONLY).map_err(failed)?;
        if fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? != canonical {
            return Err(ProjectError::Directory(format!(
                "{} changed while opening it",
                path.display()
            )));
        }
        Ok(Self {
            file,
            path: canonical,
        })
    }
    /// The directory at the canonical `path`, only to look names up in it:
    /// that needs the right to pass through it, not to list it.
    pub(super) fn pass_through(path: &Path) -> Result<Self> {
        let file = open_directory(path, OFlags::PATH).map_err(|error| unreadable(path, error))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }
    pub(super) fn directory(&self, path: &str) -> Result<Self> {
        relative(path)?;
        let mut current = self.file.try_clone()?;
        for part in path.split('/') {
            current = File::from(
                openat(
                    &current,
                    part,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|error| self.failed(path, error))?,
            );
        }
        Ok(Self {
            file: current,
            path: self.path.join(path),
        })
    }
    pub(super) fn ensure_directory(&self, name: &str) -> Result<Self> {
        relative(name)?;
        if name.contains('/') {
            return Err(ProjectError::Directory(
                "Expected one directory component".into(),
            ));
        }
        match mkdirat(&self.file, name, Mode::from_bits_truncate(0o755)) {
            Ok(()) => self.sync()?,
            Err(error) if error == Errno::EXIST => (),
            Err(error) => return Err(self.failed(name, error)),
        }
        self.directory(name)
    }
    /// The names in this directory, sorted; not every one is a name a
    /// Project can publish.
    pub(super) fn names(&self) -> Result<Vec<OsString>> {
        let failed = |error| unreadable(&self.path, error);
        let mut result = fs::read_dir(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
            .map_err(failed)?
            .map(|entry| Ok(entry.map_err(failed)?.file_name()))
            .collect::<Result<Vec<_>>>()?;
        result.sort();
        Ok(result)
    }
    /// What `name` is, without following a link; `None` when it is absent.
    pub(super) fn entry(&self, name: impl AsRef<OsStr>) -> Result<Option<Entry>> {
        let name = name.as_ref();
        match statat(&self.file, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(Entry {
                kind: FileType::from_raw_mode(stat.st_mode),
                owner: stat.st_uid,
            })),
            Err(error) if error == Errno::NOENT => Ok(None),
            Err(error) => Err(self.failed(name, error)),
        }
    }
    /// Whether the link `name` ends at a directory.
    pub(super) fn leads_to_directory(&self, name: &OsStr) -> bool {
        statat(&self.file, name, AtFlags::empty())
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Directory)
    }
    pub(super) fn present(&self, name: &str) -> Result<bool> {
        Ok(self.entry(name)?.is_some())
    }
    pub(super) fn file(&self, path: &str) -> Result<File> {
        relative(path)?;
        let (parent, name) = path
            .rsplit_once('/')
            .map_or((None, path), |(p, n)| (Some(p), n));
        let parent = parent.map(|path| self.directory(path)).transpose()?;
        let directory = parent.as_ref().unwrap_or(self);
        let refused = |what: &str| {
            ProjectError::Directory(format!("{} {what}", self.path.join(path).display()))
        };
        let file = File::from(
            openat(
                &directory.file,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|error| match error {
                Errno::LOOP => refused("is a symbolic link; vsd reads only regular files"),
                error => self.failed(path, error),
            })?,
        );
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(refused("is not a regular file"));
        }
        if metadata.nlink() != 1 {
            return Err(refused(
                "has more than one hard link, so another path can change it; replace it with a copy",
            ));
        }
        Ok(file)
    }
    pub(super) fn read(&self, path: &str, limit: u64) -> Result<(Vec<u8>, Identity)> {
        let file = self.file(path)?;
        let before = Identity::of(&file)?;
        if before.size > limit {
            return Err(ProjectError::Directory(format!(
                "{} has {} bytes; at most {limit} fit here",
                self.path.join(path).display(),
                before.size
            )));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(before.size).unwrap_or_default());
        (&file)
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| self.failed(path, error))?;
        if bytes.len() as u64 != before.size || before != Identity::of(&file)? {
            return Err(ProjectError::Directory(format!(
                "{} changed while it was read; run the command again",
                self.path.join(path).display()
            )));
        }
        Ok((bytes, before))
    }
    /// Whether the file `name` is still the one of `identity` with `bytes`.
    pub(super) fn holds(&self, name: &str, bytes: &[u8], identity: &Identity) -> Result<bool> {
        let mut file = self.file(name)?;
        if Identity::of(&file)? != *identity {
            return Ok(false);
        }
        let mut rest = bytes;
        let mut buffer = [0; 16 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| self.failed(name, error))?;
            if read == 0 {
                return Ok(rest.is_empty() && Identity::of(&file)? == *identity);
            }
            match rest.strip_prefix(&buffer[..read]) {
                Some(left) => rest = left,
                None => return Ok(false),
            }
        }
    }
    /// Make the directory's entries durable, on a file system that can.
    pub(super) fn sync(&self) -> Result<()> {
        match self.file.sync_all() {
            Err(error)
                if matches!(
                    Errno::from_io_error(&error),
                    Some(Errno::INVAL | Errno::OPNOTSUPP)
                ) =>
            {
                Ok(())
            }
            result => result.map_err(|error| unreadable(&self.path, error)),
        }
    }
    /// Write the new file `name`, readable as the umask says; `false` when
    /// there already is one.
    pub(super) fn publish(&self, name: &str, bytes: &[u8]) -> Result<bool> {
        relative(name)?;
        if name.contains('/') {
            return Err(ProjectError::Directory(
                "Expected one publication component".into(),
            ));
        }
        let temporary = format!(".vsdeploy-init-{}", uuid::Uuid::new_v4().simple());
        let mut created = false;
        let result = (|| {
            let mut file = File::from(openat(
                &self.file,
                temporary.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o666),
            )?);
            created = true;
            file.write_all(bytes)?;
            file.sync_all()?;
            let temporary = temporary.as_str();
            let renamed = renameat_with(
                &self.file,
                temporary,
                &self.file,
                name,
                RenameFlags::NOREPLACE,
            );
            let published = match renamed {
                // NFS and some FUSE file systems cannot rename this way; a
                // link does not replace a file either.
                Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
                    linkat(&self.file, temporary, &self.file, name, AtFlags::empty())
                }
                renamed => renamed,
            };
            let published = match published {
                Ok(()) => true,
                Err(error) if error == Errno::EXIST => false,
                Err(error) => return Err(self.failed(name, error)),
            };
            self.sync()?;
            Ok(published)
        })();
        let removal = if created {
            unlinkat(&self.file, temporary.as_str(), AtFlags::empty())
        } else {
            Ok(())
        };
        if let Err(error) = removal
            && error != Errno::NOENT
        {
            return Err(self.failed(name, error));
        }
        self.sync()?;
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub dev: u64,
    pub inode: u64,
    pub size: u64,
    pub mode: u32,
    pub mtime: i64,
    pub mtime_ns: i64,
    pub ctime: i64,
    pub ctime_ns: i64,
}
impl Identity {
    fn of(file: &File) -> Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            dev: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            mode: metadata.mode(),
            mtime: metadata.mtime(),
            mtime_ns: metadata.mtime_nsec(),
            ctime: metadata.ctime(),
            ctime_ns: metadata.ctime_nsec(),
        })
    }
}
