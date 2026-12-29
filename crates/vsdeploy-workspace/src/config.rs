//! The configuration of one Installation between its copy in the working
//! copy ([`LocalCopy`]) and the server: `config init`, `pull`, `push`, and
//! the two halves of `edit` around a front end's editor.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    operations::{LocalNote, Mutation, OperationAnswer},
    references::BoundInstallation,
    settings,
    ticket::LocalEffect,
    workdir::copy::{
        Base, CopyState, LocalChanges, LocalCopy, Placement, Sent, Snapshot, Started, digests,
    },
};
use serde::Serialize;
use std::{collections::BTreeMap, path::PathBuf};
use vsdeploy_domain::{
    ConfigName, InstallationId, ReleaseId, RevisionId, RevisionNumber,
    config_set::ConfigSet,
    operation::{OperationKind, command::RevisionCreate},
    payload::Payload,
    settings::SettingsInput,
};
use vsdeploy_protocol::{
    ConfigChanges, ConfigDownload, PageLimit, ReleaseExamples, ReleaseShow, RevisionConfigGet,
    RevisionEntry, RevisionList,
};

fn input(error: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Input(error.to_string())
}

/// The newest Release of the Project, which must have one.
pub async fn newest_release(link: &mut Link) -> Result<ReleaseId> {
    settings::newest_release(link)
        .await?
        .ok_or_else(|| WorkspaceError::Input("the Project has no Release yet; publish one".into()))
}

/// Whether a `deploy` that names nothing has to make its Revision: there is
/// none yet, or all were removed. What the server has now counts, not the
/// newest number, which stays when its Revision is removed (D29).
pub async fn needs_a_revision(link: &mut Link, installation: InstallationId) -> Result<bool> {
    let detail = settings::of(link, installation).await?;
    Ok(detail.latest_revision.is_none())
}

/// Which Release `config init` puts the copy on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitRelease {
    /// A person's choice: it moves an existing copy too (D31).
    Chosen(ReleaseId),
    /// The Release a new copy starts from (the context's); a copy that
    /// exists when the copy is settled, even one a pull made meanwhile,
    /// keeps its own.
    ForNew(ReleaseId),
}
impl InitRelease {
    fn chosen(release: Option<Self>) -> Option<ReleaseId> {
        match release {
            Some(Self::Chosen(release)) => Some(release),
            Some(Self::ForNew(_)) | None => None,
        }
    }
}

/// The copy's state, moved to a chosen Release; without a copy a new state
/// for the Release given, else for the Project's newest Release.
async fn state_for(
    link: &mut Link,
    copy: &LocalCopy,
    release: Option<InitRelease>,
) -> Result<CopyState> {
    if let Some(mut state) = copy.load()? {
        if let Some(release) = InitRelease::chosen(release) {
            // A person's choice: no publish sent before it moves the copy.
            state.release = release;
            state.followed = None;
        }
        return Ok(state);
    }
    let release = match release {
        Some(InitRelease::Chosen(release) | InitRelease::ForNew(release)) => release,
        None => newest_release(link).await?,
    };
    Ok(CopyState {
        installation: copy.installation(),
        release,
        followed: None,
        choices: 0,
        base: None,
        pushed: BTreeMap::new(),
        old_settings: None,
    })
}

async fn examples(link: &mut Link, release: ReleaseId) -> Result<ConfigSet> {
    let (_, bytes) = link.ask(ReleaseExamples { release }).await?;
    ConfigSet::decode(&bytes).map_err(|error| WorkspaceError::Transport(error.to_string()))
}

/// What `config init` did.
#[derive(Debug, Serialize)]
pub struct ConfigInitView {
    pub installation: InstallationId,
    pub release: ReleaseId,
    pub directory: PathBuf,
    /// Example files written because the copy did not have them.
    pub written: Vec<ConfigName>,
    /// Files the copy already had; they are never replaced.
    pub kept: Vec<ConfigName>,
}

