//! The local files of one Installation in a working copy: configs a person
//! took from the server or started from an example, in the private
//! `.vsd/config/REMOTE/STORE/NAME/` (directories 0700, files 0600), and a
//! state file `NAME.toml` beside it.
//!
//! The state records one digest per file: the file the server had installed
//! when this one was last compared with it (D67). A file that differs from the
//! installed one is an edit, whoever wrote it; one that is still what was
//! installed then has no edit in it and follows the server. A file that is
//! missing here is no change unless it was here once.
use super::{PrivateError, old_settings, replacement::Replacement, staging};
use crate::{
    edition::Edition,
    private_files::{self, Staging, bounded_read},
    target::{InstallationOn, Target},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    ConfigName, Digest, InstallationId, InstallationName, RevisionNumber,
    config_set::CONFIG_SET_MAX_BYTES,
};

/// Schema of the state file.
const STATE_SCHEMA: u32 = 7;
/// The schema of vsd 0.8 and 0.9, whose copies are read.
const PUSHED_SCHEMA: u32 = 6;
/// Upper bound of a state file.
const STATE_MAX_BYTES: u64 = 1024 * 1024;

/// Why the local files cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error(transparent)]
    Private(#[from] PrivateError),
    #[error("{}: {reason}", path.display())]
    Invalid { path: PathBuf, reason: String },
    #[error(
        "{} has the files of Installation {found}, which had this name before; move it away \
         together with {} to start those of {wanted}",
        path.display(),
        state.display()
    )]
    Foreign {
        path: PathBuf,
        state: PathBuf,
        found: InstallationId,
        wanted: Box<InstallationOn>,
    },
    /// A pull would replace edits.
    #[error(
        "the local files of {copy} have edits the server does not have: {}",
        names(files)
    )]
    Edited {
        copy: Box<InstallationOn>,
        files: Vec<ConfigName>,
    },
    /// Files that were edited here and that somebody changed on the server
    /// since: neither text has the other's change.
    #[error("{} edited here, and changed on {copy} since", were(files))]
    ChangedOnServer {
        copy: Box<InstallationOn>,
        files: Vec<ConfigName>,
    },
    /// Another command replaced a file while an editor had it open: the text
    /// it saved may be the old one.
    #[error("{file} of {copy} was replaced by another command while it was edited")]
    ReplacedWhileEdited {
        copy: Box<InstallationOn>,
        file: ConfigName,
    },
    /// vsd 0.8 kept the published ports beside the copy, and these were
    /// never sent.
    #[error(
        "{} has ports that were never sent; the server keeps them now: send them \
         with `vsd installation set {name} {options}`, then delete the file",
        path.display()
    )]
    OldSettings {
        path: PathBuf,
        name: InstallationName,
        options: String,
    },
    /// A command was given the copy of another Installation than the one
    /// it acts on.
    #[error("the copy at {} is the copy of Installation {copy}, not of {installation}", path.display())]
    OtherInstallation {
        path: PathBuf,
        copy: InstallationId,
        installation: InstallationId,
    },
    #[error("cannot {operation} {}: {source}", path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn names(files: &[ConfigName]) -> String {
    let names: Vec<&str> = files.iter().map(ConfigName::as_str).collect();
    names.join(", ")
}

pub(crate) fn were(files: &[ConfigName]) -> String {
    let were = if files.len() == 1 { "was" } else { "were" };
    format!("{} {were}", names(files))
}

fn io(operation: &'static str, path: &Path, source: std::io::Error) -> CopyError {
    CopyError::Io {
        operation,
        path: path.to_path_buf(),
        source,
    }
}

/// Where the files of a Target's Installations are under `private`.
pub(crate) fn directory_of(root: &Path, private: &str, target: &Target) -> PathBuf {
    Edition::current()
        .private(root)
        .join(private)
        .join(target.remote().to_string())
        .join(target.store().as_str())
}

