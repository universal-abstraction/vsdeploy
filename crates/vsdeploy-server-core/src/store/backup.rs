//! `store backup` and `store restore` (docs/contracts/store.md, "Backup"): one
//! tar archive holding an online copy of the database (`SQLite`'s backup API,
//! consistent under WAL), the source payloads the Releases reference, the
//! configuration payloads the Revisions reference, the operation logs and a
//! manifest with the SHA-256 of every member. Operations may run meanwhile:
//! the log of one grows, so every member is read up to the length it had when
//! it was listed. The archive is read back before it gets its name. Restore
//! refuses an existing name, checks every digest and the database, and moves
//! the Store into place only when all of it is right.
use super::{
    FoundStore, Store, StoreError, StoreInfo, StoreRoot, StoresDir, encoding, files, load_info,
    revisions, schema,
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use vsdeploy_domain::{Digest, Hasher, StoreId, StoreName};

const MANIFEST: &str = "manifest.json";
const DATABASE: &str = "store.sqlite3";
const FORMAT: u32 = 1;

/// The manifest of a backup archive.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    schema: i64,
    store: vsdeploy_domain::StoreId,
    /// Archive path → SHA-256 of every other member.
    files: BTreeMap<String, Digest>,
}

/// One file a backup holds: `length` bytes from its start.
struct Member {
    name: String,
    path: PathBuf,
    length: u64,
    /// The digest a payload is stored under; a restore checks it too.
    address: Option<Digest>,
}
impl Member {
    /// The file as long as it is now: what an operation appends to its log
    /// later is not part of the backup.
    fn file(name: String, path: PathBuf) -> Result<Self, StoreError> {
        let length = fs::metadata(&path)
            .map_err(files::io("cannot read", &path))?
            .len();
        Ok(Self {
            name,
            path,
            length,
            address: None,
        })
    }

    fn payload(name: String, path: PathBuf, address: Digest) -> Result<Self, StoreError> {
        Ok(Self {
            address: Some(address),
            ..Self::file(name, path)?
        })
    }

    fn open(&self) -> Result<impl Read, StoreError> {
        let file = File::open(&self.path).map_err(files::io("cannot read", &self.path))?;
        Ok(file.take(self.length))
    }

    fn digest(&self) -> Result<Digest, StoreError> {
        let digest = copy(&mut self.open()?, &mut std::io::sink(), &self.path)?;
        if self.address.is_some_and(|address| address != digest) {
            return Err(StoreError::Record {
                record: "payload",
                reason: format!("{} does not match its digest", self.path.display()),
            });
        }
        Ok(digest)
    }
}

/// What a backup holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackupSummary {
    pub store: vsdeploy_domain::StoreId,
    pub members: usize,
}

impl FoundStore {
    /// Write a backup to `target`, which must not exist; it appears complete
    /// or not at all.
    pub fn backup(&self, target: &Path) -> Result<BackupSummary, StoreError> {
        let scratch = self
            .root
            .tmp()
            .join(format!("backup-{}", uuid::Uuid::new_v4()));
        files::create_private_dir(&scratch)?;
        let result = self.write_backup(&scratch, target);
        let _ = fs::remove_dir_all(&scratch);
        result
    }

