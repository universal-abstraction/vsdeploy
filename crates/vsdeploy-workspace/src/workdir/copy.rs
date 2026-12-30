//! The configuration copy of one Installation in a working copy: the files
//! in the private `.vsd/config/REMOTE/STORE/NAME/` (directories 0700, files
//! 0600), and a state file `NAME.toml` beside it.
//!
//! The state records what a push needs and what tells an unpushed change:
//! the Release the files are for (D31: the copy owns the Release of a push),
//! the Revision the copy is based on (its number is the base a push names,
//! D29) and the digest of each file of that Revision. It stands in for the
//! server Draft, so it is never guessed from another place.
use super::{PrivateError, old_settings, replacement::Replacement, staging};
use crate::{
    edition::Edition,
    private_files::{self, Staging, bounded_read},
    target::{InstallationOn, Target},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    ConfigName, Digest, InstallationId, InstallationName, ReleaseId, ReleaseSequence,
    RevisionNumber, config_set::CONFIG_SET_MAX_BYTES,
};

/// Schema of the state file of a configuration copy.
const STATE_SCHEMA: u32 = 6;
/// Upper bound of a state file.
const STATE_MAX_BYTES: u64 = 1024 * 1024;

/// Why a configuration copy cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error(transparent)]
    Private(#[from] PrivateError),
    /// The command needs a copy that an init or a pull starts.
    #[error("the local copy of {0} does not exist yet")]
    Missing(InstallationOn),
    #[error("{}: {reason}", path.display())]
    Invalid { path: PathBuf, reason: String },
    #[error(
        "{} is the copy of Installation {found}, which had this name before; move it away \
         together with {} to start a copy of {wanted}",
        path.display(),
        state.display()
    )]
    Foreign {
        path: PathBuf,
        state: PathBuf,
        found: InstallationId,
        wanted: Box<InstallationOn>,
    },
    /// A pull would replace changes no Revision has.
    #[error("the local copy of {copy} has changes that were never pushed ({changed})")]
    Unpushed {
        copy: Box<InstallationOn>,
        changed: LocalChanges,
        /// Whether the copy ever stood on a Revision; one that did not has
        /// only what its examples and an editor put there.
        based: bool,
    },
    /// A pull or another choice of a person came between opening an editor
    /// and the push of what it saved: the saved text may be the old one
    /// (D29).
    #[error(
        "the local copy of {0} was changed by another command while it was edited; nothing was pushed"
    )]
    ChangedWhileEdited(InstallationOn),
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
    /// Every file of the copy is a config; one the Release does not know
    /// (an editor's backup, a config of another Release) is not sent.
    #[error(
        "{} holds files the Release does not declare as configs: {}; move them away and push again",
        directory.display(),
        names(files)
    )]
    Undeclared {
        directory: PathBuf,
        files: Vec<ConfigName>,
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

/// The Revision a copy is based on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Base {
    /// The newest Revision number of the Installation when the copy was
    /// pulled or last pushed: what the next push names (D29).
    pub number: RevisionNumber,
    /// The Release of that Revision.
    pub release: ReleaseId,
}

/// What a copy records besides its files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyState {
    pub installation: InstallationId,
    /// The Release the files are for; a push sends it unless told otherwise.
    pub release: ReleaseId,
    /// The number of that Release when a publish put the copy on it (D31):
    /// a later publish may then move the copy on, an earlier one may not.
    /// `None` when a person chose the Release (init, pull, a push for a
    /// named Release): only a publish sent while the copy was there moves it.
    pub followed: Option<ReleaseSequence>,
    /// How often a person chose the copy's Release (`config init
    /// --release`, a pull, a push for a named Release). An outcome learned
    /// late compares it with the count when its operation was sent, so a
    /// choice made since is kept even when it chose the same Release again.
    pub choices: u64,
    /// `None` for a copy that did not start from a Revision.
    pub base: Option<Base>,
    /// The files of the Revision the copy last pulled or pushed.
    pub pushed: BTreeMap<ConfigName, Digest>,
    /// The settings file of vsd 0.8 as last pulled or pushed, until that
    /// file is gone.
    pub old_settings: Option<Digest>,
}

/// The state file as TOML.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StateDocument {
    schema: u32,
    installation: InstallationId,
    release: ReleaseId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    followed: Option<ReleaseSequence>,
    choices: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<RevisionNumber>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_release: Option<ReleaseId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<Digest>,
    #[serde(default)]
    pushed: BTreeMap<String, Digest>,
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: u32,
}

