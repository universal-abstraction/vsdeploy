//! The local context of a working copy (D31): a journal of the contexts its
//! commands ran with, newest first, in `.vsd/context.toml`. The top is the
//! current context. It keeps a person's choices, never the state of a server
//! object (D30), and every command works without it.
//!
//! Front ends decide which values a command takes from it and when it moves;
//! this module keeps the file: entries with a permanent serial, changes as
//! absolute transitions applied under a lock, so two terminals lose nothing.
use super::{PrivateError, staging};
use crate::{
    edition::Edition,
    private_files::{self, Staging, bounded_read},
    target::Target,
};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    InstallationId, InstallationName, OperationId, ProjectId, ReleaseId, ReleaseSequence,
    RevisionId, RevisionNumber, StoreId, Version,
    operation::{Configured, OperationResult, OperationState, Prepared},
};
use vsdeploy_protocol::{OperationDetail, OperationView};

/// Schema of the journal file.
const SCHEMA: u32 = 1;
/// Upper bound of the journal file.
const MAX_BYTES: u64 = 1024 * 1024;
/// The most entries a journal holds.
pub const CAPACITY: usize = 32;

/// Why the journal cannot be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error(transparent)]
    Private(#[from] PrivateError),
    #[error("{}: {reason}", path.display())]
    Invalid { path: PathBuf, reason: String },
    #[error("{} belongs to Project {actual}; this working copy is Project {expected}", path.display())]
    ProjectMismatch {
        path: PathBuf,
        expected: ProjectId,
        actual: ProjectId,
    },
    /// `@N` names no entry: it never existed or was dropped.
    #[error("the context has no entry @{0}; see `vsd context list`")]
    NoEntry(u32),
    #[error("cannot {operation} {}: {source}", path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// An Installation with the name it had when it was written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallationAt {
    pub id: InstallationId,
    pub name: InstallationName,
}

/// A Release with its number and version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAt {
    pub id: ReleaseId,
    pub number: ReleaseSequence,
    pub version: Version,
}

/// A Revision with its number in its Installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionAt {
    pub id: RevisionId,
    pub number: RevisionNumber,
}

/// Where a command acts: a path from a Target down. The Installation and
/// the Release belong to the Store, the Revision to the Installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub target: Target,
    pub store: StoreId,
    pub installation: Option<InstallationAt>,
    pub release: Option<ReleaseAt>,
    pub revision: Option<RevisionAt>,
}
impl Context {
    /// The context of a Target alone.
    pub fn of(target: Target, store: StoreId) -> Self {
        Self {
            target,
            store,
            installation: None,
            release: None,
            revision: None,
        }
    }

    /// Two contexts are equal when they name the same Store, Installation,
    /// Release and Revision; names and numbers are only labels.
    pub fn same(&self, other: &Self) -> bool {
        let ids = |context: &Self| {
            (
                context.store,
                context.installation.as_ref().map(|at| at.id),
                context.release.as_ref().map(|at| at.id),
                context.revision.as_ref().map(|at| at.id),
            )
        };
        ids(self) == ids(other)
    }
}

/// The context a command records its operations with (D31): where it acts,
/// and under that what the journal held there. It continues `lineage`, the
/// entry the command took its values from, if that is of the Store and, for
/// a command of one Installation, of that Installation; else the newest
/// entry that is.
pub fn continued(
    entries: Option<&Entries>,
    lineage: Option<&Entry>,
    target: Target,
    store: StoreId,
    installation: Option<InstallationAt>,
) -> Context {
    let fits = |entry: &Entry| {
        entry.store == store
            && installation.as_ref().is_none_or(|wanted| {
                let recorded = entry.installation.as_ref();
                recorded.is_some_and(|at| at.id == wanted.id)
            })
    };
    let mut context = lineage
        .filter(|entry| fits(entry))
        .or_else(|| entries?.newest(fits))
        .map_or_else(|| Context::of(target.clone(), store), Entry::context);
    context.target = target;
    if installation.is_some() {
        context.installation = installation;
    }
    context
}