/// How often `config init` and `config edit` fetch the examples again
/// because the copy was settled on another Release meanwhile (a pull or a
/// publish of another command); each round follows a change another
/// command made, so more rounds mean the copy keeps changing.
const SETTLE_ROUNDS: usize = 3;

fn moving_copy() -> WorkspaceError {
    input("the configuration copy changed its Release while this command ran; run it again")
}

/// Start or complete a copy from the Release's examples; existing files
/// stay. A chosen `release` moves the copy to that Release (D31); one for a
/// new copy only starts it. Examples go only into a copy of their own
/// Release: when the copy is settled on another one under its lock, that
/// Release's examples are fetched instead (`LocalCopy::start`).
pub async fn init(
    link: &mut Link,
    copy: &LocalCopy,
    release: Option<InitRelease>,
) -> Result<ConfigInitView> {
    let initial = state_for(link, copy, release).await?;
    let chosen = InitRelease::chosen(release);
    let mut wanted = initial.release;
    for _ in 0..SETTLE_ROUNDS {
        let examples = examples(link, wanted).await?;
        let files = examples
            .files()
            .iter()
            .map(|(name, bytes)| (name, bytes.as_slice()));
        match copy.start(&initial, chosen, wanted, files)? {
            Started::OnRelease(settled) => wanted = settled,
            Started::Done { state, written } => {
                let kept = examples
                    .files()
                    .keys()
                    .filter(|name| !written.contains(name))
                    .cloned()
                    .collect();
                return Ok(ConfigInitView {
                    installation: state.installation,
                    release: state.release,
                    directory: copy.directory().to_path_buf(),
                    written,
                    kept,
                });
            }
        }
    }
    Err(moving_copy())
}

/// Whether an operation makes a Revision from the copy or beside it: until
/// it ends, the base the copy stands on is about to change.
fn is_a_push(kind: OperationKind) -> bool {
    matches!(
        kind,
        OperationKind::RevisionCreate | OperationKind::InstallationConfigure
    )
}

/// What `config pull` did.
#[derive(Debug, Serialize)]
pub struct ConfigPullView {
    pub installation: InstallationId,
    pub revision: RevisionId,
    pub release: ReleaseId,
    /// The base the next push names: the newest Revision number now (D29).
    pub base: RevisionNumber,
    pub directory: PathBuf,
    pub files: Vec<ConfigName>,
}

/// Replace the copy with the files of a Revision (the newest by default).
/// Local changes that were never pushed are kept unless `discard_local`:
/// looked for before the download, so a refusal costs none, and again under
/// the copy's lock when the files are replaced.
pub async fn pull(
    link: &mut Link,
    copy: &LocalCopy,
    revision: Option<RevisionId>,
    discard_local: bool,
) -> Result<ConfigPullView> {
    if !discard_local {
        link.catch_up(copy).await?.none(copy, is_a_push)?;
        if let Some((state, changed)) = copy.look()? {
            copy.no_changes(&state, changed)?;
        }
    }
    take(link, copy, revision, None, discard_local).await
}

/// Replace the copy with the files of `revision`. The next push starts from
/// `base`, else from the newest Revision there is.
async fn take(
    link: &mut Link,
    copy: &LocalCopy,
    revision: Option<RevisionId>,
    base: Option<RevisionNumber>,
    discard_local: bool,
) -> Result<ConfigPullView> {
    let query = RevisionConfigGet {
        installation: copy.installation(),
        revision,
    };
    let (download, bytes): (ConfigDownload, _) = link.ask(query).await?;
    let set =
        ConfigSet::decode(&bytes).map_err(|error| WorkspaceError::Transport(error.to_string()))?;
    let base = Base {
        number: base.unwrap_or(download.base),
        release: download.release,
    };
    copy.replace(set.files(), base, discard_local)?;
    Ok(ConfigPullView {
        installation: copy.installation(),
        revision: download.revision,
        release: download.release,
        base: base.number,
        directory: copy.directory().to_path_buf(),
        files: set.files().keys().cloned().collect(),
    })
}

