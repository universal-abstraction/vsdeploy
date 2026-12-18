//! Content put before the command that consumes it (D28). A `Put` writes to a
//! file of its own (`tmp/incoming/UUID.part`), which it owns until the bytes
//! are checked; then the file becomes content under its address and belongs
//! to the Store. A file whose request ends early goes with the request.
use super::{Store, StoreError, StoreRoot, files, operations as journal, releases};
use std::{
    collections::BTreeSet,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use vsdeploy_domain::{Digest, Hasher, InstallationId, payload::Content};

/// How long content nothing refers to is kept, and how long an incoming file
/// may wait for its bytes: far longer than a `Put` and the `Submit` after it,
/// since an idle session ends after a minute.
pub(crate) const GRACE: Duration = Duration::from_hours(24);

impl StoreRoot {
    /// Files of `Put` requests still being received.
    pub(crate) fn incoming(&self) -> PathBuf {
        self.tmp().join("incoming")
    }
    /// The configuration set of an Installation's push, under its digest.
    pub(crate) fn set(&self, installation: InstallationId, digest: Digest) -> PathBuf {
        self.sets()
            .join(installation.to_string())
            .join(digest.to_string())
    }
    /// Where content lives once it is stored.
    pub(crate) fn content(&self, content: &Content) -> PathBuf {
        match content {
            Content::SourceArchive(payload) => self.source(payload.digest()),
            Content::ConfigSet {
                installation,
                payload,
            } => self.set(*installation, payload.digest()),
        }
    }
}

/// Whether the content is stored.
pub(crate) fn is_stored(root: &StoreRoot, content: &Content) -> bool {
    root.content(content).is_file()
}

/// Read a stored configuration set; its bytes were checked when it was put.
pub(crate) fn read_set(
    root: &StoreRoot,
    installation: InstallationId,
    digest: Digest,
) -> Result<Vec<u8>, StoreError> {
    let path = root.set(installation, digest);
    std::fs::read(&path).map_err(files::io("cannot read", &path))
}

/// The bytes of one `Put`, received in pieces into a file of the request.
pub(crate) struct IncomingWriter {
    file: Option<File>,
    part: PathBuf,
    content: Content,
    written: u64,
    hasher: Hasher,
}

impl IncomingWriter {
    pub(crate) fn create(root: &StoreRoot, content: Content) -> Result<Self, StoreError> {
        let directory = root.incoming();
        if !directory.exists() {
            files::create_private_dir(&directory)?;
        }
        let part = directory.join(format!("{}.part", uuid::Uuid::new_v4()));
        Ok(Self {
            file: Some(files::create_private_file(&part)?),
            part,
            content,
            written: 0,
            hasher: Hasher::default(),
        })
    }

    pub(crate) fn content(&self) -> Content {
        self.content
    }

    /// Append bytes; more than announced is refused before they are written.
    pub(crate) fn write(&mut self, data: &[u8]) -> Result<(), StoreError> {
        let payload = self.content.payload();
        let total = self.written.saturating_add(data.len() as u64);
        if total > payload.size() {
            return Err(StoreError::PayloadMismatch("more bytes than announced"));
        }
        let file = self.file.as_mut().ok_or(StoreError::PayloadMismatch(
            "the upload was already finished",
        ))?;
        file.write_all(data)
            .map_err(files::io("cannot write", &self.part))?;
        self.hasher.update(data);
        self.written = total;
        Ok(())
    }

    /// Check size and digest, make the bytes durable and give them their
    /// content address. This happens under the Store's write lock, which the
    /// collection of unreferenced content holds too: content already stored
    /// gets a new age instead, so it is not collected before the `Submit` that
    /// follows (D28).
    pub(crate) fn store(mut self, store: &mut Store) -> Result<(), StoreError> {
        let payload = self.content.payload();
        if self.written != payload.size() {
            return Err(StoreError::PayloadMismatch("fewer bytes than announced"));
        }
        if std::mem::take(&mut self.hasher).finish() != payload.digest() {
            return Err(StoreError::PayloadMismatch("SHA-256 differs"));
        }
        let file = self.file.take().ok_or(StoreError::PayloadMismatch(
            "the upload was already finished",
        ))?;
        file.sync_all()
            .map_err(files::io("cannot sync", &self.part))?;
        drop(file);
        let root = store.root().clone();
        let target = root.content(&self.content);
        let directory = target
            .parent()
            .map(std::path::Path::to_path_buf)
            .ok_or(StoreError::PayloadMismatch("content has no directory"))?;
        let lock = store.write()?;
        if target.is_file() {
            File::open(&target)
                .and_then(|stored| stored.set_modified(std::time::SystemTime::now()))
                .map_err(files::io("cannot renew", &target))?;
        } else {
            if !directory.exists() {
                files::create_private_dirs(&directory)?;
                // The new directory's own entry must survive a crash too.
                if let Some(parent) = directory.parent() {
                    files::sync_dir(parent)?;
                }
            }
            if let Content::SourceArchive(_) = self.content {
                files::set_mode(&self.part, files::READ_ONLY_FILE)?;
            }
            std::fs::rename(&self.part, &target).map_err(files::io("cannot rename to", &target))?;
            files::sync_dir(&directory)?;
        }
        // Nothing was written in the transaction: it only held the lock.
        drop(lock);
        Ok(())
    }
}

/// The request owns its file until the bytes are stored: if it ends before,
/// for any reason, the file goes with it.
impl Drop for IncomingWriter {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

/// What [`collect`] removed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Collected {
    pub(crate) incoming: usize,
    pub(crate) sources: usize,
    pub(crate) sets: usize,
}

/// Remove what nothing owns any more (D28): incoming files older than
/// [`GRACE`], and sources and configuration sets older than [`GRACE`] that no
/// Release and no unfinished operation refers to. It holds the Store's write
/// lock, so acceptance (which checks content under the same lock) never sees
/// content that goes before its commit, and a `Put` of stored content renews
/// its age before this can take it. Names that are no digests are left alone.
pub(crate) fn collect(store: &mut Store, now: SystemTime) -> Result<Collected, StoreError> {
    let root = store.root().clone();
    let id = store.info().id;
    let lock = store.write()?;
    let mut sources = releases::packages(&lock)?;
    let mut sets = BTreeSet::new();
    for operation in journal::unfinished(&lock, id)? {
        match operation.request().info().content() {
            Some(Content::SourceArchive(payload)) => {
                sources.insert(payload.digest());
            }
            Some(Content::ConfigSet {
                installation,
                payload,
            }) => {
                sets.insert((installation, payload.digest()));
            }
            None => {}
        }
    }
    let old = |path: &Path| -> Result<bool, StoreError> {
        // An upload that ended removes its file without the lock: gone is
        // not old.
        let modified = match std::fs::metadata(path).and_then(|metadata| metadata.modified()) {
            Ok(modified) => modified,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(files::io("cannot read the age of", path)(error)),
        };
        Ok(now.duration_since(modified).is_ok_and(|age| age > GRACE))
    };
    let mut collected = Collected::default();
    for path in entries(&root.incoming())? {
        if old(&path)? {
            remove(&path)?;
            collected.incoming += 1;
        }
    }
    for path in entries(&root.sources())? {
        if digest_of(&path).is_some_and(|digest| !sources.contains(&digest)) && old(&path)? {
            remove(&path)?;
            collected.sources += 1;
        }
    }
    for directory in entries(&root.sets())? {
        let Some(installation) = name_of(&directory).and_then(|name| name.parse().ok()) else {
            continue;
        };
        for path in entries(&directory)? {
            let unused =
                digest_of(&path).is_some_and(|digest| !sets.contains(&(installation, digest)));
            if unused && old(&path)? {
                remove(&path)?;
                collected.sets += 1;
            }
        }
        // An Installation's directory goes once it is empty.
        let _ = std::fs::remove_dir(&directory);
    }
    drop(lock);
    Ok(collected)
}

/// The entries of a directory; none if it does not exist yet.
fn entries(directory: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let read = match std::fs::read_dir(directory) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(files::io("cannot read", directory)(error)),
    };
    read.map(|entry| {
        entry
            .map(|entry| entry.path())
            .map_err(files::io("cannot read", directory))
    })
    .collect()
}

fn name_of(path: &Path) -> Option<&str> {
    path.file_name().and_then(|name| name.to_str())
}

fn digest_of(path: &Path) -> Option<Digest> {
    name_of(path).and_then(|name| name.parse().ok())
}

fn remove(path: &Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(files::io("cannot remove", path)(error)),
    }
}