/// One entry of the journal: a context, its serial, given once and never
/// again, and the last operation sent with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub serial: u32,
    pub target: Target,
    pub store: StoreId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<OperationId>,
    /// The outcome of `operation` is recorded: learning it again changes
    /// nothing, also after a person chose this entry again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub learned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<InstallationAt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseAt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<RevisionAt>,
}
impl Entry {
    pub fn context(&self) -> Context {
        Context {
            target: self.target.clone(),
            store: self.store,
            installation: self.installation.clone(),
            release: self.release.clone(),
            revision: self.revision.clone(),
        }
    }
    fn of(serial: u32, context: Context, operation: Option<OperationId>, learned: bool) -> Self {
        Self {
            serial,
            target: context.target,
            store: context.store,
            operation,
            learned,
            installation: context.installation,
            release: context.release,
            revision: context.revision,
        }
    }
}

/// A removed object, which every entry forgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgotten {
    /// With it the Revision of the entry, which belonged to it.
    Installation(InstallationId),
    Release(ReleaseId),
    Revision(RevisionId),
}

/// One change of the journal, complete in itself: it names full contexts
/// and IDs, so applying it to the file as another terminal left it is
/// still right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A context becomes the top. An equal entry is raised with its serial;
    /// `operation` is the operation sent with the context.
    Use {
        context: Context,
        operation: Option<OperationId>,
    },
    /// The entry with this serial becomes the top.
    Raise(u32),
    /// A further operation of one command was sent with `context`: its
    /// entry records it and stays where it is, so a choice another terminal
    /// made meanwhile is not taken back.
    Sent {
        context: Context,
        operation: OperationId,
    },
    /// `operation`, which began in `from`, ended in `to`. `to` becomes the
    /// top when `from` still is; when another choice was made meanwhile it
    /// goes just below the top and does not take that choice back. A new
    /// entry for `to` records `operation`, which made it; an entry that
    /// already names `to` keeps the operation last sent with it.
    Advance {
        from: Context,
        to: Context,
        operation: OperationId,
    },
    /// A command that acted in `from` changed nothing: the entry with the
    /// serial `to`, which was the top before it, is the top again, unless
    /// another choice was made meanwhile.
    Back { from: Context, to: u32 },
    /// A removed object is cleared from every entry, and entries that
    /// become equal merge.
    Forget(Forgotten),
}