/// What became of the copy when the Installation went back to an earlier
/// Revision.
#[derive(Debug)]
pub enum AfterRollback {
    /// This machine has no copy of it.
    NoCopy,
    /// The copy holds what runs now.
    Follows(ConfigPullView),
    /// The copy has changes only this machine has, and keeps them.
    Kept(LocalChanges),
}

/// Take the files and the Release of `made`, the Revision a rollback made,
/// unless the copy has something the server does not. What it had stays on the
/// server. Without this the copy goes on with the code that was left, and the
/// next push of a setting is refused. A Revision somebody pushed meanwhile is
/// not what runs: the copy starts from `made`, so its push names that one as
/// unseen.
pub async fn follow_rollback(
    link: &mut Link,
    copy: &LocalCopy,
    made: (RevisionId, RevisionNumber),
) -> Result<AfterRollback> {
    if copy.load()?.is_none() {
        return Ok(AfterRollback::NoCopy);
    }
    link.catch_up(copy).await?.none(copy, is_a_push)?;
    let changed = copy.unpushed()?;
    if !changed.is_empty() {
        return Ok(AfterRollback::Kept(changed));
    }
    let (revision, number) = made;
    let now = take(link, copy, Some(revision), Some(number), false).await?;
    Ok(AfterRollback::Follows(now))
}

/// What `config push` did.
#[derive(Debug, Serialize)]
pub struct ConfigPushView {
    pub installation: InstallationId,
    pub release: ReleaseId,
    pub files: Vec<ConfigName>,
    #[serde(flatten)]
    pub operation: OperationAnswer,
}

/// How a push is sent.
#[derive(Clone, Debug, Default)]
pub struct Push {
    /// Send the copy for this Release instead of its own; the copy moves to
    /// it when the push succeeds (D31).
    pub release: Option<ReleaseId>,
    /// Push although a Revision was created since the copy's base (D29).
    pub allow_stale: bool,
    /// Push for a Release a rollback left.
    pub allow_rolled_back: bool,
    /// What of the installation config the new Revision gets besides.
    pub input: SettingsInput,
    /// Send what an editor saved, unless a person chose since it was opened
    /// what the copy holds: the editor may have written an old text over it.
    pub edited: Option<Opened>,
    pub wait: bool,
}

/// The copy as it was when an editor was opened on one of its files.
#[derive(Clone, Copy, Debug)]
pub struct Opened {
    choices: u64,
}
impl Opened {
    /// Refuse a copy whose content a person chose anew since.
    fn still(self, copy: &LocalCopy, state: &CopyState) -> Result<()> {
        if self.choices == state.choices {
            Ok(())
        } else {
            Err(copy.changed_while_edited().into())
        }
    }
}

/// The Revision number a push names: the copy's base, or the newest one
/// when only this machine's own copies and changes of the settings were made
/// since, or when the Installation is back at the base's Release and no file
/// changed on the way. The server refuses a push that names another than the newest (D29).
/// With the newest of those copies whose files the push does not have.
pub(crate) async fn base_to_name(
    link: &mut Link,
    installation: &BoundInstallation,
    base: Option<Base>,
) -> Result<(Option<RevisionNumber>, Option<RevisionNumber>)> {
    let from = base.map(|base| base.number);
    let (Some(base), Some(newest)) = (base, installation.newest_number) else {
        return Ok((from, None));
    };
    let Some(since) = made_since(link, installation.id, (base.number, newest)).await? else {
        return Ok((from, None));
    };
    let release = since.first().map(|entry| entry.revision.release);
    if release == Some(base.release) && since.iter().all(no_file_changed) {
        return Ok((Some(newest), None));
    }
    let own_copy = |entry: &RevisionEntry| {
        entry.revision.copied_from.is_some() && link.tickets().holds(entry.revision.created_by)
    };
    if !since
        .iter()
        .all(|entry| same_files(entry) || own_copy(entry))
    {
        return Ok((from, None));
    }
    let passed_over = since.iter().find(|entry| !same_files(entry));
    Ok((Some(newest), passed_over.map(|entry| entry.revision.number)))
}

