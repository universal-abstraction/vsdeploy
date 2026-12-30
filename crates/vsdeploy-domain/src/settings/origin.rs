//! Where the settings of an Installation come from between its Revisions:
//! the values it starts with, and what a settings file delivered. Both are
//! the Installation's and not a Revision's: a rollback repeats a Revision,
//! and must not make an old file look new. Only a Revision nobody switched to
//! keeps its own state beside the Installation's: what it brings is true once
//! it is switched to.
use super::{
    DeclaredSettings, InstallationSettings, Setting, SettingKey, SettingsChange, change::same,
};
use crate::{
    id::RevisionId, manifest::ProjectDefinition, release::GitCommit, rule::RuleError, value::Reason,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What a command says about settings: the values of a file, if it names
/// one, and over them the values of its options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsInput {
    pub change: SettingsChange,
    pub file: Option<Delivery>,
    /// The values the person saw who decided on `change`; one that is not
    /// there had its default. `None` changes them whatever they are.
    pub seen: Option<SettingsChange>,
}
impl SettingsInput {
    pub fn is_empty(&self) -> bool {
        self.change.is_empty() && self.file.is_none()
    }
}
impl From<SettingsChange> for SettingsInput {
    fn from(change: SettingsChange) -> Self {
        Self {
            change,
            file: None,
            seen: None,
        }
    }
}

/// A settings file as it is delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub values: SettingsChange,
    pub commit: Option<Commit>,
    /// Take the values of the file over the ones somebody decided on the
    /// server since.
    pub overwrite: bool,
}

/// The commit a settings file is delivered from, and what the client's
/// repository says about the one delivered last.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: GitCommit,
    pub last: LastDelivered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LastDelivered {
    /// The Installation has no commit of a file.
    None,
    /// `id` is this commit or follows it.
    Included(GitCommit),
    /// `id` does not follow this commit: an old job, or another branch.
    NotIncluded(GitCommit),
    /// The repository does not have the commit, for example a shallow clone.
    Unknown(GitCommit),
}
impl LastDelivered {
    fn commit(&self) -> Option<&GitCommit> {
        match self {
            Self::None => None,
            Self::Included(id) | Self::NotIncluded(id) | Self::Unknown(id) => Some(id),
        }
    }
}

/// The settings of a Revision to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextSettings {
    pub settings: InstallationSettings,
    /// What the file of the command brought.
    pub file: Option<FileChange>,
    /// Whether they are the ones of an earlier Revision.
    copied: bool,
}
impl From<InstallationSettings> for NextSettings {
    fn from(settings: InstallationSettings) -> Self {
        Self {
            settings,
            file: None,
            copied: true,
        }
    }
}