/// The journal's content, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entries {
    entries: Vec<Entry>,
    next_serial: u32,
}
impl Entries {
    pub fn all(&self) -> &[Entry] {
        &self.entries
    }
    /// The current context.
    pub fn top(&self) -> Option<&Entry> {
        self.entries.first()
    }
    /// The context before the current one: what `context use -` returns to.
    pub fn previous(&self) -> Option<&Entry> {
        self.entries.get(1)
    }
    pub fn serial(&self, serial: u32) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.serial == serial)
    }
    /// The newest entry `accept` takes.
    pub fn newest(&self, accept: impl Fn(&Entry) -> bool) -> Option<&Entry> {
        self.entries.iter().find(|entry| accept(entry))
    }

    /// The operations whose outcome is not recorded yet.
    pub(crate) fn awaited(&self) -> impl Iterator<Item = OperationId> {
        self.entries
            .iter()
            .filter(|entry| !entry.learned)
            .filter_map(|entry| entry.operation)
    }

    fn position(&self, context: &Context) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.context().same(context))
    }

    /// The context the newest entry with `operation` holds, and whether
    /// the operation's outcome is recorded.
    fn sent_with(&self, operation: OperationId) -> Option<(Context, bool)> {
        self.entries
            .iter()
            .find(|entry| entry.operation == Some(operation))
            .map(|entry| (entry.context(), entry.learned))
    }

    /// Put `context` at `index`, raising an equal entry with its serial.
    /// `sent` is an operation sent with the context, which the entry then
    /// records; `made` one whose outcome the context is, recorded only by
    /// an entry that has none.
    fn place(
        &mut self,
        index: usize,
        context: Context,
        sent: Option<OperationId>,
        made: Option<OperationId>,
    ) {
        // A sent operation's outcome is still to come; the entry an outcome
        // made is that outcome, recorded.
        let mark = |kept: Option<(OperationId, bool)>| match (sent, kept, made) {
            (Some(sent), _, _) => (Some(sent), false),
            (None, Some((kept, learned)), _) => (Some(kept), learned),
            (None, None, made) => (made, made.is_some()),
        };
        let entry = if let Some(found) = self.position(&context) {
            let old = self.entries.remove(found);
            let (operation, learned) = mark(old.operation.map(|kept| (kept, old.learned)));
            Entry::of(old.serial, context, operation, learned)
        } else {
            let serial = self.next_serial;
            self.next_serial = self.next_serial.saturating_add(1);
            let (operation, learned) = mark(None);
            Entry::of(serial, context, operation, learned)
        };
        self.entries.insert(index.min(self.entries.len()), entry);
    }

    fn apply(&mut self, change: &Change) -> Result<(), ContextError> {
        match change {
            Change::Use { context, operation } => self.place(0, context.clone(), *operation, None),
            Change::Raise(serial) => {
                let found = self
                    .entries
                    .iter()
                    .position(|entry| entry.serial == *serial)
                    .ok_or(ContextError::NoEntry(*serial))?;
                let entry = self.entries.remove(found);
                self.entries.insert(0, entry);
            }
            Change::Sent { context, operation } => {
                if let Some(found) = self.position(context) {
                    self.entries[found].operation = Some(*operation);
                    self.entries[found].learned = false;
                }
            }
            Change::Advance {
                from,
                to,
                operation,
            } => {
                let made = Some(*operation);
                if !from.same(to) {
                    match (self.position(from), self.position(to)) {
                        // Another choice is on top: what the operation ended
                        // in goes below it, unless it is that choice.
                        (Some(1..) | None, Some(0)) => {}
                        (Some(1..) | None, _) if !self.entries.is_empty() => {
                            self.place(1, to.clone(), None, made);
                        }
                        (Some(_) | None, _) => self.place(0, to.clone(), None, made),
                    }
                }
                self.record_learned(*operation);
            }
            Change::Back { from, to } => {
                let before = self.entries.iter().position(|entry| entry.serial == *to);
                if self.position(from) == Some(0)
                    && let Some(before) = before
                {
                    let entry = self.entries.remove(before);
                    self.entries.insert(0, entry);
                }
            }
            Change::Forget(forgotten) => self.forget(*forgotten),
        }
        self.evict();
        Ok(())
    }

    /// The entries an operation was sent with have its outcome recorded:
    /// learning it again changes nothing.
    fn record_learned(&mut self, operation: OperationId) {
        for entry in &mut self.entries {
            if entry.operation == Some(operation) {
                entry.learned = true;
            }
        }
    }

    fn forget(&mut self, forgotten: Forgotten) {
        for entry in &mut self.entries {
            match forgotten {
                Forgotten::Installation(id) => {
                    if entry.installation.as_ref().is_some_and(|at| at.id == id) {
                        entry.installation = None;
                        entry.revision = None;
                    }
                }
                Forgotten::Release(id) => {
                    if entry.release.as_ref().is_some_and(|at| at.id == id) {
                        entry.release = None;
                    }
                }
                Forgotten::Revision(id) => {
                    if entry.revision.as_ref().is_some_and(|at| at.id == id) {
                        entry.revision = None;
                    }
                }
            }
        }
        // Entries that became equal merge into the newest of them. An entry
        // keeps one operation (D31): the newest takes an operation still to
        // be learned from one it absorbs when its own has none to learn,
        // so that outcome is still recorded where it was sent.
        let mut kept: Vec<Entry> = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            let context = entry.context();
            match kept.iter_mut().find(|other| other.context().same(&context)) {
                Some(newer) => {
                    let pending = |entry: &Entry| entry.operation.is_some() && !entry.learned;
                    if !pending(newer) && pending(&entry) {
                        newer.operation = entry.operation;
                        newer.learned = false;
                    }
                }
                None => kept.push(entry),
            }
        }
        self.entries = kept;
    }

    /// Drop the oldest entries over [`CAPACITY`], but never the newest entry
    /// of a Target, so a week on one Target does not forget another.
    fn evict(&mut self) {
        while self.entries.len() > CAPACITY {
            let droppable = (0..self.entries.len()).rev().find(|&index| {
                let store = self.entries[index].store;
                self.entries[..index]
                    .iter()
                    .any(|newer| newer.store == store)
            });
            self.entries
                .remove(droppable.unwrap_or(self.entries.len() - 1));
        }
    }
}