/// Whether a Revision has the files and the Release of the one before it: a
/// change of the settings, which a push takes from the server anyway.
fn same_files(entry: &RevisionEntry) -> bool {
    let same_release = |changes: &ConfigChanges| !changes.release_changed;
    no_file_changed(entry) && entry.changes.as_ref().is_some_and(same_release)
}

/// Whether a Revision has the files of the one before it, for whatever
/// Release.
fn no_file_changed(entry: &RevisionEntry) -> bool {
    entry.changes.as_ref().is_some_and(|changes| {
        changes.added.is_empty() && changes.changed.is_empty() && changes.removed.is_empty()
    })
}

/// The lines of the files where a person still has to write a value: what
/// an example says in its place. A comment may speak of it.
fn placeholders(files: &BTreeMap<ConfigName, Vec<u8>>) -> Vec<(ConfigName, usize)> {
    let left = |line: &[u8]| {
        let line = line.trim_ascii_start();
        !line.starts_with(b"#")
            && !line.starts_with(b"//")
            && line.windows(8).any(|window| window == b"CHANGEME")
    };
    files
        .iter()
        .filter_map(|(name, bytes)| {
            let line = bytes.split(|byte| *byte == b'\n').position(left)?;
            Some((name.clone(), line + 1))
        })
        .collect()
}

/// What a new Revision with the server's files, for `release` if one is
/// named, changes in the copy: one that stands on the same files goes along.
/// Made where there is no Revision, it has no files, whatever was pushed once.
/// With the copy as it is now, for [`LocalCopy::unmade`].
pub(crate) async fn goes_along(
    link: &mut Link,
    copy: &LocalCopy,
    installation: &BoundInstallation,
    release: Option<ReleaseId>,
) -> Result<Option<(CopyState, LocalEffect)>> {
    let copy = copy.of(installation.id)?;
    link.catch_up(copy).await?.none(copy, is_a_push)?;
    let Some(state) = copy.load()? else {
        return Ok(None);
    };
    let Some(base) = state.base else {
        return Ok(None);
    };
    if !stands_on_what_is_installed(link, installation, base.number).await? {
        return Ok(None);
    }
    let files = if needs_a_revision(link, installation.id).await? {
        BTreeMap::new()
    } else {
        state.pushed.clone()
    };
    let effect = LocalEffect::Pushed {
        root: copy.root().to_path_buf(),
        name: installation.name.clone(),
        sent: Sent {
            base: Some(base.number),
            release: release.unwrap_or(base.release),
            copy: Placement::of(&state),
            files,
        },
    };
    Ok(Some((state, effect)))
}

/// Whether a Revision has the files and the Release of the one a new Revision
/// is made over: the installed one, or the newest while nothing is installed.
/// Any has while there is no Revision.
async fn stands_on_what_is_installed(
    link: &mut Link,
    installation: &BoundInstallation,
    base: RevisionNumber,
) -> Result<bool> {
    let summary = settings::of(link, installation.id).await?.summary;
    let active = summary.active.as_ref();
    let over = active.map(|active| active.selection.revision());
    let (Some(newest), Some(over)) = (installation.newest_number, over.or(summary.latest_revision))
    else {
        return Ok(true);
    };
    let first = active.map_or(base, |active| base.min(active.revision_number));
    let before = RevisionNumber::new(first.get().saturating_sub(1));
    let Some(revisions) = made_since(link, installation.id, (before, newest)).await? else {
        return Ok(false);
    };
    // The first Revision a chain of them that changed only settings goes
    // back to.
    let origin = |mut id: RevisionId| {
        while let Some(entry) = revisions.iter().find(|entry| entry.revision.id == id)
            && same_files(entry)
            && let Some(before) = entry.revision.derived_from
        {
            id = before;
        }
        id
    };
    let own = revisions.iter().find(|entry| entry.revision.number == base);
    Ok(own.is_some_and(|own| origin(own.revision.id) == origin(over)))
}

