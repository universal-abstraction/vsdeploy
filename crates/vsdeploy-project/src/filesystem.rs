//! Linux descriptor-relative access; selected paths never traverse symlinks.
use super::relative;
use crate::{ProjectError, Result};
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, unlinkat};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
};

pub(super) struct Directory(pub(super) File);
impl Directory {
    pub(super) fn metadata(&self, name: &str) -> Result<std::fs::Metadata> {
        relative(name)?;
        let (parent, leaf) = name
            .rsplit_once('/')
            .map_or((None, name), |(p, n)| (Some(p), n));
        let parent = parent.map(|p| self.directory(p)).transpose()?;
        let directory = parent.as_ref().unwrap_or(self);
        Ok(fs::symlink_metadata(format!(
            "/proc/self/fd/{}/{}",
            directory.0.as_raw_fd(),
            leaf
        ))?)
    }
    pub(super) fn same(&self, other: &Self) -> Result<bool> {
        let (left, right) = (self.0.metadata()?, other.0.metadata()?);
        Ok(left.dev() == right.dev() && left.ino() == right.ino())
    }
    pub(super) fn open(path: &Path) -> Result<Self> {
        let canonical = path.canonicalize()?;
        let fd = rustix::fs::open(
            &canonical,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = File::from(fd);
        if fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? != canonical {
            return Err(ProjectError::Directory(
                "Selected Project directory changed while opening it".into(),
            ));
        }
        Ok(Self(file))
    }
    pub(super) fn directory(&self, path: &str) -> Result<Self> {
        relative(path)?;
        let mut current = self.0.try_clone()?;
        for part in path.split('/') {
            current = File::from(openat(
                &current,
                part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
        Ok(Self(current))
    }
    pub(super) fn ensure_directory(&self, name: &str) -> Result<Self> {
        relative(name)?;
        if name.contains('/') {
            return Err(ProjectError::Directory(
                "Expected one directory component".into(),
            ));
        }
        match mkdirat(&self.0, name, Mode::from_bits_truncate(0o755)) {
            Ok(()) => self.0.sync_all()?,
            Err(error) if error == rustix::io::Errno::EXIST => (),
            Err(error) => return Err(std::io::Error::from(error).into()),
        }
        self.directory(name)
    }
    pub(super) fn names(&self) -> Result<Vec<String>> {
        let mut result = Vec::new();
        for entry in fs::read_dir(format!("/proc/self/fd/{}", self.0.as_raw_fd()))? {
            result.push(
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| ProjectError::Directory("Project paths must be UTF-8".into()))?,
            );
        }
        result.sort();
        Ok(result)
    }
    pub(super) fn present(&self, name: &str) -> Result<bool> {
        match rustix::fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => Ok(true),
            Err(error) if error == rustix::io::Errno::NOENT => Ok(false),
            Err(error) => Err(std::io::Error::from(error).into()),
        }
    }
    pub(super) fn file(&self, path: &str) -> Result<File> {
        relative(path)?;
        let (parent, name) = path
            .rsplit_once('/')
            .map_or((None, path), |(p, n)| (Some(p), n));
        let parent = parent.map(|path| self.directory(path)).transpose()?;
        let directory = parent.as_ref().unwrap_or(self);
        let file = File::from(openat(
            &directory.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(ProjectError::Directory(
                "Expected a regular Project file without hard links".into(),
            ));
        }
        Ok(file)
    }
    pub(super) fn read(&self, path: &str, limit: u64) -> Result<(Vec<u8>, Identity)> {
        let mut file = self.file(path)?;
        let before = Identity::of(&file)?;
        if before.size > limit {
            return Err(ProjectError::Directory(
                "Project input exceeds size limit".into(),
            ));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(before.size).unwrap_or_default());
        (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != before.size || before != Identity::of(&file)? {
            return Err(ProjectError::Directory(
                "Project input changed during capture".into(),
            ));
        }
        Ok((bytes, before))
    }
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
                &self.0,
                temporary.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            )?);
            created = true;
            file.write_all(bytes)?;
            file.sync_all()?;
            let published = match renameat_with(
                &self.0,
                temporary.as_str(),
                &self.0,
                name,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => true,
                Err(error) if error == rustix::io::Errno::EXIST => false,
                Err(error) => return Err(std::io::Error::from(error).into()),
            };
            self.0.sync_all()?;
            Ok(published)
        })();
        let removal = if created {
            unlinkat(&self.0, temporary.as_str(), AtFlags::empty())
        } else {
            Ok(())
        };
        if let Err(error) = removal
            && error != rustix::io::Errno::NOENT
        {
            return Err(std::io::Error::from(error).into());
        }
        self.0.sync_all()?;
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