/// What a finished operation does to the journal (D31): one exhaustive
/// match on its typed outcome. `from` is the context it was sent with. An
/// operation that did not succeed moves nothing. `None`: the view lacks the
/// detail of what was made (a row of a list) and says too little to tell.
pub fn outcome(from: &Context, view: &OperationView) -> Option<Vec<Change>> {
    let OperationState::Succeeded { result } = &view.state else {
        return Some(Vec::new());
    };
    let advance = |to: Option<Context>| {
        // What was made and is gone again moves nothing, for good.
        if to.is_none() && view.detail.is_some() {
            return Some(Vec::new());
        }
        Some(vec![Change::Advance {
            from: from.clone(),
            to: to?,
            operation: view.operation,
        }])
    };
    let forget = |forgotten| Some(vec![Change::Forget(forgotten)]);
    match result {
        OperationResult::Release(_) => advance(published(from, view)),
        OperationResult::Installation(_) => advance(created(from, view)),
        OperationResult::Revision(_)
        | OperationResult::Configured(Configured {
            revision: Some(_), ..
        }) => advance(revised(from, view)),
        // What runs is the server's to tell, never the journal's (D30).
        OperationResult::Prepared(Prepared {
            displaced: None, ..
        })
        | OperationResult::Check(_)
        | OperationResult::Ran(_)
        | OperationResult::Selection(_)
        | OperationResult::Promoted(_)
        | OperationResult::Network(_)
        | OperationResult::NetworkRemoved(_)
        | OperationResult::Configured(Configured { revision: None, .. })
        | OperationResult::Done => Some(Vec::new()),
        OperationResult::ReleaseRemoved(removed) => forget(Forgotten::Release(removed.release)),
        OperationResult::Prepared(Prepared {
            displaced: Some(removed),
            ..
        })
        | OperationResult::RevisionRemoved(removed) => {
            forget(Forgotten::Revision(removed.revision))
        }
        OperationResult::InstallationRemoved(removed) => {
            forget(Forgotten::Installation(removed.installation))
        }
    }
}

/// After a publish the new Release is the context's.
fn published(from: &Context, view: &OperationView) -> Option<Context> {
    let Some(OperationDetail::Published(release)) = view.detail.as_deref() else {
        return None;
    };
    Some(Context {
        release: Some(ReleaseAt {
            id: release.summary.id,
            number: release.summary.sequence,
            version: release.summary.version.clone(),
        }),
        ..from.clone()
    })
}

/// A created Installation is the context's; the Revision of another one
/// does not stay under it.
fn created(from: &Context, view: &OperationView) -> Option<Context> {
    let Some(OperationDetail::InstallationCreated(installation)) = view.detail.as_deref() else {
        return None;
    };
    Some(Context {
        installation: Some(InstallationAt {
            id: installation.id,
            name: installation.name.clone(),
        }),
        revision: None,
        ..from.clone()
    })
}