    fn write_backup(&self, scratch: &Path, target: &Path) -> Result<BackupSummary, StoreError> {
        let copy = scratch.join(DATABASE);
        files::create_private_file(&copy)?;
        let mut destination = Connection::open(&copy)?;
        rusqlite::backup::Backup::new(&self.db, &mut destination)?.run_to_completion(
            256,
            std::time::Duration::ZERO,
            None,
        )?;
        let packages = referenced_sources(&destination)?;
        let configs = revisions::config_payloads(&destination)?;
        let schema = schema::version(&destination)?;
        drop(destination);
        let mut members = vec![Member::file(DATABASE.to_owned(), copy)?];
        for digest in packages {
            members.push(Member::payload(
                format!("payloads/sources/{digest}"),
                self.root.source(digest),
                digest,
            )?);
        }
        for (installation, digest) in configs {
            members.push(Member::payload(
                format!("payloads/configs/{installation}/{digest}"),
                self.root.config(installation, digest),
                digest,
            )?);
        }
        members.extend(logs(&self.root)?);
        let manifest = Manifest {
            format: FORMAT,
            schema,
            store: self.info.id,
            files: members
                .iter()
                .map(|member| Ok((member.name.clone(), member.digest()?)))
                .collect::<Result<_, StoreError>>()?,
        };
        let mut partial = target.as_os_str().to_owned();
        partial.push(".partial");
        let partial = PathBuf::from(partial);
        let file = files::create_private_file(&partial)?;
        write_archive(file, &partial, &manifest, &members)
            .and_then(|()| verify_archive(&partial))
            .and_then(|()| {
                files::rename_new(&partial, target).map_err(files::io("cannot create", target))
            })
            .inspect_err(|_| {
                let _ = fs::remove_file(&partial);
            })?;
        let directory = target.parent().filter(|path| !path.as_os_str().is_empty());
        let directory = directory.unwrap_or(Path::new("."));
        // A directory that is only writable cannot be opened to sync it.
        if let Ok(opened) = File::open(directory) {
            opened
                .sync_all()
                .map_err(files::io("cannot sync", directory))?;
        }
        Ok(BackupSummary {
            store: self.info.id,
            members: members.len(),
        })
    }
}

impl Store {
    /// Restore the backup `source` as the new Store `name`. It keeps its ID,
    /// by which the backend names what runs, so it is refused while this
    /// account has a Store with that ID.
    pub fn restore(
        stores: &StoresDir,
        name: &StoreName,
        source: &Path,
    ) -> Result<StoreInfo, StoreError> {
        let root = stores.root(name);
        if root.path().exists() {
            return Err(StoreError::Exists(name.clone()));
        }
        files::create_private_dirs(stores.path())?;
        let staging = StoreRoot(
            stores
                .path()
                .join(format!(".restore-{name}-{}", uuid::Uuid::new_v4())),
        );
        let result = unpack(&staging, source).and_then(|()| {
            let info = check_restored(&staging)?;
            // Until the Store has its name: two restores of one backup at
            // once would not see each other.
            let _one = lock(stores.path())?;
            if let Some(other) = with_id(stores, info.id)? {
                return Err(StoreError::SameStore {
                    name: other,
                    stores: stores.path().to_path_buf(),
                });
            }
            files::rename_new(staging.path(), root.path()).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    StoreError::Exists(name.clone())
                } else {
                    files::io("cannot rename to", root.path())(error)
                }
            })?;
            Ok(info)
        });
        if result.is_err() {
            let _ = fs::remove_dir_all(staging.path());
        }
        let info = result?;
        files::sync_dir(stores.path())?;
        Ok(info)
    }
}

/// Hold the only lock on `directory` until the answer is dropped.
fn lock(directory: &Path) -> Result<File, StoreError> {
    let opened = File::open(directory).map_err(files::io("cannot open", directory))?;
    opened.lock().map_err(files::io("cannot lock", directory))?;
    Ok(opened)
}

/// The Store of this account that has `id`. One whose database cannot be
/// read is no reason to refuse: a restore may be there to replace it.
fn with_id(stores: &StoresDir, id: StoreId) -> Result<Option<StoreName>, StoreError> {
    let id_of = |name: &StoreName| -> Result<String, StoreError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(stores.root(name).database(), flags)?;
        schema::configure(&db)?;
        Ok(db.query_row("SELECT id FROM store", (), |row| row.get(0))?)
    };
    let mut names = stores.names()?.into_iter();
    Ok(names.find(|name| id_of(name).is_ok_and(|found| found == id.to_string())))
}