/// What a copy has that the Revision it is based on does not: config files
/// changed, added or removed, and the Release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalChanges {
    pub files: Vec<ConfigName>,
    /// The copy is for another Release than the Revision it is based on:
    /// what a publish leaves until the next push (the update path, D31).
    pub release: bool,
}
impl LocalChanges {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && !self.release
    }
}
impl std::fmt::Display for LocalChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = self.files.iter().map(ToString::to_string).collect();
        if self.release {
            parts.push("the Release".to_owned());
        }
        f.write_str(&parts.join(", "))
    }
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
            replacement: parent.join(format!("{name}.pull")),
        }
    }

    /// The Installations on `target` the working copy at `root` has a copy
    /// of, by the names of their state files.
    pub(crate) fn names(root: &Path, target: &Target) -> Result<Vec<InstallationName>, CopyError> {
        let parent = directory_of(root, "config", target);
        let entries = match fs::read_dir(&parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(io("read", &parent, source)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let file = entry
                .map_err(|source| io("read", &parent, source))?
                .file_name();
            // No name has a dot, so `web.settings.toml` is none.
            let name = file.to_str().and_then(|name| name.strip_suffix(".toml"));
            names.extend(name.and_then(|name| name.parse::<InstallationName>().ok()));
        }
        names.sort();
        Ok(names)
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
    /// Refuse a pull over changes, if there are any.
    pub(crate) fn no_changes(
        &self,
        state: &CopyState,
        changed: LocalChanges,
    ) -> Result<(), CopyError> {
        if changed.is_empty() {
            return Ok(());
        }
        Err(CopyError::Unpushed {
            copy: Box::new(self.of_installation()),
            changed,
            based: state.base.is_some(),
        })
    }

    pub(crate) fn changed_while_edited(&self) -> CopyError {
        CopyError::ChangedWhileEdited(self.of_installation())
    }

    /// The directory of the config files.
    pub fn directory(&self) -> &Path {
        &self.files
    }
    pub fn path(&self, name: &ConfigName) -> PathBuf {
        self.files.join(name.as_str())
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

    /// The configs of the Revision the copy last pulled or pushed, for
    /// completion: nothing is waited for, finished or written, and a copy that
    /// cannot be read has none.
    pub fn known_configs(&self) -> Vec<ConfigName> {
        let state = self.recorded().ok().flatten();
        state.map_or_else(Vec::new, |state| state.pushed.into_keys().collect())
    }

    /// The state in the bytes of a state file.
    fn decoded(&self, data: Vec<u8>) -> Result<CopyState, CopyError> {
        let text = String::from_utf8(data).map_err(|_| self.invalid("not UTF-8"))?;
        let decode = |error: toml::de::Error| self.invalid(error.message().to_owned());
        let probe: SchemaProbe = toml::from_str(&text).map_err(decode)?;
        if probe.schema != STATE_SCHEMA {
            return Err(self.invalid(format!(
                "schema {} is not supported; delete it and pull the configuration again",
                probe.schema
            )));
        }
        let document: StateDocument = toml::from_str(&text).map_err(decode)?;
        if document.installation != self.installation {
            return Err(CopyError::Foreign {
                path: self.files.clone(),
                state: self.state.clone(),
                found: document.installation,
                wanted: Box::new(self.of_installation()),
            });
        }
        let base = match (document.base, document.base_release) {
            (Some(number), Some(release)) => Some(Base { number, release }),
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => {
                return Err(self.invalid("base and base_release come together"));
            }
        };
        let pushed = document
            .pushed
            .into_iter()
            .map(|(name, digest)| Ok((ConfigName::new(name)?, digest)))
            .collect::<Result<_, vsdeploy_domain::ValueError>>()
            .map_err(|error| self.invalid(error.to_string()))?;
        Ok(CopyState {
            installation: document.installation,
            release: document.release,
            followed: document.followed,
            choices: document.choices,
            base,
            pushed,
            old_settings: document.settings,
        })
    }

    /// The state of a copy that must exist.
    pub fn state(&self) -> Result<CopyState, CopyError> {
        self.load()?
            .ok_or_else(|| CopyError::Missing(self.of_installation()))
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

    /// Refuse `files` of the copy that a Release with these configs does
    /// not declare: before a push uploads them, not after.
    pub(crate) fn declared<'f, Config>(
        &self,
        files: impl Iterator<Item = &'f ConfigName>,
        configs: &BTreeMap<ConfigName, Config>,
    ) -> Result<(), CopyError> {
        let undeclared: Vec<_> = files
            .filter(|name| !configs.contains_key(*name))
            .cloned()
            .collect();
        if undeclared.is_empty() {
            return Ok(());
        }
        Err(CopyError::Undeclared {
            directory: self.files.clone(),
            files: undeclared,
        })
    }

    /// The state and the files of a copy that must exist, as
    /// one version: read under the copy's lock, so a pull cannot change the
    /// copy between them and a push never pairs one base with other files.
    pub fn snapshot(&self) -> Result<Snapshot, CopyError> {
        self.state()?;
        let _copy = self.lock()?;
        let state = self.state()?;
        let files = self.read()?;
        self.retire_old_settings(&state)?;
        Ok(Snapshot { state, files })
    }

    /// Hold the copy's lock until the answer is dropped; only through it
    /// does vsd write the copy. Every change of the state file is made
    /// under it, by reading the file again first: an outcome learned by
    /// another command (D33) and a pull or an init in this one never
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

    /// Change the state of a copy that exists, as it is now: lock, read
    /// again, let `change` decide, write if it says so. `None` without a
    /// copy, which stays without one.
    fn update<T>(
        &self,
        change: impl FnOnce(&mut CopyState) -> (T, bool),
    ) -> Result<Option<T>, CopyError> {
        // Only a state file known to be missing means no copy: one that
        // cannot be looked at is an error, so an outcome's effect is kept
        // for a later command instead of being settled as `NoCopy`.
        if !self
            .state
            .try_exists()
            .map_err(|source| io("read", &self.state, source))?
            && !self.left_unfinished()?
        {
            return Ok(None);
        }
        let copy = self.lock()?;
        let Some(mut state) = self.recorded()? else {
            return Ok(None);
        };
        let (answer, changed) = change(&mut state);
        if changed {
            copy.store(&state)?;
        }
        Ok(Some(answer))
    }

    /// Start or complete the copy from the examples of `release` under its
    /// lock: the end of `config init` and `config edit`, which read the
    /// state and fetched the examples before. The Release the copy is
    /// settled on is `chosen`, a person's choice even when the copy is
    /// already on it; else the copy's own, also one a pull made meanwhile;
    /// else `initial`'s. When that is not `release`, nothing is written and
    /// the answer names the Release whose examples are needed: examples
    /// only go into a copy of their own Release. Files the copy has are
    /// never replaced; what another command recorded in the state stays.
    pub fn start<'f>(
        &self,
        initial: &CopyState,
        chosen: Option<ReleaseId>,
        release: ReleaseId,
        examples: impl IntoIterator<Item = (&'f ConfigName, &'f [u8])>,
    ) -> Result<Started, CopyError> {
        let copy = self.lock()?;
        let current = self.recorded()?;
        let settled = chosen
            .or_else(|| current.as_ref().map(|state| state.release))
            .unwrap_or(initial.release);
        if settled != release {
            return Ok(Started::OnRelease(settled));
        }
        let mut written = Vec::new();
        for (name, bytes) in examples {
            if copy.create_file(&self.path(name), bytes)? {
                written.push(name.clone());
            }
        }
        let state = match current {
            None => {
                copy.store(initial)?;
                initial.clone()
            }
            Some(mut state) => {
                if let Some(release) = chosen {
                    // A person's choice: no outcome of an operation sent
                    // before it moves the copy.
                    state.release = release;
                    state.followed = None;
                    state.choices += 1;
                    copy.store(&state)?;
                }
                state
            }
        };
        Ok(Started::Done { state, written })
    }

    fn retire_old_settings(&self, state: &CopyState) -> Result<(), CopyError> {
        old_settings::retire(&self.old_settings, &self.name, state.old_settings)
    }

    /// What differs from the Revision the copy is based on.
    fn changes(&self, state: &CopyState) -> Result<LocalChanges, CopyError> {
        Ok(LocalChanges {
            files: unpushed(&self.read()?, &state.pushed),
            release: state.base.is_some_and(|base| base.release != state.release),
        })
    }

    /// The copy's state with what differs from the Revision it is based on;
    /// `None` without a copy. Looked at under the copy's lock, so a pull in
    /// another terminal never shows as changes.
    pub fn look(&self) -> Result<Option<(CopyState, LocalChanges)>, CopyError> {
        if self.load()?.is_none() {
            return Ok(None);
        }
        let _copy = self.lock()?;
        let Some(state) = self.recorded()? else {
            return Ok(None);
        };
        self.retire_old_settings(&state)?;
        let changes = self.changes(&state)?;
        Ok(Some((state, changes)))
    }

    /// What the copy has that was not pushed; nothing without a copy (D30:
    /// the copy is the one configuration state a machine keeps).
    pub fn unpushed(&self) -> Result<LocalChanges, CopyError> {
        Ok(self
            .look()?
            .map_or_else(LocalChanges::default, |(_, changes)| changes))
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

    /// Replace the copy with the files of a Revision and stand on it: what a
    /// pull does once it has the bytes. Files and state change under the copy's lock, so two pulls never leave the
    /// files of one Revision with the state of another. Unless
    /// `discard_local`, changes that were never pushed are looked for again
    /// under the lock and refuse the pull, whatever a look before it found.
    pub fn replace(
        &self,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        base: Base,
        discard_local: bool,
    ) -> Result<(), CopyError> {
        let copy = self.lock()?;
        let current = self.recorded()?;
        if !discard_local && let Some(state) = &current {
            self.retire_old_settings(state)?;
            self.no_changes(state, self.changes(state)?)?;
        }
        // A pull chooses what the copy holds, its Release with it.
        let choices = current.map_or(0, |state| state.choices) + 1;
        let before = self.read()?;
        let state_before = self.state_bytes()?;
        let state = CopyState {
            installation: self.installation,
            release: base.release,
            followed: None,
            choices,
            base: Some(base),
            pushed: digests(files),
            old_settings: None,
        };
        let replacement =
            Replacement::new(&before, state_before.as_deref(), files, self.text(&state)?)
                .map_err(|reason| self.invalid(reason))?;
        copy.replace_all(&replacement).map_err(|error| {
            // Put back the files and the state as they were, the state too: its write can fail after its new file replaced
            // the old one (when the directory is synced), and a new state
            // over old files would show the old pushed files as changes. A
            // restore that fails too is told after the cause; what is left
            // of the pull is then finished by the next command.
            match copy.restore(&before, state_before.as_deref()) {
                Ok(()) => error,
                Err(restore) => CopyError::Invalid {
                    path: self.files.clone(),
                    reason: format!(
                        "a pull failed ({error}) and the copy could not be put back \
                         ({restore}); the next command that uses the copy finishes the pull"
                    ),
                },
            }
        })
    }

    /// The state file of a copy in `state`.
    fn text(&self, state: &CopyState) -> Result<String, CopyError> {
        let document = StateDocument {
            schema: STATE_SCHEMA,
            installation: state.installation,
            release: state.release,
            followed: state.followed,
            choices: state.choices,
            base: state.base.map(|base| base.number),
            base_release: state.base.map(|base| base.release),
            settings: state.old_settings,
            pushed: state
                .pushed
                .iter()
                .map(|(name, digest)| (name.as_str().to_owned(), *digest))
                .collect(),
        };
        toml::to_string_pretty(&document)
            .map_err(|error| self.invalid(format!("cannot encode the copy state: {error}")))
    }

    /// The bytes of the state file, if there is one.
    fn state_bytes(&self) -> Result<Option<Vec<u8>>, CopyError> {
        read_if_there(&self.state, STATE_MAX_BYTES)
    }

    /// Stand on the Revision a push created, if the copy still stands on
    /// the base that push named (D33). The copy's Release changes only when
    /// the push was sent for another Release than the copy's own (`config
    /// push --release`) and the copy is still for the Release it was for
    /// then, with no choice of a person since: a Release chosen since, by a
    /// person or by a publish, stays (also one left and chosen again), and
    /// the copy then has that as a change that was not pushed.
    pub fn pushed(&self, sent: &Sent, number: RevisionNumber) -> Result<Took, CopyError> {
        let base = Base {
            number,
            release: sent.release,
        };
        let took = self.update(|state| {
            if state.base == Some(base) {
                return (Took::Before, false);
            }
            if state.base.map(|base| base.number) != sent.base {
                return (Took::MovedOn, false);
            }
            state.base = Some(base);
            if Placement::of(state) == sent.copy && state.release != sent.release {
                state.release = sent.release;
                state.followed = None;
                state.choices += 1;
            }
            state.pushed.clone_from(&sent.files);
            (Took::Now, true)
        })?;
        Ok(took.unwrap_or(Took::NoCopy))
    }

    /// Take back what [`LocalCopy::pushed`] did for Revision `number`, which
    /// was removed again: the copy stands where it stood `before`. A Release
    /// chosen since, by a person or by a publish, stays.
    pub fn unmade(&self, before: &CopyState, number: RevisionNumber) -> Result<(), CopyError> {
        self.update(|state| {
            let Some(made) = state.base.filter(|base| base.number == number) else {
                return ((), false);
            };
            let counted = before.choices + u64::from(made.release != before.release);
            if state.release == made.release && state.choices == counted {
                state.release = before.release;
                state.followed = before.followed;
            }
            state.base = before.base;
            state.pushed.clone_from(&before.pushed);
            ((), true)
        })
        .map(drop)
    }

    /// Make the copy's files be for a published Release: what a publish
    /// does to the copy a person works on (D31). `from` is where the copy
    /// was when the publish was sent. The copy moves only forward and never
    /// against a person's choice: a copy a publish put where it is moves to
    /// a later publish only; a copy a person put where it is moves only if
    /// no person chose since, so it is still for `from.release` and that is
    /// not a choice made again. The base stays, so the copy then has a
    /// change that was not pushed.
    pub fn follow(
        &self,
        from: &Placement,
        release: ReleaseId,
        number: ReleaseSequence,
    ) -> Result<Took, CopyError> {
        let took = self.update(|state| {
            if state.release == release {
                return (Took::Before, false);
            }
            let moves = match state.followed {
                // Only a later publish, and only one sent since the last
                // choice of a person: publishes never count as choices.
                Some(current) => number > current && state.choices == from.choices,
                None => state.release == from.release && state.choices == from.choices,
            };
            if !moves {
                return (Took::MovedOn, false);
            }
            state.release = release;
            state.followed = Some(number);
            (Took::Now, true)
        })?;
        Ok(took.unwrap_or(Took::NoCopy))
    }
}

/// The copy with its lock held: the one way vsd writes it.
struct Locked<'a> {
    copy: &'a LocalCopy,
    staging: Staging,
    _lock: fs::File,
}
impl Locked<'_> {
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
    /// the replacement changes such a file, the copy keeps its base: the edit
    /// was made on the older file, so a push of it is refused as stale and
    /// does not undo what the server has.
    fn do_steps(&self, replacement: &Replacement) -> Result<(), CopyError> {
        let copy = self.copy;
        let present = copy.read()?;
        let mut conflict = replacement.conflicts(&present);
        for (name, bytes) in replacement.steps(&present) {
            let path = copy.path(name);
            // An editor does not take the lock: look again right before.
            if read_if_there(&path, CONFIG_SET_MAX_BYTES)?.as_ref() == present.get(name) {
                self.put_back(&path, bytes)?;
            } else {
                conflict = true;
            }
        }
        // A pull that stopped may have renamed a file and not synced it.
        private_files::sync_directory(&copy.files)
            .map_err(|source| io("sync", &copy.files, source))?;
        if !conflict {
            return self.replace_file(&copy.state, replacement.state());
        }
        let base = copy.recorded()?.and_then(|state| state.base);
        let new = copy.decoded(replacement.state().to_vec())?;
        self.store(&CopyState { base, ..new })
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

/// A copy as one version, for a push.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub state: CopyState,
    pub files: BTreeMap<ConfigName, Vec<u8>>,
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

/// How `config init` or `config edit` ended under the copy's lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    /// The copy is on the examples' Release: the state it has now and the
    /// example files written because it did not have them.
    Done {
        state: CopyState,
        written: Vec<ConfigName>,
    },
    /// The copy is settled on another Release, whose examples are needed.
    OnRelease(ReleaseId),
}

/// What became of a change an operation's outcome makes to a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Took {
    /// The copy was changed.
    Now,
    /// It had been changed by this outcome before: learning an outcome
    /// again changes nothing.
    Before,
    /// The copy moved on since the operation was sent (pulled, pushed
    /// again, put on another Release): it is left as it is.
    MovedOn,
    /// There is no copy any more.
    NoCopy,
}

/// Where a copy was when an operation was sent from it: its Release, how
/// it got there and how many choices a person had made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub release: ReleaseId,
    pub followed: Option<ReleaseSequence>,
    pub choices: u64,
}
impl Placement {
    pub fn of(state: &CopyState) -> Self {
        Self {
            release: state.release,
            followed: state.followed,
            choices: state.choices,
        }
    }
}

/// What a push sent from a copy: the base it named and what the copy then
/// holds. A ticket of an older vsd may say more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub base: Option<RevisionNumber>,
    /// The Release the push was sent for.
    pub release: ReleaseId,
    /// Where the copy was then; its Release differs from `release` when the
    /// push named another one.
    pub copy: Placement,
    pub files: BTreeMap<ConfigName, Digest>,
}

/// Files of the copy that differ from the last pulled or pushed Revision
/// (changed, added or removed).
fn unpushed(
    present: &BTreeMap<ConfigName, Vec<u8>>,
    pushed: &BTreeMap<ConfigName, Digest>,
) -> Vec<ConfigName> {
    let current = digests(present);
    current
        .keys()
        .chain(pushed.keys())
        .filter(|name| current.get(*name) != pushed.get(*name))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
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