/// The files the server has for an Installation: those of the Revision a new
/// version is made over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    /// `None` when there is no Revision.
    pub number: Option<RevisionNumber>,
    pub files: BTreeMap<ConfigName, Vec<u8>>,
}

/// What is recorded besides the files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyState {
    pub installation: InstallationId,
    /// The installed file each file here was last compared with; none for a
    /// file the server did not have.
    pub installed: BTreeMap<ConfigName, Digest>,
    /// The Revision vsd 0.9 pushed or pulled these files as. It may never
    /// have been installed, so it is settled at the next comparison.
    pushed: Option<RevisionNumber>,
    /// The settings file of vsd 0.8 as last pulled or pushed, until that
    /// file is gone.
    old_settings: Option<Digest>,
}
impl CopyState {
    fn new(installation: InstallationId) -> Self {
        Self {
            installation,
            installed: BTreeMap::new(),
            pushed: None,
            old_settings: None,
        }
    }

    /// `name` was compared with what is installed now.
    fn compared_with(&mut self, name: &ConfigName, server: &Installed) {
        match server.files.get(name) {
            Some(bytes) => self.installed.insert(name.clone(), Digest::of(bytes)),
            None => self.installed.remove(name),
        };
    }

    /// Files that were pushed and never installed are edits like any other:
    /// what is installed is what they are compared with.
    fn settled(mut self, server: &Installed) -> Self {
        let waited = self.pushed.take() > server.number;
        if server.number.is_none() {
            // Only this machine has the files of a Revision that was removed
            // before anything ran.
            self.installed.clear();
        } else if waited {
            self.installed = digests(&server.files);
        }
        self
    }
}

/// The state file as TOML.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StateDocument {
    schema: u32,
    installation: InstallationId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<Digest>,
    #[serde(default)]
    installed: BTreeMap<ConfigName, Digest>,
}

/// The state file of vsd 0.8 and 0.9, as far as it is still used.
#[derive(Deserialize)]
struct PushedDocument {
    installation: InstallationId,
    base: Option<RevisionNumber>,
    settings: Option<Digest>,
    #[serde(default)]
    pushed: BTreeMap<ConfigName, Digest>,
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: u32,
}

/// How the local files stand to the installed ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// Without an edit, and the server has another text now, or none.
    pub behind: Vec<ConfigName>,
    /// Edited here; `None` for one that was removed here.
    pub edited: BTreeMap<ConfigName, Option<Vec<u8>>>,
    /// Edited here, and changed on the server since.
    pub conflicts: Vec<ConfigName>,
}
impl Standing {
    /// Each file by its digests: here, installed when it was last compared,
    /// and installed now.
    fn of(state: &CopyState, present: &BTreeMap<ConfigName, Vec<u8>>, server: &Installed) -> Self {
        let (here, now) = (digests(present), digests(&server.files));
        let names: BTreeSet<&ConfigName> = here.keys().chain(state.installed.keys()).collect();
        let mut standing = Self::default();
        for name in names {
            let (local, then, now) = (here.get(name), state.installed.get(name), now.get(name));
            if local == now {
            } else if local == then {
                standing.behind.push(name.clone());
            } else if then == now {
                standing
                    .edited
                    .insert(name.clone(), present.get(name).cloned());
            } else {
                standing.conflicts.push(name.clone());
            }
        }
        standing
    }

    /// Every file with an edit in it.
    pub fn edits(&self) -> Vec<ConfigName> {
        let mut files: Vec<_> = self.edited.keys().chain(&self.conflicts).cloned().collect();
        files.sort();
        files
    }
}

/// What a pull puts here.
#[derive(Clone, Debug)]
pub struct Taking {
    pub files: BTreeMap<ConfigName, Vec<u8>>,
    /// These are all files there are: any other one here goes.
    pub whole: bool,
    /// Replace edits too; what they were is kept beside the files.
    pub over_edits: bool,
}