fn referenced_sources(db: &Connection) -> Result<Vec<Digest>, StoreError> {
    let mut statement = db.prepare("SELECT DISTINCT package FROM releases ORDER BY package")?;
    let rows = statement.query_map((), |row| row.get::<_, String>(0))?;
    rows.map(|row| encoding::parse("release", &row?)).collect()
}

fn logs(root: &StoreRoot) -> Result<Vec<Member>, StoreError> {
    let directory = root.logs();
    let mut logs = Vec::new();
    for entry in fs::read_dir(&directory).map_err(files::io("cannot read", &directory))? {
        let entry = entry.map_err(files::io("cannot read", &directory))?;
        if let Some(name) = entry.file_name().to_str().filter(|n| log_name(n)) {
            logs.push(Member::file(format!("logs/{name}"), entry.path())?);
        }
    }
    logs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(logs)
}

fn log_name(name: &str) -> bool {
    name.strip_suffix(".log")
        .is_some_and(|id| id.parse::<vsdeploy_domain::OperationId>().is_ok())
}

fn digest_of(path: &Path) -> Result<Digest, StoreError> {
    let mut file = File::open(path).map_err(files::io("cannot read", path))?;
    copy(&mut file, &mut std::io::sink(), path)
}

/// Copy `content` to `target` and answer its digest; errors name `path`.
fn copy(
    content: &mut (impl Read + ?Sized),
    target: &mut impl Write,
    path: &Path,
) -> Result<Digest, StoreError> {
    let mut hasher = Hasher::default();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = content
            .read(&mut buffer)
            .map_err(files::io("cannot read", path))?;
        if read == 0 {
            return Ok(hasher.finish());
        }
        hasher.update(&buffer[..read]);
        target
            .write_all(&buffer[..read])
            .map_err(files::io("cannot write", path))?;
    }
}

fn write_archive(
    file: File,
    partial: &Path,
    manifest: &Manifest,
    members: &[Member],
) -> Result<(), StoreError> {
    let io = |error| files::io("cannot write", partial)(error);
    let mut archive = tar::Builder::new(file);
    let manifest = encoding::to_json("backup", manifest)?.into_bytes();
    append(
        &mut archive,
        MANIFEST,
        &mut manifest.as_slice(),
        manifest.len() as u64,
    )
    .map_err(io)?;
    for member in members {
        append(
            &mut archive,
            &member.name,
            &mut member.open()?,
            member.length,
        )
        .map_err(io)?;
    }
    let mut file = archive.into_inner().map_err(io)?;
    file.flush().map_err(io)?;
    file.sync_all().map_err(io)
}

fn append(
    archive: &mut tar::Builder<File>,
    name: &str,
    content: &mut impl Read,
    size: u64,
) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(size);
    header.set_mode(0o600);
    header.set_mtime(0);
    header.set_cksum();
    archive.append_data(&mut header, name, content)
}

/// Read the archive back as a restore will.
fn verify_archive(path: &Path) -> Result<(), StoreError> {
    read_archive(path, |_, content| copy(content, &mut std::io::sink(), path))
}

/// Extract a backup into `staging`, a new Store layout.
fn unpack(staging: &StoreRoot, source: &Path) -> Result<(), StoreError> {
    files::create_private_dir(staging.path())?;
    for dir in staging.private_dirs() {
        files::create_private_dir(&dir)?;
    }
    read_archive(source, |name, content| {
        let path = member_path(staging, name)
            .ok_or_else(|| encoding::invalid("backup", format!("unexpected member {name}")))?;
        if let Some(directory) = path.parent().filter(|dir| !dir.exists()) {
            files::create_private_dir(directory)?;
        }
        let mut file = files::create_private_file(&path)?;
        let digest = copy(content, &mut file, &path)?;
        file.sync_all().map_err(files::io("cannot sync", &path))?;
        Ok(digest)
    })
}

