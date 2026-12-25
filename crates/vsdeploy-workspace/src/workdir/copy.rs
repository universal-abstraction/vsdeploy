//! The configuration copy of one Installation in a working copy: the files
//! in the private `.vsd/config/REMOTE/STORE/NAME/` (directories 0700, files
//! 0600), a state file `NAME.toml` beside it, and the Installation's
//! settings (published ports) in `NAME.settings.toml`, which go with every
//! push.
//!
//! The state records what a push needs and what tells an unpushed change:
//! the Release the files are for (D31: the copy owns the Release of a push),
//! the Revision the copy is based on (its number is the base a push names,
//! D29) and the digest of each file of that Revision. It stands in for the
//! server Draft, so it is never guessed from another place.
use super::{PrivateError, settings_file, staging};
use crate::{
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
    RevisionNumber, config_set::CONFIG_SET_MAX_BYTES, settings::InstallationSettings,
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
         together with {} and {} to start a copy of {wanted}",
        path.display(),
        state.display(),
        settings.display()
    )]
    Foreign {
        path: PathBuf,
        state: PathBuf,
        settings: PathBuf,
        found: InstallationId,
        wanted: Box<InstallationOn>,
    },
    /// A pull would replace changes no Revision has.
    #[error("the local copy of {copy} has changes that were never pushed ({changed})")]
    Unpushed {
        copy: Box<InstallationOn>,
        changed: LocalChanges,
    },
    /// A pull or another choice of a person came between opening an editor
    /// and the push of what it saved: the saved text may be the old one
    /// (D29).
    #[error(
        "the local copy of {0} was changed by another command while it was edited; nothing was pushed"
    )]
    ChangedWhileEdited(InstallationOn),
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