/// One Installation's configuration in the working copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCopy {
    root: PathBuf,
    target: Target,
    installation: InstallationId,
    name: InstallationName,
    files: PathBuf,
    state: PathBuf,
    old_settings: PathBuf,
    /// What the edits were that a pull replaced last.
    before: PathBuf,
    /// What a pull is about to do ([`super::replacement`]).
    replacement: PathBuf,
}
impl LocalCopy {
    /// The copy of an Installation on `target` in the working copy at
    /// `root`. [`super::WorkingCopy::copy`] keeps `.vsd/` out of Git first.
    pub(crate) fn in_root(
        root: &Path,
        target: &Target,
        installation: InstallationId,
        name: &InstallationName,
    ) -> Self {
        let parent = directory_of(root, "config", target);
        Self {
            root: root.to_path_buf(),
            target: target.clone(),
            installation,
            name: name.clone(),
            files: parent.join(name.as_str()),
            state: parent.join(format!("{name}.toml")),
            old_settings: parent.join(format!("{name}.settings.toml")),
            before: parent.join(format!("{name}.before")),
            replacement: parent.join(format!("{name}.pull")),
        }
    }

    /// Refuse a copy whose way from `.vsd/` is not this user's own: every
    /// directory down to the copy, and its state file, must
    /// be real (no symbolic link), owned by the user and writable by no one
    /// else, so nothing can be put in place of what was checked. `.vsd/` itself is
    /// checked by [`super::WorkingCopy::copy`]; this covers what another
    /// account left inside before it was made private.
    fn ensure_own(&self) -> Result<(), CopyError> {
        let me = rustix::process::getuid().as_raw();
        let parent = self.state.parent().unwrap_or(&self.root);
        let private = self.root.join(".vsd");
        let mut paths: Vec<(&Path, bool)> = parent
            .ancestors()
            .take_while(|path| path.starts_with(&private) && *path != private)
            .map(|path| (path, true))
            .collect();
        paths.push((&self.files, true));
        paths.push((&self.before, true));
        paths.push((&self.state, false));
        paths.push((&self.old_settings, false));
        paths.push((&self.replacement, false));
        for (path, directory) in paths {
            let info = match fs::symlink_metadata(path) {
                Ok(info) => info,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => return Err(io("inspect", path, source)),
            };
            let reason = if directory && !info.is_dir() {
                "must be a real directory"
            } else if !directory && !info.is_file() {
                "must be a regular file"
            } else if info.uid() != me {
                "belongs to another user"
            } else if info.mode() & 0o022 != 0 {
                // Entries are created and replaced under the permission of
                // their directory at that moment: none but the user's.
                "others can write it; run `chmod go-w` on it"
            } else {
                continue;
            };
            return Err(CopyError::Invalid {
                path: path.to_path_buf(),
                reason: reason.to_owned(),
            });
        }
        Ok(())
    }

    /// The root of the working copy the copy is in.
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn name(&self) -> &InstallationName {
        &self.name
    }

    /// The Installation the copy is of, for an error or a note about it.
    pub fn of_installation(&self) -> InstallationOn {
        InstallationOn {
            target: self.target.clone(),
            project: None,
            name: self.name.clone(),
        }
    }
    /// Refuse files that were changed at both ends.
    pub fn no_conflicts(&self, standing: &Standing) -> Result<(), CopyError> {
        if standing.conflicts.is_empty() {
            return Ok(());
        }
        Err(CopyError::ChangedOnServer {
            copy: Box::new(self.of_installation()),
            files: standing.conflicts.clone(),
        })
    }

    /// The directory of the config files.
    pub fn directory(&self) -> &Path {
        &self.files
    }
    pub fn path(&self, name: &ConfigName) -> PathBuf {
        self.files.join(name.as_str())
    }
    /// Where a pull keeps the edit of `name` it replaced.
    pub fn before(&self, name: &ConfigName) -> PathBuf {
        self.before.join(name.as_str())
    }
    pub fn installation(&self) -> InstallationId {
        self.installation
    }