/// Pass every member of the backup `source` to `take`, which answers the
/// digest of what it read, and check them all against the manifest.
fn read_archive(
    source: &Path,
    mut take: impl FnMut(&str, &mut dyn Read) -> Result<Digest, StoreError>,
) -> Result<(), StoreError> {
    let archive = File::open(source).map_err(files::io("cannot read", source))?;
    let invalid = |reason: String| encoding::invalid("backup", reason);
    let mut manifest = None;
    let mut taken = BTreeMap::new();
    let mut archive = tar::Archive::new(archive);
    for entry in archive
        .entries()
        .map_err(files::io("cannot read", source))?
    {
        let mut entry = entry.map_err(files::io("cannot read", source))?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(invalid("a member is not a regular file".to_owned()));
        }
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| invalid("a member path is not UTF-8".to_owned()))?;
        if name == MANIFEST {
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .map_err(files::io("cannot read", source))?;
            manifest = Some(encoding::from_json::<Manifest>("backup", &text)?);
            continue;
        }
        if taken.contains_key(&name) {
            return Err(invalid(format!("{name} appears twice")));
        }
        let digest = take(&name, &mut entry)?;
        taken.insert(name, digest);
    }
    let manifest = manifest.ok_or_else(|| invalid(format!("{MANIFEST} is missing")))?;
    if manifest.format != FORMAT || !(schema::OLDEST..=schema::SCHEMA).contains(&manifest.schema) {
        return Err(invalid(format!(
            "backup format {} of Store schema {}; this server reads format {FORMAT} of schema {} to {}",
            manifest.format,
            manifest.schema,
            schema::OLDEST,
            schema::SCHEMA
        )));
    }
    if taken != manifest.files {
        return Err(invalid("the members differ from the manifest".to_owned()));
    }
    Ok(())
}

/// Where an archive member goes; `None` for a name a backup never holds.
fn member_path(root: &StoreRoot, name: &str) -> Option<PathBuf> {
    if name == DATABASE {
        return Some(root.database());
    }
    if let Some(digest) = name.strip_prefix("payloads/sources/") {
        return digest
            .parse::<Digest>()
            .ok()
            .map(|digest| root.source(digest));
    }
    if let Some(config) = name.strip_prefix("payloads/configs/") {
        let (installation, digest) = config.split_once('/')?;
        return Some(root.config(installation.parse().ok()?, digest.parse().ok()?));
    }
    let log = name.strip_prefix("logs/")?;
    log_name(log).then(|| root.logs().join(log))
}

/// The restored database must open as a Store of this schema, after the
/// migration of an older one (D1), every source
/// payload must carry its own digest, and every Release's package must be
/// present.
fn check_restored(root: &StoreRoot) -> Result<StoreInfo, StoreError> {
    let mut db = Connection::open(root.database())?;
    schema::configure(&db)?;
    schema::migrate(&mut db)?;
    schema::check(&db)?;
    let (info, _) = load_info(&db)?;
    for digest in referenced_sources(&db)? {
        let path = root.source(digest);
        if !path.is_file() || digest_of(&path)? != digest {
            return Err(encoding::invalid(
                "backup",
                format!("source payload {digest} is missing or damaged"),
            ));
        }
        files::set_mode(&path, files::READ_ONLY_FILE)?;
    }
    let mut directories = std::collections::BTreeSet::new();
    for (installation, digest) in revisions::config_payloads(&db)? {
        let path = root.config(installation, digest);
        if !path.is_file() || digest_of(&path)? != digest {
            return Err(encoding::invalid(
                "backup",
                format!("configuration payload {installation}/{digest} is missing or damaged"),
            ));
        }
        directories.insert(root.installation_configs(installation));
    }
    drop(db);
    let fixed = [
        root.sources(),
        root.configs(),
        root.logs(),
        root.path().to_path_buf(),
    ];
    for dir in directories.iter().chain(&fixed) {
        files::sync_dir(dir)?;
    }
    Ok(info)
}