/// The files of a push as a set the Release declares.
async fn configs_for(
    link: &mut Link,
    copy: &LocalCopy,
    release: ReleaseId,
    files: BTreeMap<ConfigName, Vec<u8>>,
) -> Result<ConfigSet> {
    let (detail, _) = link.ask(ReleaseShow { release }).await?;
    copy.declared(files.keys(), &detail.configs)?;
    ConfigSet::new(files).map_err(input)
}

/// The Revisions since `base` up to the newest number given, newest first
/// (D29); `None` when they are more than one page. One that was removed again
/// is not among them.
async fn made_since(
    link: &mut Link,
    installation: InstallationId,
    (base, newest): (RevisionNumber, RevisionNumber),
) -> Result<Option<Vec<RevisionEntry>>> {
    if base == newest {
        return Ok(Some(Vec::new()));
    }
    let since = newest.get().saturating_sub(base.get());
    let Some(limit) = u16::try_from(since)
        .ok()
        .and_then(|since| PageLimit::new(since).ok())
    else {
        return Ok(None);
    };
    let query = RevisionList {
        installation,
        limit,
        before: None,
    };
    let (mut page, _) = link.ask(query).await?;
    page.revisions.retain(|entry| {
        let number = entry.revision.number;
        base < number && number <= newest
    });
    Ok(Some(page.revisions))
}

/// Send the whole copy as a new Revision for its Release, naming the
/// Revision the copy started from. A push sent before from this copy is
/// learned first, so this one names the base that one made. What the push changes in the copy (its
/// base, D29) is recorded in the ticket and applied when the outcome is
/// known (D33), so `wait` only decides whether this call learns it.
pub async fn push(
    link: &mut Link,
    copy: &LocalCopy,
    installation: &BoundInstallation,
    push: Push,
) -> Result<ConfigPushView> {
    // The copy must be the Installation's own: its files go to that one.
    let copy = copy.of(installation.id)?;
    link.catch_up(copy).await?.none(copy, is_a_push)?;
    let Snapshot { mut state, files } = copy.snapshot()?;
    if let Some(opened) = push.edited {
        opened.still(copy, &state)?;
    }
    let placement = Placement::of(&state);
    if let Some(release) = push.release {
        state.release = release;
    }
    let configs = configs_for(link, copy, state.release, files).await?;
    let encoded = configs.encode().map_err(input)?;
    // Swept by a later command when this one is killed: it holds secrets.
    let staging = copy.staging()?;
    let upload = staging.file(&encoded)?;
    // One snapshot: the base named, the files sent and the
    // digests recorded are one version of the copy.
    let sent = Sent {
        base: state.base.map(|base| base.number),
        release: state.release,
        copy: placement,
        files: digests(configs.files()),
    };
    let (base, own_copy) = base_to_name(link, installation, state.base).await?;
    let request = RevisionCreate {
        installation: installation.id,
        release: state.release,
        configs: Payload::of(&encoded)?,
        input: push.input,
        base,
        allow_stale: push.allow_stale,
        allow_rolled_back: push.allow_rolled_back,
    };
    let mutation = Mutation {
        request: request.into(),
        upload: Some(upload.path()),
        effect: Some(LocalEffect::Pushed {
            root: copy.root().to_path_buf(),
            name: installation.name.clone(),
            sent,
        }),
    };
    let operation = link.run(mutation, push.wait).await?;
    let left = placeholders(configs.files());
    if !left.is_empty() {
        let copy = copy.of_installation();
        let note = LocalNote::Placeholders { copy, left };
        link.note(operation.operation.operation, &note);
    }
    if let Some(number) = own_copy {
        let copy = copy.of_installation();
        let note = LocalNote::OverOwnCopy { copy, number };
        link.note(operation.operation.operation, &note);
    }
    Ok(ConfigPushView {
        installation: installation.id,
        release: state.release,
        files: configs.files().keys().cloned().collect(),
        operation,
    })
}