/// Where the copies of a Target's Installations are.
fn directory_of(root: &Path, target: &Target) -> PathBuf {
    root.join(".vsd/config")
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
    /// The settings file as last pulled or pushed.
    pub settings: Option<Digest>,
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
/// changed, added or removed, the settings file, and the Release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalChanges {
    pub files: Vec<ConfigName>,
    pub settings: bool,
    /// The copy is for another Release than the Revision it is based on:
    /// what a publish leaves until the next push (the update path, D31).
    pub release: bool,
}
impl LocalChanges {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && !self.settings && !self.release
    }
}
impl std::fmt::Display for LocalChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = self.files.iter().map(ToString::to_string).collect();
        if self.settings {
            parts.push("the settings".to_owned());
        }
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
    settings: PathBuf,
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
        let parent = directory_of(root, target);
        Self {
            root: root.to_path_buf(),
            target: target.clone(),
            installation,
            name: name.clone(),
            files: parent.join(name.as_str()),
            state: parent.join(format!("{name}.toml")),
            settings: parent.join(format!("{name}.settings.toml")),
        }
    }

    /// The Installations on `target` the working copy at `root` has a copy
    /// of, by the names of their state files.
    pub(crate) fn names(root: &Path, target: &Target) -> Result<Vec<InstallationName>, CopyError> {
        let parent = directory_of(root, target);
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
    /// directory down to the copy, and its state and settings files, must
    /// be real (no symbolic link), owned by the user and writable by no one
    /// else, so nothing can be put in place of what was checked. `.vsd/` itself is
    /// checked by [`super::WorkingCopy::copy`]; this covers what another
    /// account left inside before it was made private.
    fn ensure_own(&self) -> Result<(), CopyError> {
        let me = rustix::process::getuid().as_raw();
        let parent = self.state.parent().unwrap_or(&self.root);
        let config = self.root.join(".vsd/config");
        let mut paths: Vec<(&Path, bool)> = parent
            .ancestors()
            .take_while(|path| path.starts_with(&config))
            .map(|path| (path, true))
            .collect();
        paths.push((&self.files, true));
        paths.push((&self.state, false));
        paths.push((&self.settings, false));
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
    pub(crate) fn of_installation(&self) -> InstallationOn {
        InstallationOn {
            target: self.target.clone(),
            name: self.name.clone(),
        }
    }
    pub(crate) fn never_pushed(&self, changed: LocalChanges) -> CopyError {
        CopyError::Unpushed {
            copy: Box::new(self.of_installation()),
            changed,
        }
    }

    pub(crate) fn changed_while_edited(&self) -> CopyError {
        CopyError::ChangedWhileEdited(self.of_installation())
    }

    /// The directory of the config files.
    pub fn directory(&self) -> &Path {
        &self.files
    }
    /// The settings file (published ports).
    pub fn settings_path(&self) -> &Path {
        &self.settings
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

    /// The copy's state; `None` when there is no copy yet.
    pub fn load(&self) -> Result<Option<CopyState>, CopyError> {
        self.ensure_own()?;
        let data = match bounded_read(&self.state, STATE_MAX_BYTES) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(io("read", &self.state, source)),
        };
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
                settings: self.settings.clone(),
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
        Ok(Some(CopyState {
            installation: document.installation,
            release: document.release,
            followed: document.followed,
            choices: document.choices,
            base,
            pushed,
            settings: document.settings,
        }))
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

    /// The state, the files and the settings of a copy that must exist, as
    /// one version: read under the copy's lock, so a pull cannot change the
    /// copy between them and a push never pairs one base with other files.
    pub fn snapshot(&self) -> Result<Snapshot, CopyError> {
        self.state()?;
        let _copy = self.lock()?;
        let state = self.state()?;
        let files = self.read()?;
        let (settings, settings_digest) = self.settings()?;
        Ok(Snapshot {
            state,
            files,
            settings,
            settings_digest,
        })
    }

    /// Hold the copy's lock until the answer is dropped; only through it
    /// does vsd write the copy. Every change of the state file is made
    /// under it, by reading the file again first: an outcome learned by
    /// another command (D33) and a pull or an init in this one never
    /// overwrite each other's change. The lock is a file of its own,
    /// because the state file is replaced, not rewritten.
    fn lock(&self) -> Result<Locked<'_>, CopyError> {
        self.ensure_own()?;
        let staging = self.staging()?;
        private_files::create_dir(&self.files)
            .map_err(|source| io("create", &self.files, source))?;
        let path = self.state.with_extension("lock");
        let lock = private_files::lock(&path).map_err(|source| io("lock", &path, source))?;
        Ok(Locked {
            copy: self,
            staging,
            _lock: lock,
        })
    }

    /// Where files are written before they are put in place, and what an
    /// upload is read from (D28): never among the copy's files, which are
    /// all configs, nor in a shared temporary directory, since they hold
    /// secrets.
    pub(crate) fn staging(&self) -> Result<Staging, CopyError> {
        staging(&self.root).map_err(|source| io("create", &self.root.join(".vsd/tmp"), source))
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
        {
            return Ok(None);
        }
        let copy = self.lock()?;
        let Some(mut state) = self.load()? else {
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
        let current = self.load()?;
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

    /// The digest of the settings file, if there is one.
    fn settings_digest(&self) -> Result<Option<Digest>, CopyError> {
        Ok(self.settings_bytes()?.map(|bytes| Digest::of(&bytes)))
    }

    /// The settings as they are in the file, with the digest of the very
    /// bytes read, so what is sent and what is recorded are one version.
    pub fn settings(&self) -> Result<(InstallationSettings, Option<Digest>), CopyError> {
        self.ensure_own()?;
        settings_file::read_digested(&self.settings).map_err(|reason| CopyError::Invalid {
            path: self.settings.clone(),
            reason,
        })
    }

    /// What differs from the Revision the copy is based on.
    fn changes(&self, state: &CopyState) -> Result<LocalChanges, CopyError> {
        Ok(LocalChanges {
            files: unpushed(&self.read()?, &state.pushed),
            settings: self.settings_digest()? != state.settings,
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
        let Some(state) = self.load()? else {
            return Ok(None);
        };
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

    /// Start the settings file from its template unless it exists, also
    /// when a pull writes it at the same moment.
    pub fn ensure_settings(&self) -> Result<(), CopyError> {
        if self.settings.exists() {
            return Ok(());
        }
        self.lock()?
            .create_file(&self.settings, settings_file::TEMPLATE.as_bytes())
            .map(drop)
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

    /// Replace the copy with the files and settings of a Revision and stand
    /// on it: what a pull does once it has the bytes. Files, settings and
    /// state change under the copy's lock, so two pulls never leave the
    /// files of one Revision with the state of another. Unless
    /// `discard_local`, changes that were never pushed are looked for again
    /// under the lock and refuse the pull, whatever a look before it found.
    pub fn replace(
        &self,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        settings: &InstallationSettings,
        base: Base,
        discard_local: bool,
    ) -> Result<(), CopyError> {
        let copy = self.lock()?;
        let current = self.load()?;
        if !discard_local && let Some(state) = &current {
            let changed = self.changes(state)?;
            if !changed.is_empty() {
                return Err(self.never_pushed(changed));
            }
        }
        // A pull chooses what the copy holds, its Release with it.
        let choices = current.map_or(0, |state| state.choices) + 1;
        let before = self.read()?;
        let settings_before = self.settings_bytes()?;
        let state_before = self.state_bytes()?;
        // The baseline is the text written, not a second read of the file.
        let rendered = settings_file::render(settings);
        let state = CopyState {
            installation: self.installation,
            release: base.release,
            followed: None,
            choices,
            base: Some(base),
            pushed: digests(files),
            settings: Some(Digest::of(rendered.as_bytes())),
        };
        let replaced = copy.write_all(files, &rendered, &state);
        if let Err(error) = replaced {
            // Put back the files, the settings and the state as they were,
            // the state too: its write can fail after its new file replaced
            // the old one (when the directory is synced), and a new state
            // over old files would show the old pushed files as changes. A
            // restore that fails too is told after the cause.
            let restored =
                copy.restore(&before, settings_before.as_deref(), state_before.as_deref());
            return Err(match restored {
                Ok(()) => error,
                Err(restore) => CopyError::Invalid {
                    path: self.files.clone(),
                    reason: format!(
                        "a pull failed ({error}) and the copy could not be put back \
                         ({restore}); pull again with --discard-local"
                    ),
                },
            });
        }
        Ok(())
    }

    /// The bytes of the settings file, if there is one.
    fn settings_bytes(&self) -> Result<Option<Vec<u8>>, CopyError> {
        self.ensure_own()?;
        read_if_there(&self.settings, settings_file::MAX_BYTES)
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
            state.settings = sent.settings;
            (Took::Now, true)
        })?;
        Ok(took.unwrap_or(Took::NoCopy))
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
        let document = StateDocument {
            schema: STATE_SCHEMA,
            installation: state.installation,
            release: state.release,
            followed: state.followed,
            choices: state.choices,
            base: state.base.map(|base| base.number),
            base_release: state.base.map(|base| base.release),
            settings: state.settings,
            pushed: state
                .pushed
                .iter()
                .map(|(name, digest)| (name.as_str().to_owned(), *digest))
                .collect(),
        };
        let text = toml::to_string_pretty(&document).map_err(|error| {
            self.copy
                .invalid(format!("cannot encode the copy state: {error}"))
        })?;
        self.replace_file(&self.copy.state, text.as_bytes())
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
                Ok(()) | Err(_) => Ok(()),
            },
        }
    }

    /// The files, then the settings, then the state of a pull.
    fn write_all(
        &self,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        settings: &str,
        state: &CopyState,
    ) -> Result<(), CopyError> {
        self.write_files(files)?;
        self.replace_file(&self.copy.settings, settings.as_bytes())?;
        self.store(state)
    }

    /// Put back the files, the settings file and the state file a pull
    /// found; a file that was not there is removed.
    fn restore(
        &self,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        settings: Option<&[u8]>,
        state: Option<&[u8]>,
    ) -> Result<(), CopyError> {
        self.write_files(files)?;
        self.put_back(&self.copy.settings, settings)?;
        self.put_back(&self.copy.state, state)
    }

    /// Make `files` the copy's only files. The removals are durable before
    /// a state written later says they happened.
    fn write_files(&self, files: &BTreeMap<ConfigName, Vec<u8>>) -> Result<(), CopyError> {
        let directory = &self.copy.files;
        let present = self.copy.read()?;
        let extra: Vec<_> = present
            .keys()
            .filter(|name| !files.contains_key(*name))
            .collect();
        for name in &extra {
            let path = self.copy.path(name);
            fs::remove_file(&path).map_err(|source| io("remove", &path, source))?;
        }
        if !extra.is_empty() {
            private_files::sync_directory(directory)
                .map_err(|source| io("sync", directory, source))?;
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
    pub settings: InstallationSettings,
    /// The digest of the settings file's bytes read, if there is one.
    pub settings_digest: Option<Digest>,
}

/// The bytes of a file, if there is one; one larger than `limit` is
/// refused before it is read into memory.
fn read_if_there(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, CopyError> {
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
/// holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub base: Option<RevisionNumber>,
    /// The Release the push was sent for.
    pub release: ReleaseId,
    /// Where the copy was then; its Release differs from `release` when the
    /// push named another one.
    pub copy: Placement,
    pub files: BTreeMap<ConfigName, Digest>,
    pub settings: Option<Digest>,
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