/// What the file rule answers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChange {
    /// The values to change.
    change: SettingsChange,
    /// Values of the file that are the server's now, changed or not.
    delivered: SettingsChange,
    commit: Option<GitCommit>,
    /// Values the server has differently since the file delivered them; the
    /// file did not change, so the server's stay.
    pub kept: Vec<Setting>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct FileState {
    /// Every value a file delivered last.
    values: SettingsChange,
    commit: Option<GitCommit>,
    /// Values somebody changed on the server since a file delivered them.
    touched: BTreeSet<SettingKey>,
}
impl FileState {
    fn delivered(&mut self, file: &FileChange) {
        for setting in file.delivered.iter() {
            self.touched.remove(&setting.key());
        }
        self.values.extend(file.delivered.iter().cloned());
        if file.commit.is_some() {
            self.commit.clone_from(&file.commit);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsOrigin {
    /// The values for the first Revision; unused while there is one.
    initial: SettingsChange,
    file: FileState,
    /// Values for what the installed Release does not have and an earlier one
    /// did: they wait for a Release that has it again.
    waiting: SettingsChange,
    /// What each Revision that nobody switched to would make of `file` and
    /// `waiting`.
    #[serde(default)]
    unswitched: BTreeMap<RevisionId, (FileState, SettingsChange)>,
    /// The state before the newest Revision, as schema 17 and older have it
    /// ([`Self::upgraded`]).
    #[serde(default, skip_serializing)]
    before: Option<(RevisionId, FileState, SettingsChange)>,
}
impl SettingsOrigin {
    /// The newest Revision of a record of schema 17 and older, which
    /// [`Self::upgraded`] has to know more about.
    pub fn outdated(&self) -> Option<RevisionId> {
        self.before.as_ref().map(|(newest, ..)| *newest)
    }
    /// A record of schema 17 and older has the state of the newest Revision
    /// and the one before it: unless somebody `switched` to the newest, the one
    /// before is the Installation's.
    #[must_use]
    pub fn upgraded(mut self, switched: bool) -> Self {
        if let Some((newest, file, waiting)) = self.before.take()
            && !switched
        {
            let made = (
                std::mem::replace(&mut self.file, file),
                std::mem::replace(&mut self.waiting, waiting),
            );
            self.unswitched.insert(newest, made);
        }
        self
    }
    /// Whether nobody switched to `revision`. One made under schema 17 and
    /// older counts as switched to.
    pub(crate) fn unswitched(&self, revision: RevisionId) -> bool {
        self.unswitched.contains_key(&revision)
    }
    /// The state a Revision over `base` starts from.
    pub(crate) fn of(&self, base: Option<RevisionId>) -> Self {
        let made = base.and_then(|base| self.unswitched.get(&base));
        let (file, waiting) = made.map_or((&self.file, &self.waiting), |(f, w)| (f, w));
        Self {
            initial: self.initial.clone(),
            file: file.clone(),
            waiting: waiting.clone(),
            unswitched: BTreeMap::new(),
            before: None,
        }
    }
    /// `revision` is switched to, so what it brings is true now.
    pub(crate) fn switched(&mut self, revision: RevisionId) {
        if let Some((file, waiting)) = self.unswitched.remove(&revision) {
            self.file = file;
            self.waiting = waiting;
        }
    }
    pub fn initial(&self) -> &SettingsChange {
        &self.initial
    }
    /// The values that wait for a Release that has their names again.
    pub fn waiting(&self) -> &SettingsChange {
        &self.waiting
    }
    /// The commit of the settings file delivered last.
    pub fn delivered_commit(&self) -> Option<&GitCommit> {
        self.file.commit.as_ref()
    }

    /// The settings of the next Revision, for the Release of `definition`:
    /// those of `newest`, or the initial values before there is one, with
    /// the ones that waited for this Release and what `input` changes.
    pub fn next(
        &self,
        newest: Option<&InstallationSettings>,
        input: &SettingsInput,
        definition: &ProjectDefinition,
    ) -> Result<NextSettings, RuleError> {
        if let Some(seen) = &input.seen {
            self.still_as(seen, newest, &input.change)?;
        }
        let declared = DeclaredSettings::of(definition);
        let file = input.file.as_ref();
        let file = file
            .map(|file| self.brought_by(file, newest, &declared))
            .transpose()?;
        let mut change = file
            .as_ref()
            .map_or_else(SettingsChange::default, |file| file.change.clone());
        change.extend(input.change.iter().cloned());
        let settings = match newest {
            Some(newest) => {
                let mut all = self.waiting.clone();
                all.retain(|setting| declared.declares(&setting.key()));
                all.extend(change.iter().cloned());
                newest.with(&all, definition)?
            }
            None => self.first(&change, &declared, definition)?,
        };
        Ok(NextSettings {
            settings,
            file,
            copied: false,
        })
    }
    /// The values `change` names are the ones the person saw.
    fn still_as(
        &self,
        seen: &SettingsChange,
        newest: Option<&InstallationSettings>,
        change: &SettingsChange,
    ) -> Result<(), RuleError> {
        let now = newest.map_or_else(|| self.initial.clone(), InstallationSettings::values);
        let mut keys = change.iter().map(Setting::key);
        match keys.find(|key| !same(seen.get(key), now.get(key))) {
            None => Ok(()),
            Some(key) => Err(RuleError::SettingChangedMeanwhile {
                now: now.get(&key).cloned().map(Box::new),
                key,
            }),
        }
    }
    /// The values the server has: those of `newest` and the waiting ones.
    fn known(&self, newest: &InstallationSettings) -> SettingsChange {
        let mut all = self.waiting.clone();
        all.extend(newest.values().iter().cloned());
        all
    }
    fn first(
        &self,
        change: &SettingsChange,
        declared: &DeclaredSettings,
        definition: &ProjectDefinition,
    ) -> Result<InstallationSettings, RuleError> {
        let mut first = self.initial.clone();
        first.apply(change);
        first.retain(|setting| !setting.is_off() || declared.declares(&setting.key()));
        InstallationSettings::default().with(&first, definition)
    }

    /// The values the first Revision will take.
    pub(crate) fn begin(&mut self, next: &NextSettings) {
        self.initial = next.settings.values();
        if let Some(file) = &next.file {
            self.file.delivered(file);
        }
    }

    /// What a settings file changes, value by value (docs/domain.md,
    /// Settings file). A file that says what it said last brings nothing new,
    /// so the server's value stays. A new value of the file replaces the one
    /// the file gave before, never one somebody decided on the server. A name
    /// the Release does not have is a mistake, except to say that it is off:
    /// that closes a port the Release before had, and else says nothing.
    fn brought_by(
        &self,
        delivery: &Delivery,
        newest: Option<&InstallationSettings>,
        declared: &DeclaredSettings,
    ) -> Result<FileChange, RuleError> {
        let current = newest.map_or_else(|| self.initial.clone(), |newest| self.known(newest));
        let last = delivery.commit.as_ref().map(|commit| &commit.last);
        if last.is_some_and(|last| last.commit() != self.file.commit.as_ref()) {
            return Err(RuleError::FileDeliveredMeanwhile);
        }
        let mut found = FileChange::default();
        let mut decided = Vec::new();
        for setting in delivery.values.iter() {
            let key = setting.key();
            if !declared.declares(&key) {
                declared.expects(setting)?;
                if newest.is_some_and(|newest| newest.publishes(&key)) {
                    found.change.extend([setting.clone()]);
                }
                continue;
            }
            let server = current.get(&key);
            let last = self.file.values.get(&key);
            if same(Some(setting), server) {
                found.delivered.extend([setting.clone()]);
                continue;
            }
            let answers = matches!(key, SettingKey::Network(_)) && server.is_none();
            if last == Some(setting) && !delivery.overwrite && !answers {
                found.kept.push(setting.clone());
                continue;
            }
            let own = self.file.touched.contains(&key) || (last.is_none() && server.is_some());
            if own && !delivery.overwrite {
                let waits = newest.is_some_and(|newest| newest.values().get(&key).is_none());
                decided.push((setting.clone(), server.cloned(), waits));
                continue;
            }
            found.change.extend([setting.clone()]);
            found.delivered.extend([setting.clone()]);
        }
        if !decided.is_empty() {
            return Err(RuleError::DecidedOnServer(conflict(&decided)));
        }
        let ordered = match last {
            None | Some(LastDelivered::None | LastDelivered::Included(_)) => true,
            Some(LastDelivered::NotIncluded(_) | LastDelivered::Unknown(_)) => delivery.overwrite,
        };
        if !ordered && !found.change.is_empty() {
            return Err(match last {
                Some(LastDelivered::Unknown(commit)) => {
                    RuleError::DeliveredCommitUnknown(commit.clone())
                }
                _ => RuleError::OlderFile(self.file.commit.clone()),
            });
        }
        if ordered {
            found.commit = delivery.commit.as_ref().map(|commit| commit.id.clone());
        } else {
            found.delivered = SettingsChange::default();
        }
        Ok(found)
    }

    /// The file of a command that made no Revision over `base` delivered its
    /// values too.
    pub(crate) fn delivered(&mut self, base: Option<RevisionId>, file: &FileChange) {
        let made = base.and_then(|base| self.unswitched.get_mut(&base));
        made.map_or(&mut self.file, |(state, _)| state)
            .delivered(file);
    }

    /// A new Revision over `base` has the settings `next`, for a Release that
    /// has `declared`. What differs from the ones `before` and did not come
    /// from a file, somebody decided here; a rollback decides about no single
    /// value, so the next new value of a file replaces what it brought back.
    pub(crate) fn revised(
        &mut self,
        (revision, base): (RevisionId, Option<RevisionId>),
        before: Option<&InstallationSettings>,
        next: &NextSettings,
        declared: &DeclaredSettings,
    ) {
        let Self {
            mut file,
            mut waiting,
            ..
        } = self.of(base);
        if let Some(before) = before {
            // A port the Release has no more was closed or replaced on
            // purpose, unless a copy left it.
            let left = before.values();
            let left = left
                .iter()
                .filter(|setting| next.copied || !matches!(setting, Setting::Port { .. }));
            waiting.extend(left.cloned());
            if next.copied {
                let back = next.settings.values();
                let given = &file.values;
                file.touched
                    .retain(|key| !same(back.get(key), given.get(key)));
            } else {
                let changed = before.differences(&next.settings).into_iter();
                file.touched.extend(changed.map(|d| d.key));
            }
        }
        waiting.retain(|setting| !declared.declares(&setting.key()));
        if let Some(brought) = &next.file {
            file.delivered(brought);
        }
        self.unswitched.insert(revision, (file, waiting));
    }

    /// `revision` is removed: what only it would have brought goes with it;
    /// if it was the last, its values are the ones to start with.
    pub(crate) fn removed(
        &mut self,
        revision: RevisionId,
        settings: &InstallationSettings,
        last: bool,
    ) {
        self.unswitched.remove(&revision);
        if last {
            self.initial = settings.values();
        }
    }
}

/// `app.http: the file says 4000, the server has 127.0.0.1:3456`, each; the
/// last says that the value waits for a Release that has the name again.
fn conflict(decided: &[(Setting, Option<Setting>, bool)]) -> Reason {
    let lines: Vec<String> = decided
        .iter()
        .map(|(file, server, waits)| {
            let server = match server {
                None => "has nothing".to_owned(),
                Some(server) if *waits => {
                    format!("keeps {} from an earlier Release", server.value())
                }
                Some(server) => format!("has {}", server.value()),
            };
            format!(
                "{}: the file says {}, the server {server}",
                file.key(),
                file.value()
            )
        })
        .collect();
    Reason::lossy(&lines.join("; "))
}