/// A config file of the copy, ready for an editor.
#[derive(Clone, Debug)]
pub struct Editing {
    pub release: ReleaseId,
    pub file: ConfigName,
    pub path: PathBuf,
    pub opened: Opened,
}

/// Make one config of the copy ready to edit: a missing file starts from
/// the Release's example. Only configs the Release declares are accepted,
/// and the name may be left out when it declares exactly one. The editor
/// itself is the front end's. No copy is started here when the server has files
/// of the Installation: a pull starts it from those, not from the examples.
pub async fn edit(
    link: &mut Link,
    copy: &LocalCopy,
    installation: &BoundInstallation,
    name: Option<ConfigName>,
) -> Result<Editing> {
    if installation.newest_number.is_some() {
        copy.state()?;
    }
    let initial = state_for(link, copy, None).await?;
    let mut release = initial.release;
    for _ in 0..SETTLE_ROUNDS {
        let (detail, _) = link.ask(ReleaseShow { release }).await?;
        let declared: Vec<ConfigName> = detail.configs.keys().cloned().collect();
        let file = choose(name.clone(), &declared)?;
        let path = copy.path(&file);
        let examples = if path.exists() {
            None
        } else {
            Some(examples(link, release).await?)
        };
        let example = examples.as_ref().map(|examples| {
            let bytes = examples.files().get(&file).map_or(&[][..], Vec::as_slice);
            (&file, bytes)
        });
        match copy.start(&initial, None, release, example)? {
            Started::OnRelease(settled) => release = settled,
            Started::Done { state, .. } => {
                return Ok(Editing {
                    release,
                    file,
                    path,
                    opened: Opened {
                        choices: state.choices,
                    },
                });
            }
        }
    }
    Err(moving_copy())
}

/// Whether a config of the copy now differs from the Revision the copy is
/// based on (always for a file that was never pushed).
pub fn differs_from_pushed(copy: &LocalCopy, file: &ConfigName) -> Result<bool> {
    copy.state()?;
    Ok(copy.unpushed()?.files.contains(file))
}

/// The config to edit: the one named (it must be declared), or the only one.
fn choose(name: Option<ConfigName>, declared: &[ConfigName]) -> Result<ConfigName> {
    let list = || {
        declared
            .iter()
            .map(ConfigName::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    match (name, declared) {
        (Some(name), _) if declared.contains(&name) => Ok(name),
        (Some(name), _) => Err(WorkspaceError::Input(format!(
            "the Release does not declare {name}; it declares: {}",
            list()
        ))),
        (None, [only]) => Ok(only.clone()),
        (None, []) => Err(WorkspaceError::Input(
            "the Release declares no configs".into(),
        )),
        (None, _) => Err(WorkspaceError::Input(format!(
            "name the config to edit: {}",
            list()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_to_edit_is_declared_or_the_only_one() {
        let name = |value: &str| ConfigName::new(value).unwrap();
        let both = [name("app.env"), name("db-password")];
        assert_eq!(
            choose(Some(name("app.env")), &both).unwrap(),
            name("app.env")
        );
        assert!(
            choose(Some(name("other")), &both)
                .unwrap_err()
                .to_string()
                .contains("it declares: app.env, db-password")
        );
        assert!(choose(None, &both).is_err());
        assert_eq!(choose(None, &both[..1]).unwrap(), name("app.env"));
        assert!(choose(None, &[]).is_err());
    }
}