    fn invalid(&self, reason: impl Into<String>) -> CopyError {
        CopyError::Invalid {
            path: self.state.clone(),
            reason: reason.into(),
        }
    }

    /// The copy's state; `None` when there is no copy yet. A pull that was
    /// interrupted is finished first.
    pub fn load(&self) -> Result<Option<CopyState>, CopyError> {
        if self.left_unfinished()? {
            drop(self.lock()?);
        }
        self.recorded()
    }

    /// Whether a pull has begun to replace the copy and not ended: it still
    /// works, or was interrupted.
    fn left_unfinished(&self) -> Result<bool, CopyError> {
        self.replacement
            .try_exists()
            .map_err(|source| io("read", &self.replacement, source))
    }

    /// The copy's state as its file has it.
    fn recorded(&self) -> Result<Option<CopyState>, CopyError> {
        self.ensure_own()?;
        let data = match bounded_read(&self.state, STATE_MAX_BYTES) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(io("read", &self.state, source)),
        };
        self.decoded(data).map(Some)
    }

    /// The configs that were installed when the files here were last
    /// compared, for completion: nothing is waited for, finished or written, and a copy that
    /// cannot be read has none.
    pub fn known_configs(&self) -> Vec<ConfigName> {
        let state = self.recorded().ok().flatten();
        state.map_or_else(Vec::new, |state| state.installed.into_keys().collect())
    }

    /// The state in the bytes of a state file.
    fn decoded(&self, data: Vec<u8>) -> Result<CopyState, CopyError> {
        let text = String::from_utf8(data).map_err(|_| self.invalid("not UTF-8"))?;
        let decode = |error: toml::de::Error| self.invalid(error.message().to_owned());
        let probe: SchemaProbe = toml::from_str(&text).map_err(decode)?;
        let state = match probe.schema {
            STATE_SCHEMA => {
                let document: StateDocument = toml::from_str(&text).map_err(decode)?;
                CopyState {
                    installation: document.installation,
                    installed: document.installed,
                    pushed: None,
                    old_settings: document.settings,
                }
            }
            PUSHED_SCHEMA => {
                let document: PushedDocument = toml::from_str(&text).map_err(decode)?;
                CopyState {
                    installation: document.installation,
                    installed: document.pushed,
                    pushed: document.base,
                    old_settings: document.settings,
                }
            }
            other => {
                return Err(self.invalid(format!(
                    "schema {other} is not supported; move the files away and pull them again"
                )));
            }
        };
        if state.installation != self.installation {
            return Err(CopyError::Foreign {
                path: self.files.clone(),
                state: self.state.clone(),
                found: state.installation,
                wanted: Box::new(self.of_installation()),
            });
        }
        Ok(state)
    }

    /// The copy of `installation`, refused for another one.
    pub fn of(&self, installation: InstallationId) -> Result<&Self, CopyError> {
        if self.installation == installation {
            return Ok(self);
        }
        Err(CopyError::OtherInstallation {
            path: self.files.clone(),
            copy: self.installation,
            installation,
        })
    }

    /// Hold the copy's lock until the answer is dropped; only through it
    /// does vsd write the copy. Every change of the state file is made
    /// under it, by reading the file again first, so two commands never
    /// overwrite each other's change. The lock is a file of its own,
    /// because the state file is replaced, not rewritten. What an
    /// interrupted pull left is finished before anything else is done.
    fn lock(&self) -> Result<Locked<'_>, CopyError> {
        self.ensure_own()?;
        let staging = self.staging()?;
        private_files::create_dir(&self.files)
            .map_err(|source| io("create", &self.files, source))?;
        let path = self.state.with_extension("lock");
        let lock = private_files::lock(&path).map_err(|source| io("lock", &path, source))?;
        let copy = Locked {
            copy: self,
            staging,
            _lock: lock,
        };
        copy.recover()?;
        Ok(copy)
    }

    /// Where files are written before they are put in place, and what an
    /// upload is read from (D28): never among the copy's files, which are
    /// all configs, nor in a shared temporary directory, since they hold
    /// secrets.
    pub(crate) fn staging(&self) -> Result<Staging, CopyError> {
        staging(&self.root).map_err(|source| {
            io(
                "create",
                &Edition::current().private(&self.root).join("tmp"),
                source,
            )
        })
    }

    /// Put a file here that is not here yet: `bytes` are the server's own, or
    /// an example's. `false` when there is one; it stays.
    pub fn start(
        &self,
        name: &ConfigName,
        bytes: &[u8],
        server: &Installed,
    ) -> Result<bool, CopyError> {
        let copy = self.lock()?;
        let mut state = self.current(server)?;
        let written = copy.create_file(&self.path(name), bytes)?;
        if written {
            state.compared_with(name, server);
        }
        copy.store(&state)?;
        Ok(written)
    }

    /// The state as it is now, settled against `server`.
    fn current(&self, server: &Installed) -> Result<CopyState, CopyError> {
        let state = self.recorded()?;
        let state = state.unwrap_or_else(|| CopyState::new(self.installation));
        Ok(state.settled(server))
    }

    /// Remember which installed file `name` was made from while an editor has
    /// it open.
    pub fn opened(&self, name: &ConfigName) -> Result<Opened, CopyError> {
        let from = self
            .load()?
            .and_then(|state| state.installed.get(name).copied());
        let name = name.clone();
        Ok(Opened { name, from })
    }

    /// Whether the text an editor saved was made from the file that is
    /// compared with. After another command replaced that file meanwhile it
    /// was not: the edit then counts as made on the older one, so it does not
    /// undo what the server has.
    pub fn closed(&self, opened: &Opened) -> Result<(), CopyError> {
        let copy = self.lock()?;
        // As it is recorded: what the server had when the editor opened says
        // nothing about now.
        let state = self.recorded()?;
        let mut state = state.unwrap_or_else(|| CopyState::new(self.installation));
        let present = self.read()?;
        let saved = present.get(&opened.name).map(|bytes| Digest::of(bytes));
        let from = state.installed.get(&opened.name).copied();
        if from == opened.from || saved == from {
            return Ok(());
        }
        match opened.from {
            Some(from) => state.installed.insert(opened.name.clone(), from),
            None => state.installed.remove(&opened.name),
        };
        copy.store(&state)?;
        Err(CopyError::ReplacedWhileEdited {
            copy: Box::new(self.of_installation()),
            file: opened.name.clone(),
        })
    }

    fn retire_old_settings(&self, state: &CopyState) -> Result<(), CopyError> {
        old_settings::retire(&self.old_settings, &self.name, state.old_settings)
    }

    /// How the files here stand to the installed ones; `None` without any.
    /// Looked at under the lock, so a pull in another terminal never shows as
    /// edits. Nothing is changed.
    pub fn look(&self, server: &Installed) -> Result<Option<Standing>, CopyError> {
        if self.load()?.is_none() {
            return Ok(None);
        }
        let _copy = self.lock()?;
        let Some(state) = self.recorded()? else {
            return Ok(None);
        };
        self.retire_old_settings(&state)?;
        let state = state.settled(server);
        Ok(Some(Standing::of(&state, &self.read()?, server)))
    }

    /// Bring the files without an edit to what is installed, and answer how
    /// all of them stood. Edits stay as they are.
    pub fn refresh(&self, server: &Installed) -> Result<Option<Standing>, CopyError> {
        if self.load()?.is_none() {
            return Ok(None);
        }
        let copy = self.lock()?;
        let Some(recorded) = self.recorded()? else {
            return Ok(None);
        };
        self.retire_old_settings(&recorded)?;
        let mut state = recorded.clone().settled(server);
        let present = self.read()?;
        let standing = Standing::of(&state, &present, server);
        let mut files = present.clone();
        for name in &standing.behind {
            match server.files.get(name) {
                Some(bytes) => files.insert(name.clone(), bytes.clone()),
                None => files.remove(name),
            };
        }
        let edits = standing.edits();
        let names: BTreeSet<ConfigName> = present
            .keys()
            .chain(state.installed.keys())
            .cloned()
            .collect();
        for name in names.iter().filter(|name| !edits.contains(name)) {
            state.compared_with(name, server);
        }
        if files != present {
            copy.become_these(&present, &files, &state)?;
        } else if state != recorded {
            copy.store(&state)?;
        }
        Ok(Some(standing))
    }

    /// Put files here, over the ones there are. Unless `over_edits`, an edit
    /// among those it would replace is an error that names it, and nothing is
    /// changed; otherwise each such edit is kept once beside the files
    /// ([`LocalCopy::before`]), and the answer names them.
    pub fn take(&self, taking: &Taking, server: &Installed) -> Result<Vec<ConfigName>, CopyError> {
        let copy = self.lock()?;
        let mut state = self.current(server)?;
        if !taking.over_edits {
            self.retire_old_settings(&state)?;
        }
        let present = self.read()?;
        let mut files = present.clone();
        if taking.whole {
            files.clear();
        }
        files.extend(taking.files.clone());
        // A file deleted here is an edit too, which the pull would undo.
        let mut edits = Standing::of(&state, &present, server).edits();
        edits.retain(|name| present.get(name) != files.get(name));
        if !edits.is_empty() && !taking.over_edits {
            return Err(CopyError::Edited {
                copy: Box::new(self.of_installation()),
                files: edits,
            });
        }
        edits.retain(|name| present.contains_key(name));
        for name in &edits {
            private_files::create_dir(&self.before)
                .map_err(|source| io("create", &self.before, source))?;
            let bytes = present.get(name).map_or(&[][..], Vec::as_slice);
            copy.replace_file(&self.before(name), bytes)?;
        }
        if taking.whole {
            state.installed = digests(&server.files);
            state.old_settings = None;
        }
        for name in taking.files.keys() {
            state.compared_with(name, server);
        }
        copy.become_these(&present, &files, &state)?;
        Ok(edits)
    }

    /// Every file of the copy; anything but a regular file with a config
    /// name is refused, so nothing is sent by accident.
    pub fn read(&self) -> Result<BTreeMap<ConfigName, Vec<u8>>, CopyError> {
        self.ensure_own()?;
        let mut files = BTreeMap::new();
        let entries = match fs::read_dir(&self.files) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
            Err(source) => return Err(io("read", &self.files, source)),
        };
        for entry in entries {
            let entry = entry.map_err(|source| io("read", &self.files, source))?;
            let path = entry.path();
            let refused = |reason: &str| CopyError::Invalid {
                path: path.clone(),
                reason: reason.to_owned(),
            };
            let name = entry
                .file_name()
                .into_string()
                .ok()
                .and_then(|name| ConfigName::new(name).ok())
                .ok_or_else(|| refused("not a config name"))?;
            let kind = fs::symlink_metadata(&path).map_err(|source| io("read", &path, source))?;
            if !kind.is_file() {
                return Err(refused("not a regular file"));
            }
            if kind.uid() != rustix::process::getuid().as_raw() {
                return Err(refused("another user owns it"));
            }
            if kind.mode() & 0o022 != 0 {
                return Err(refused("others can write it"));
            }
            let bytes = bounded_read(&path, CONFIG_SET_MAX_BYTES)
                .map_err(|source| io("read", &path, source))?;
            files.insert(name, bytes);
        }
        Ok(files)
    }

    /// The state file of a copy in `state`.
    fn text(&self, state: &CopyState) -> Result<String, CopyError> {
        let document = StateDocument {
            schema: STATE_SCHEMA,
            installation: state.installation,
            settings: state.old_settings,
            installed: state.installed.clone(),
        };
        toml::to_string_pretty(&document)
            .map_err(|error| self.invalid(format!("cannot encode the copy state: {error}")))
    }

    /// The bytes of the state file, if there is one.
    fn state_bytes(&self) -> Result<Option<Vec<u8>>, CopyError> {
        read_if_there(&self.state, STATE_MAX_BYTES)
    }
}