/// A created Revision is the context's, with its Release and the
/// Installation it belongs to.
fn revised(from: &Context, view: &OperationView) -> Option<Context> {
    let Some(OperationDetail::RevisionCreated(entry)) = view.detail.as_deref() else {
        return None;
    };
    let installation = match (view.scope.installation_id(), &view.installation_name) {
        (Some(id), Some(name)) => Some(InstallationAt {
            id,
            name: name.clone(),
        }),
        (Some(_) | None, _) => from.installation.clone(),
    };
    Some(Context {
        installation,
        release: Some(ReleaseAt {
            id: entry.revision.release,
            number: entry.release_sequence,
            version: entry.release_version.clone(),
        }),
        revision: Some(RevisionAt {
            id: entry.revision.id,
            number: entry.revision.number,
        }),
        ..from.clone()
    })
}

/// The context a command works in once `changes` are applied to `from`.
fn after(from: &Context, changes: &[Change]) -> Context {
    let mut context = from.clone();
    for change in changes {
        match change {
            Change::Advance { to, .. } => context = to.clone(),
            Change::Forget(Forgotten::Installation(id)) => {
                if context.installation.as_ref().is_some_and(|at| at.id == *id) {
                    context.installation = None;
                    context.revision = None;
                }
            }
            Change::Forget(Forgotten::Release(id)) => {
                if context.release.as_ref().is_some_and(|at| at.id == *id) {
                    context.release = None;
                }
            }
            Change::Forget(Forgotten::Revision(id)) => {
                if context.revision.as_ref().is_some_and(|at| at.id == *id) {
                    context.revision = None;
                }
            }
            Change::Use { .. } | Change::Raise(_) | Change::Sent { .. } | Change::Back { .. } => {}
        }
    }
    context
}

/// The journal file as TOML.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: u32,
    project: ProjectId,
    next_serial: u32,
    #[serde(default)]
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: u32,
}

/// The journal of one working copy.
#[derive(Clone, Debug)]
pub struct Journal {
    root: PathBuf,
    project: ProjectId,
}
impl Journal {
    /// The journal in the `.vsd/` of the working copy at `root`.
    pub(super) fn in_root(root: &Path, project: ProjectId) -> Self {
        Self {
            root: root.to_path_buf(),
            project,
        }
    }

    pub fn path(&self) -> PathBuf {
        Edition::current().private(&self.root).join("context.toml")
    }

    fn invalid(&self, reason: impl Into<String>) -> ContextError {
        ContextError::Invalid {
            path: self.path(),
            reason: reason.into(),
        }
    }

    fn io(&self, operation: &'static str, source: std::io::Error) -> ContextError {
        ContextError::Io {
            operation,
            path: self.path(),
            source,
        }
    }

