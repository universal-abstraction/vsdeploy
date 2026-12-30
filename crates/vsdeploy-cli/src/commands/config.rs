//! `vsd config`: the configuration of one Installation between its copy in
//! the working copy and the server. The editor is the CLI's; what the copy
//! holds and what a push sends is `vsdeploy_workspace::config`.
use super::at;
use crate::{
    confirm::Weight,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Values, Waiting, Written},
    progress::Ui,
    run::{Action, Stage, release_at, release_label, with_revision},
    scope::{Chosen, Field, Origin, Scope, Unwritten},
};
use clap::Subcommand;
use serde::Serialize;
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    ConfigName, InstallationId, ReleaseId, ReleaseRef, RevisionRef, settings::SettingsChange,
};
use vsdeploy_protocol::selector::RevisionLookup;
use vsdeploy_workspace::{
    config::{self, ConfigPushView, InitRelease, Opened, Push},
    operations,
    references::{BoundInstallation, BoundRelease},
    workdir::copy::LocalCopy,
};

#[derive(Subcommand)]
pub(crate) enum ConfigCommand {
    /// Start the local copy from the Release's example files
    ///
    /// Files the copy already has are never replaced. A new copy is for the
    /// context's Release, else the Project's newest; an existing copy keeps
    /// its own unless --release moves it.
    Init {
        #[command(flatten)]
        on: OnInstallation,
        /// The Release the copy is for, by number, ID or ID prefix [default:
        /// the copy's; for a new copy the context's, else the newest]
        #[arg(long, value_name = "RELEASE")]
        release: Option<Written<ReleaseRef>>,
    },
    /// Open one config of the local copy in your editor
    #[command(after_help = "Examples:\n  vsd config edit\n  \
                            vsd config edit settings.json --push\n\n\
                            Ports and networks: `vsd installation edit`.")]
    Edit {
        /// A config the Release declares [default: its only one]
        #[arg(value_name = "CONFIG")]
        config: Option<ConfigName>,
        #[command(flatten)]
        on: OnInstallation,
        #[arg(long, hide = true)]
        settings: bool,
        /// Push the whole local copy after the editor closes
        #[arg(long)]
        push: bool,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Send the whole local copy as a new Revision of the Installation
    Push {
        #[command(flatten)]
        on: OnInstallation,
        /// Send the copy for this Release, by number, ID or ID prefix; the
        /// copy then follows it [default: the copy's]
        #[arg(long, value_name = "RELEASE")]
        release: Option<Written<ReleaseRef>>,
        /// Push although the Installation's newest Revision is no longer
        /// this copy's base
        #[arg(long)]
        allow_stale: bool,
        /// Push for a Release whose code a rollback left
        #[arg(long)]
        allow_rolled_back: bool,
        #[command(flatten)]
        values: Values,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Replace the local copy with a Revision's files
    Pull {
        #[command(flatten)]
        on: OnInstallation,
        /// The Revision to pull, by number, ID or ID prefix [default: the
        /// installed one, or the newest while nothing is installed]
        #[arg(long, value_name = "REVISION")]
        revision: Option<Written<RevisionRef>>,
        /// Replace the local copy although it has changes that were never
        /// pushed
        #[arg(long)]
        discard_local: bool,
    },
}

impl ConfigCommand {
    /// Only a push creates something `-o id` can name.
    pub(crate) fn prints_id(&self) -> bool {
        match self {
            Self::Push { .. } => true,
            Self::Edit { push, .. } => *push,
            Self::Init { .. } | Self::Pull { .. } => false,
        }
    }
}

pub(crate) async fn run(command: ConfigCommand, ui: &Ui) -> Result<()> {
    match command {
        ConfigCommand::Init { on, release } => init(&on, release.as_ref(), ui).await,
        ConfigCommand::Edit {
            config,
            on,
            settings,
            push,
            agreed,
        } => {
            if settings {
                return Err(CliError::Usage(
                    "the server keeps the ports and networks now: `vsd installation edit` changes \
                     them"
                        .into(),
                ));
            }
            let editing = Editing {
                config,
                push,
                agreed,
            };
            edit(&on, editing, ui).await
        }
        ConfigCommand::Push {
            on,
            release,
            allow_stale,
            allow_rolled_back,
            values,
            waiting,
            agreed,
        } => {
            let change = values.change()?;
            let scope = Scope::installation(&on).object(at(release.as_ref()), Field::Release);
            let mut stage = Stage::open(ui, scope).await?;
            let named = stage.place.release(release.as_ref(), Unwritten::Default);
            let (installation, release) = stage.release(named).await?;
            let copy = stage.copy(&installation)?;
            let sending = Sending {
                release,
                allow_stale,
                allow_rolled_back,
                change,
                edited: None,
                wait: !waiting.no_wait,
                agreed,
            };
            let wait = sending.wait;
            let view = send(&mut stage, &copy, &installation, sending).await?;
            let operation = view.operation.operation.clone();
            stage.sent_as(view, operation, wait).await
        }
        ConfigCommand::Pull {
            on,
            revision,
            discard_local,
        } => pull(&on, revision.as_ref(), discard_local, ui).await,
    }
}

async fn init(on: &OnInstallation, release: Option<&Written<ReleaseRef>>, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(on).object(at(release), Field::Release);
    let mut stage = Stage::open(ui, scope).await?;
    let named = stage.place.release(release, Unwritten::Default);
    let (installation, named) = stage.release(named).await?;
    let copy = stage.copy(&installation)?;
    // A new copy starts from the context's Release; an existing one keeps
    // its own, also one a pull made while this command ran: the workspace
    // decides that under the copy's lock.
    let lineage = stage.place.lineage();
    let context = lineage.and_then(|entry| Some((entry.release.clone()?, entry.serial)));
    let (chosen, origin) = match (&named, &context) {
        (Some(release), _) => (Some(InitRelease::Chosen(release.value.id)), release.origin),
        (None, Some((release, serial))) => (
            Some(InitRelease::ForNew(release.id)),
            Origin::Entry(*serial),
        ),
        (None, None) => (None, Origin::Default),
    };
    let view = match config::init(&mut stage.link, &copy, chosen).await {
        Ok(view) => view,
        Err(error) => return Err(stage.unresolved(error, origin)),
    };
    // The copy's Release is what the next commands of this Installation
    // work with: the context says so (D31).
    let known = named
        .map(|release| release_at(&release.value))
        .or(context.map(|(release, _)| release));
    let release = stage.release_at(view.release, known).await?;
    let mut context = stage.context(Some(&installation));
    context.release = Some(release);
    stage.chose(context);
    stage.finish(view).await
}

async fn pull(
    on: &OnInstallation,
    revision: Option<&Written<RevisionRef>>,
    discard_local: bool,
    ui: &Ui,
) -> Result<()> {
    let scope = Scope::installation(on).object(at(revision), Field::Revision);
    let mut stage = Stage::open(ui, scope).await?;
    let chosen = stage
        .place
        .revision(revision, Unwritten::Default)
        .unwrap_or_else(|| Chosen::default(RevisionLookup::Newest));
    let (installation, revision) = stage.revision(chosen).await?;
    let copy = stage.copy(&installation)?;
    let link = &mut stage.link;
    let view = config::pull(link, &copy, Some(revision.id), discard_local).await?;
    let context = stage.context(Some(&installation));
    stage.chose(with_revision(context, revision.id, &revision.label));
    stage.finish(view).await
}

/// How a push was asked for.
struct Sending {
    release: Option<Chosen<BoundRelease>>,
    allow_stale: bool,
    allow_rolled_back: bool,
    change: SettingsChange,
    edited: Option<Opened>,
    wait: bool,
    agreed: Agreed,
}

/// Say what a push acts on, ask if the Target is protected, and send the
/// copy. With a Release named, the context's Release is that one.
async fn send(
    stage: &mut Stage<'_>,
    copy: &LocalCopy,
    installation: &BoundInstallation,
    mut sending: Sending,
) -> Result<ConfigPushView> {
    let action = Action {
        command: "config push",
        weight: Weight::Changes,
        installation: Some(installation),
        object: sending.release.as_ref().map(|release| Chosen {
            value: release_label(&release.value.label),
            origin: release.origin,
        }),
        yes: sending.agreed.yes,
    };
    if !sending.agreed.yes {
        let release = match &sending.release {
            Some(release) => release.value.id,
            None => copy.state()?.release,
        };
        let change = &mut sending.change;
        super::settings::ask_new_networks(stage, installation, release, change).await?;
    }
    let mut context = stage.context(Some(installation));
    if let Some(release) = &sending.release {
        context.release = Some(release_at(&release.value));
    }
    stage.begin(&action, context).await?;
    let push = Push {
        release: sending.release.map(|release| release.value.id),
        allow_stale: sending.allow_stale,
        allow_rolled_back: sending.allow_rolled_back,
        input: sending.change.into(),
        edited: sending.edited,
        wait: sending.wait,
    };
    Ok(config::push(&mut stage.link, copy, installation, push).await?)
}

/// How `config edit` was asked for.
struct Editing {
    config: Option<ConfigName>,
    push: bool,
    agreed: Agreed,
}

/// What `config edit` did.
#[derive(Debug, Serialize)]
pub(crate) struct ConfigEditView {
    pub(crate) installation: InstallationId,
    pub(crate) release: ReleaseId,
    pub(crate) file: ConfigName,
    pub(crate) path: PathBuf,
    /// Whether the file now differs from the Revision the copy last pulled
    /// or pushed (always for a file that was never pushed).
    pub(crate) differs_from_pushed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) push: Option<ConfigPushView>,
}

async fn edit(on: &OnInstallation, editing: Editing, ui: &Ui) -> Result<()> {
    let mut stage = Stage::open(ui, Scope::installation(on)).await?;
    let installation = stage.installation().await?;
    let copy = stage.copy(&installation)?;
    // The push of what the editor saved, if one is asked for.
    let sending = |opened| {
        editing.push.then_some(Sending {
            release: None,
            allow_stale: false,
            allow_rolled_back: false,
            change: SettingsChange::default(),
            edited: Some(opened),
            wait: true,
            agreed: editing.agreed,
        })
    };
    let edited = config::edit(&mut stage.link, &copy, &installation, editing.config).await?;
    run_editor(&edited.path, ui).await?;
    let push = pushed(&mut stage, &copy, &installation, sending(edited.opened)).await?;
    // Read after the push: a push that succeeded is what the copy is now
    // based on.
    let differs_from_pushed = config::differs_from_pushed(&copy, &edited.file)?;
    let view = ConfigEditView {
        installation: installation.id,
        release: edited.release,
        file: edited.file,
        path: edited.path,
        differs_from_pushed,
        push,
    };
    stage.finish(view).await
}

/// The push after an edit, waited for; one that did not succeed is the
/// command's error.
async fn pushed(
    stage: &mut Stage<'_>,
    copy: &LocalCopy,
    installation: &BoundInstallation,
    sending: Option<Sending>,
) -> Result<Option<ConfigPushView>> {
    let Some(sending) = sending else {
        return Ok(None);
    };
    let view = send(stage, copy, installation, sending).await?;
    operations::into_outcome(stage.link.target(), view.operation.clone())?;
    Ok(Some(view))
}

/// The editor: `$VISUAL`, else `$EDITOR`, else `vi`, split into words so
/// that `code --wait` works.
fn editor(visual: Option<String>, editor: Option<String>) -> Vec<String> {
    [visual, editor]
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .find(|words| !words.is_empty())
        .unwrap_or_else(|| vec!["vi".to_owned()])
}

pub(super) async fn run_editor(path: &Path, ui: &Ui) -> Result<()> {
    let words = editor(std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok());
    let (program, arguments) = words
        .split_first()
        .ok_or_else(|| CliError::Usage("no editor".into()))?;
    let running = tokio::process::Command::new(program)
        .args(arguments)
        .arg(path)
        .status();
    let interrupts = &ui.progress.interrupts;
    let status = interrupts.lent_to(running).await?.map_err(|source| {
        CliError::Usage(format!("cannot start the editor {program}: {source}"))
    })?;
    if !status.success() {
        return Err(CliError::Usage(format!(
            "the editor {program} ended with {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_is_visual_then_editor_then_vi_split_into_words() {
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            editor(some("code --wait"), some("nano")),
            ["code", "--wait"]
        );
        assert_eq!(editor(None, some("nano")), ["nano"]);
        assert_eq!(editor(some("  "), some("nano")), ["nano"]);
        assert_eq!(editor(None, None), ["vi"]);
    }
}