/// The copy with its lock held: the one way vsd writes it.
struct Locked<'a> {
    copy: &'a LocalCopy,
    staging: Staging,
    _lock: fs::File,
}
impl Locked<'_> {
    /// Go from the files `before` to `files` with `state` as one step, also
    /// for a command that is stopped in the middle ([`super::replacement`]).
    fn become_these(
        &self,
        before: &BTreeMap<ConfigName, Vec<u8>>,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        state: &CopyState,
    ) -> Result<(), CopyError> {
        let copy = self.copy;
        let state_before = copy.state_bytes()?;
        let text = copy.text(state)?;
        let replacement = Replacement::new(before, state_before.as_deref(), files, text)
            .map_err(|reason| copy.invalid(reason))?;
        self.replace_all(&replacement).map_err(|error| {
            // Put back the files and the state as they were, the state too:
            // its write can fail after its new file replaced the old one
            // (when the directory is synced), and a new state over old files
            // would show them as edits. A restore that fails too is told
            // after the cause; what is left is then finished by the next
            // command.
            match self.restore(before, state_before.as_deref()) {
                Ok(()) => error,
                Err(restore) => CopyError::Invalid {
                    path: copy.files.clone(),
                    reason: format!(
                        "the files could not be replaced ({error}) nor put back ({restore}); \
                         the next command that uses them finishes the step"
                    ),
                },
            }
        })
    }

    fn store(&self, state: &CopyState) -> Result<(), CopyError> {
        self.replace_file(&self.copy.state, self.copy.text(state)?.as_bytes())
    }

    /// Finish what an interrupted pull left.
    fn recover(&self) -> Result<(), CopyError> {
        let copy = self.copy;
        let Some(left) = Replacement::left(&copy.replacement)? else {
            return Ok(());
        };
        if left.is_of(copy.state_bytes()?.as_deref()) {
            self.finish(&left)
        } else {
            self.put_back(&copy.replacement, None)
        }
    }

    /// Record a replacement, then do it: from the record on it happens as a
    /// whole, by this command or by the next one.
    fn replace_all(&self, replacement: &Replacement) -> Result<(), CopyError> {
        let bytes = replacement
            .encode()
            .map_err(|reason| self.copy.invalid(reason))?;
        self.replace_file(&self.copy.replacement, &bytes)?;
        self.finish(replacement)
    }

    /// Do what is left of a replacement: the files, the state, and last its
    /// record. The settings file of vsd 0.8 goes too: only what
    /// `--discard-local` gives up can still be in it.
    fn finish(&self, replacement: &Replacement) -> Result<(), CopyError> {
        let copy = self.copy;
        if !replacement.is_done(copy.state_bytes()?.as_deref()) {
            self.do_steps(replacement)?;
        }
        self.put_back(&copy.old_settings, None)?;
        match fs::remove_file(&copy.replacement) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(io("remove", &copy.replacement, error));
            }
            Ok(()) | Err(_) => {}
        }
        // The pull is done and has no record to go back by. Should the
        // record come back after a power loss, the next command removes it.
        let parent = copy.replacement.parent().unwrap_or(&copy.root);
        drop(private_files::sync_directory(parent));
        Ok(())
    }

    /// Replace the files, then the state. A file edited since stays. Where
    /// the replacement changes such a file, what it was compared with stays
    /// too: the edit was made on the older file, so it does not undo what the
    /// server has.
    fn do_steps(&self, replacement: &Replacement) -> Result<(), CopyError> {
        let copy = self.copy;
        let present = copy.read()?;
        let mut conflicts = replacement.conflicts(&present);
        for (name, bytes) in replacement.steps(&present) {
            let path = copy.path(name);
            // An editor does not take the lock: look again right before.
            if read_if_there(&path, CONFIG_SET_MAX_BYTES)?.as_ref() == present.get(name) {
                self.put_back(&path, bytes)?;
            } else {
                conflicts.insert(name.clone());
            }
        }
        // A pull that stopped may have renamed a file and not synced it.
        private_files::sync_directory(&copy.files)
            .map_err(|source| io("sync", &copy.files, source))?;
        if conflicts.is_empty() {
            return self.replace_file(&copy.state, replacement.state());
        }
        let mut state = copy.decoded(replacement.state().to_vec())?;
        let recorded = copy.recorded()?;
        let older = recorded.map_or_default(|state| state.installed);
        for name in conflicts {
            match older.get(&name) {
                Some(digest) => state.installed.insert(name, *digest),
                None => state.installed.remove(&name),
            };
        }
        self.store(&state)
    }

    fn replace_file(&self, path: &Path, bytes: &[u8]) -> Result<(), CopyError> {
        private_files::replace(self.staging.path(), path, bytes)
            .map_err(|source| io("write", path, source))
    }

    /// Write `path` with `bytes` unless it is there: a file an editor
    /// created at the same moment is never replaced. `true` when written.
    fn create_file(&self, path: &Path, bytes: &[u8]) -> Result<bool, CopyError> {
        private_files::create(self.staging.path(), path, bytes)
            .map_err(|source| io("write", path, source))
    }

    /// Write `bytes` to `path` again, or remove it when there were none.
    fn put_back(&self, path: &Path, bytes: Option<&[u8]>) -> Result<(), CopyError> {
        match bytes {
            Some(bytes) => self.replace_file(path, bytes),
            None => match fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(io("remove", path, error))
                }
                Ok(()) => {
                    let parent = path.parent().unwrap_or(&self.copy.root);
                    private_files::sync_directory(parent)
                        .map_err(|source| io("sync", parent, source))
                }
                Err(_) => Ok(()),
            },
        }
    }

    /// Put back the files and the state file a pull
    /// found; a file that was not there is removed, and the pull's record.
    fn restore(
        &self,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        state: Option<&[u8]>,
    ) -> Result<(), CopyError> {
        self.write_files(files)?;
        self.put_back(&self.copy.state, state)?;
        self.put_back(&self.copy.replacement, None)
    }

    /// Make `files` the copy's only files. The removals are durable before
    /// a state written later says they happened.
    fn write_files(&self, files: &BTreeMap<ConfigName, Vec<u8>>) -> Result<(), CopyError> {
        let present = self.copy.read()?;
        for name in present.keys().filter(|name| !files.contains_key(*name)) {
            self.put_back(&self.copy.path(name), None)?;
        }
        for (name, bytes) in files {
            self.replace_file(&self.copy.path(name), bytes)?;
        }
        Ok(())
    }
}

/// A file an editor has open, and the installed file it was made from.
#[derive(Clone, Debug)]
pub struct Opened {
    name: ConfigName,
    from: Option<Digest>,
}

/// The bytes of a file, if there is one; one larger than `limit` is
/// refused before it is read into memory.
pub(super) fn read_if_there(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, CopyError> {
    match bounded_read(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io("read", path, source)),
    }
}

/// The digest of every file.
pub fn digests(files: &BTreeMap<ConfigName, Vec<u8>>) -> BTreeMap<ConfigName, Digest> {
    files
        .iter()
        .map(|(name, bytes)| (name.clone(), Digest::of(bytes)))
        .collect()
}

#[cfg(test)]
#[path = "copy_tests.rs"]
mod tests;