    /// The entries; `None` when the working copy has no journal, as a CI
    /// checkout has none.
    pub fn read(&self) -> Result<Option<Entries>, ContextError> {
        let path = self.path();
        let info = match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(self.io("inspect", source)),
            Ok(info) => info,
        };
        if !info.is_file() {
            return Err(self.invalid("it must be a regular file"));
        }
        // What it holds decides where commands act: only its owner may have
        // written it.
        if info.uid() != rustix::process::getuid().as_raw() {
            return Err(self.invalid("another user owns it"));
        }
        if info.mode() & 0o022 != 0 {
            return Err(self.invalid("others can write it; run `chmod 600` on it"));
        }
        let bytes = bounded_read(&path, MAX_BYTES).map_err(|source| self.io("read", source))?;
        let text = String::from_utf8(bytes).map_err(|_| self.invalid("not UTF-8"))?;
        let decode = |error: toml::de::Error| self.invalid(error.message().to_owned());
        // The schema is read first: another version's file gets this
        // message, not a complaint about its fields (D1).
        let probe: SchemaProbe = toml::from_str(&text).map_err(decode)?;
        if probe.schema != SCHEMA {
            return Err(self.invalid(format!(
                "schema {} is not supported; delete it and run `vsd context use REMOTE/STORE`",
                probe.schema
            )));
        }
        let document: Document = toml::from_str(&text).map_err(decode)?;
        if document.project != self.project {
            return Err(ContextError::ProjectMismatch {
                path,
                expected: self.project,
                actual: document.project,
            });
        }
        Ok(Some(Entries {
            entries: document.entries,
            next_serial: document.next_serial,
        }))
    }

    fn write(&self, staging: &Staging, entries: &Entries) -> Result<(), ContextError> {
        let document = Document {
            schema: SCHEMA,
            project: self.project,
            next_serial: entries.next_serial,
            entries: entries.entries.clone(),
        };
        let text = toml::to_string_pretty(&document)
            .map_err(|error| self.invalid(format!("cannot encode the journal: {error}")))?;
        private_files::replace(staging.path(), &self.path(), text.as_bytes())
            .map_err(|source| self.io("write", source))
    }

    /// Work on the journal as it is now: lock, read again, let `work`
    /// change the entries, replace the file atomically. Everything `work`
    /// decides it decides on what it is given, so no other writer comes
    /// between its reading and its writing. A working copy without a
    /// journal stays without one unless `create`; the answer is then `None`.
    fn transact<T>(
        &self,
        create: bool,
        work: impl FnOnce(&mut Entries) -> Result<T, ContextError>,
    ) -> Result<Option<(T, Entries)>, ContextError> {
        if !create && !self.path().exists() {
            return Ok(None);
        }
        let staging = staging(&self.root).map_err(|source| self.io("create", source))?;
        let lock = self.path().with_extension("lock");
        let _lock = private_files::lock(&lock).map_err(|source| self.io("lock", source))?;
        let (mut entries, new) = match self.read()? {
            Some(entries) => (entries, false),
            None if create => {
                let empty = Entries {
                    entries: Vec::new(),
                    next_serial: 1,
                };
                (empty, true)
            }
            None => return Ok(None),
        };
        let before = entries.clone();
        let answer = work(&mut entries)?;
        if new || entries != before {
            self.write(&staging, &entries)?;
        }
        Ok(Some((answer, entries)))
    }

    /// Apply `changes` in order to the journal as it is now. A working copy
    /// without a journal stays without one unless `create` (a new Project,
    /// `vsd context use`); the answer is the journal afterwards, or `None`
    /// without one.
    pub fn apply(&self, changes: &[Change], create: bool) -> Result<Option<Entries>, ContextError> {
        let applied = self.transact(create, |entries| {
            changes.iter().try_for_each(|change| entries.apply(change))
        })?;
        Ok(applied.map(|((), entries)| entries))
    }

    /// Start an empty journal if the working copy has none.
    pub fn create(&self) -> Result<(), ContextError> {
        self.apply(&[], true).map(drop)
    }

    /// Record what a finished operation did, in the entry it was sent with:
    /// the entry whose last operation it is. Whichever command learns the
    /// outcome calls this, the one that waited or a later `operation show`
    /// (D33), and calling it again changes nothing: the entry records that
    /// the outcome is learned, so a person who chose that entry again since
    /// keeps it on top. The entry is found and changed under one lock, so an
    /// operation another command sent with the same entry meanwhile is never
    /// taken for this one. Answers the context the operation ended in;
    /// `None` when no entry was sent with it: an entry keeps its last
    /// operation only.
    pub fn learned(&self, view: &OperationView) -> Result<Option<Context>, ContextError> {
        if view.finished_at.is_none() {
            return Ok(None);
        }
        let ended = self.transact(false, |entries| {
            let Some((from, learned)) = entries.sent_with(view.operation) else {
                return Ok(None);
            };
            let Some(changes) = outcome(&from, view) else {
                return Ok(Some(from));
            };
            if !learned {
                for change in &changes {
                    entries.apply(change)?;
                }
                // Learned once, it is never applied again to entries
                // recorded since, nor asked about again.
                entries.record_learned(view.operation);
            }
            Ok(Some(after(&from, &changes)))
        })?;
        Ok(ended.and_then(|(context, _)| context))
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
