//! The configuration of one Installation between its copy in the working
//! copy ([`LocalCopy`]) and the server: `config init`, `pull`, `push`, and
//! the two halves of `edit` around a front end's editor.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    operations::{LocalNote, Mutation, OperationAnswer},
    references::BoundInstallation,
    ticket::LocalEffect,
    workdir::copy::{Base, CopyState, LocalCopy, Placement, Sent, Snapshot, Started, digests},
};
use serde::Serialize;
use std::{collections::BTreeMap, path::PathBuf};
use vsdeploy_domain::{
    ConfigName, InstallationId, ReleaseId, RevisionId, RevisionNumber,
    config_set::ConfigSet,
    operation::{OperationKind, command::RevisionCreate},
    payload::Payload,
};
use vsdeploy_protocol::{
    ConfigDownload, PageLimit, ReleaseExamples, ReleaseList, ReleaseShow, RevisionConfigGet,
    RevisionList,
};

fn input(error: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Input(error.to_string())
}

/// The newest Release of the Project.
async fn newest_release(link: &mut Link) -> Result<ReleaseId> {
    let query = ReleaseList {
        limit: PageLimit::new(1)?,
        before: None,
    };
    let (page, _) = link.ask(query).await?;
    page.releases
        .first()
        .map(|release| release.id)
        .ok_or_else(|| WorkspaceError::Input("the Project has no Release yet; publish one".into()))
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
        settings: None,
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
                copy.ensure_settings()?;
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

/// Whether an operation is a push: until it ends, the base the copy stands
/// on is about to change.
fn is_a_push(kind: OperationKind) -> bool {
    kind == OperationKind::RevisionCreate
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
        let changed = copy.unpushed()?;
        if !changed.is_empty() {
            return Err(copy.never_pushed(changed).into());
        }
    }
    let query = RevisionConfigGet {
        installation: copy.installation(),
        revision,
    };
    let (download, bytes): (ConfigDownload, _) = link.ask(query).await?;
    let set =
        ConfigSet::decode(&bytes).map_err(|error| WorkspaceError::Transport(error.to_string()))?;
    let base = Base {
        number: download.base,
        release: download.release,
    };
    copy.replace(set.files(), &download.settings, base, discard_local)?;
    Ok(ConfigPullView {
        installation: copy.installation(),
        revision: download.revision,
        release: download.release,
        base: download.base,
        directory: copy.directory().to_path_buf(),
        files: set.files().keys().cloned().collect(),
    })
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
#[derive(Clone, Copy, Debug, Default)]
pub struct Push {
    /// Send the copy for this Release instead of its own; the copy moves to
    /// it when the push succeeds (D31).
    pub release: Option<ReleaseId>,
    /// Push although a Revision was created since the copy's base (D29).
    pub allow_stale: bool,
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
/// when only this machine's own copies were made since. The server refuses
/// a push that names another than the newest (D29).
pub(crate) async fn base_to_name(
    link: &mut Link,
    installation: &BoundInstallation,
    base: Option<RevisionNumber>,
) -> Result<Option<RevisionNumber>> {
    match (base, installation.newest_number) {
        (Some(base), Some(newest))
            if base < newest && only_own_copies(link, installation.id, base, newest).await? =>
        {
            Ok(Some(newest))
        }
        _ => Ok(base),
    }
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

/// Whether every Revision since `base`, up to the newest number given, is a
/// copy of an earlier one that this machine made (a rollback, D36): then
/// nobody pushed since, and the person who made them knows of them (D29). A
/// Revision that was removed cannot be told and counts as somebody's.
async fn only_own_copies(
    link: &mut Link,
    installation: InstallationId,
    base: RevisionNumber,
    newest: RevisionNumber,
) -> Result<bool> {
    let since = newest.get().saturating_sub(base.get());
    let Some(limit) = u16::try_from(since)
        .ok()
        .and_then(|since| PageLimit::new(since).ok())
    else {
        return Ok(false);
    };
    let query = RevisionList {
        installation,
        limit,
        before: None,
    };
    let (page, _) = link.ask(query).await?;
    let own = page.revisions.iter().filter(|entry| {
        let revision = &entry.revision;
        (base < revision.number && revision.number <= newest)
            && revision.copied_from.is_some()
            && link.tickets().holds(revision.created_by)
    });
    Ok(u64::try_from(own.count()).is_ok_and(|own| own == since))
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
    let Snapshot {
        mut state,
        files,
        settings,
        settings_digest,
    } = copy.snapshot()?;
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
    // One snapshot: the base named, the files and settings sent and the
    // digests recorded are one version of the copy.
    let sent = Sent {
        base: state.base.map(|base| base.number),
        release: state.release,
        copy: placement,
        files: digests(configs.files()),
        settings: settings_digest,
    };
    let base = base_to_name(link, installation, sent.base).await?;
    let own_copy = base.filter(|_| base != sent.base);
    let request = RevisionCreate {
        installation: installation.id,
        release: state.release,
        configs: Payload::of(&encoded)?,
        settings,
        base,
        allow_stale: push.allow_stale,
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
/// itself is the front end's.
pub async fn edit(link: &mut Link, copy: &LocalCopy, name: Option<ConfigName>) -> Result<Editing> {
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

/// The settings file of the copy, ready for an editor: a missing file
/// starts from the template.
pub fn edit_settings(copy: &LocalCopy) -> Result<(PathBuf, Opened)> {
    let choices = copy.load()?.map_or(0, |state| state.choices);
    copy.ensure_settings()?;
    Ok((copy.settings_path().to_path_buf(), Opened { choices }))
}

/// Check the settings file after it was edited, before a push sends it.
pub fn check_settings(copy: &LocalCopy) -> Result<()> {
    copy.settings()?;
    Ok(())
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
