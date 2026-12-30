//! `vsd config`: the config files of one Installation in this directory. They
//! are compared with the installed ones by `vsdeploy_workspace::config`; the
//! editor and the questions are the CLI's.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use super::{
    at,
    settings::{self, Changing},
};
use crate::{
    confirm,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Written},
    progress::Ui,
    render::advice,
    run::{Stage, with_revision},
    scope::{Field, Scope, Unwritten},
};
use clap::Subcommand;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::{
    ConfigName, InstallationId, LogicalName, ReleaseRef, RevisionRef, settings::SettingsInput,
};
use vsdeploy_project as project;
use vsdeploy_workspace::{
    WorkspaceError,
    config::{self, Carried, Declared, Files, Source, StartedFrom},
    deploy::DeployView,
    references::BoundInstallation,
    target::InstallationOn,
    workdir::copy::{CopyError, LocalCopy, Standing},
};

#[derive(Subcommand)]
pub(crate) enum ConfigCommand {
    /// Edit one config file here, in your editor
    ///
    /// A file that is not here yet starts from the installed one, or from the
    /// example in the directory's code. Files here without an edit are
    /// brought to what is installed first. Nothing changes on the server until
    /// `vsd config apply` or `vsd deploy`.
    #[command(after_help = "Examples:\n  vsd config edit\n  \
                            vsd config edit settings.json --apply\n\n\
                            Ports and networks: `vsd installation edit`.")]
    Edit {
        /// The config to edit [default: the only one]
        #[arg(value_name = "CONFIG")]
        config: Option<ConfigName>,
        #[command(flatten)]
        on: OnInstallation,
        #[arg(long, hide = true)]
        settings: bool,
        #[arg(long, hide = true)]
        push: bool,
        /// Then do what `vsd config apply` does, with every file edited here
        #[arg(long)]
        apply: bool,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Take config files into this directory
    ///
    /// Takes the installed files, those of a Revision, or the examples of the
    /// code in the directory. Without CONFIG the files here are then exactly
    /// these. A file edited here is not replaced without a question; what it
    /// was is kept beside the others. Nothing changes on the server: what
    /// differs from the installed files is an edit, which `vsd config apply`
    /// sends.
    #[command(after_help = "Examples:\n  vsd config pull\n  \
                            vsd config pull settings.json --revision 4\n  \
                            vsd config pull settings.json --example")]
    Pull {
        /// Only this config [default: all of them]
        #[arg(value_name = "CONFIG")]
        config: Option<ConfigName>,
        #[command(flatten)]
        on: OnInstallation,
        /// Take the files of this Revision, by number, ID or ID prefix
        /// [default: the installed one, or the newest while nothing is installed]
        #[arg(long, value_name = "REVISION", conflicts_with = "example")]
        revision: Option<Written<RevisionRef>>,
        /// Take the examples of the code in the directory
        #[arg(long)]
        example: bool,
        /// Take the examples of this Release, by number, ID or ID prefix
        #[arg(long, value_name = "RELEASE", requires = "example")]
        release: Option<Written<ReleaseRef>>,
        /// Replace files edited here without a question
        #[arg(long)]
        discard_local: bool,
    },
    /// Make a new version with the files edited here and switch to it
    ///
    /// The new Revision has the installed Release, ports and networks. It is
    /// prepared and checked, then the table of what changes is shown and a
    /// confirmation asked. After a \"no\" the edits are still here. A file
    /// somebody changed on the server since it was edited here is an error:
    /// `vsd config pull CONFIG` takes that one.
    #[command(after_help = "Examples:\n  vsd config apply\n  \
                            vsd config apply --no-deploy, then vsd check and vsd promote")]
    Apply {
        #[command(flatten)]
        on: OnInstallation,
        /// Only prepare the new version; `vsd check` and `vsd promote` go on
        #[arg(long)]
        no_deploy: bool,
        /// Allow replacing this service with on_change = "confirm" (repeatable)
        #[arg(long = "restart", value_name = "SERVICE")]
        restart: Vec<LogicalName>,
        /// Send files too that still have the word CHANGEME of an example
        #[arg(long)]
        allow_changeme: bool,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// The name of `config apply` before 0.10
    #[command(hide = true)]
    Push {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        rest: Vec<String>,
    },
    /// Not needed since 0.10: `config edit` starts a file by itself
    #[command(hide = true)]
    Init {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        rest: Vec<String>,
    },
}

impl ConfigCommand {
    /// Only what makes a Revision has something `-o id` can name.
    pub(crate) fn prints_id(&self) -> bool {
        match self {
            Self::Apply { .. } => true,
            Self::Edit { .. } | Self::Pull { .. } | Self::Push { .. } | Self::Init { .. } => false,
        }
    }
}

/// What to use in place of a command of vsd 0.9.
const PUSH_GONE: &str = "`config push` is gone: `vsd config apply` sends the files edited here and \
                         switches to them, `vsd deploy` takes them along with another Release; \
                         ports and networks go with `vsd deploy` or `vsd installation set`";
const INIT_GONE: &str = "`config init` is gone: `vsd config edit CONFIG` starts a file from the \
                         installed one or from its example, `vsd config pull --example` takes all \
                         examples";

pub(crate) async fn run(command: ConfigCommand, ui: &Ui) -> Result<()> {
    match command {
        ConfigCommand::Edit {
            config,
            on,
            settings,
            push,
            apply,
            agreed,
        } => {
            if settings {
                return Err(CliError::Usage(
                    "the server keeps the ports and networks now: `vsd installation edit` changes \
                     them"
                        .into(),
                ));
            }
            if push {
                return Err(CliError::Usage("--push is called --apply now".into()));
            }
            edit(&on, config, apply.then_some(agreed), ui).await
        }
        ConfigCommand::Pull {
            config,
            on,
            revision,
            example,
            release,
            discard_local,
        } => {
            let from = From {
                revision,
                example,
                release,
            };
            pull(&on, config.as_ref(), &from, discard_local, ui).await
        }
        ConfigCommand::Apply {
            on,
            no_deploy,
            restart,
            allow_changeme,
            agreed,
        } => {
            let how = Applying {
                command: "config apply",
                no_deploy,
                restart,
                allow_changeme,
                yes: agreed.yes,
            };
            apply_alone(&on, how, ui).await
        }
        ConfigCommand::Push { rest: _ } => Err(CliError::Usage(PUSH_GONE.into())),
        ConfigCommand::Init { rest: _ } => Err(CliError::Usage(INIT_GONE.into())),
    }
}

async fn apply_alone(on: &OnInstallation, how: Applying, ui: &Ui) -> Result<()> {
    let mut stage = Stage::open(ui, Scope::installation(on)).await?;
    let installation = stage.installation().await?;
    if let Some(view) = apply(&mut stage, &installation, how).await? {
        return stage.finish(view).await;
    }
    let installation = installation.id;
    stage.finish(NothingToApply { installation }).await
}

/// `config apply` with no file edited here.
#[derive(Debug, Serialize)]
pub(crate) struct NothingToApply {
    pub(crate) installation: InstallationId,
}

fn names<'n>(files: impl IntoIterator<Item = &'n ConfigName>) -> String {
    let names: Vec<&str> = files.into_iter().map(ConfigName::as_str).collect();
    names.join(", ")
}

/// Which files here were brought to what is installed.
pub(super) fn say_refreshed(installation: &BoundInstallation, standing: &Standing) {
    if !standing.behind.is_empty() {
        eprintln!(
            "Updated here to what {} has installed: {}",
            installation.name,
            names(&standing.behind)
        );
    }
}

/// What a new version takes from here, and what it leaves.
pub(super) fn say_carried(carried: &Carried) {
    if !carried.edited.is_empty() {
        eprintln!("Takes the files edited here: {}", names(&carried.edited));
    }
    if !carried.left.is_empty() {
        eprintln!(
            "Stays here, for this Release declares no such config: {}",
            names(&carried.left)
        );
    }
}

/// Refuse to send a file with the word an example has in the place of a
/// value, unless somebody means it.
pub(super) fn no_example_values(on: InstallationOn, carried: &Carried, allow: bool) -> Result<()> {
    let files = carried.placeholders();
    if files.is_empty() || allow {
        return Ok(());
    }
    let on = Box::new(on);
    Err(WorkspaceError::ExampleValue { on, files }.into())
}

/// After another version was switched to: the files here without an edit
/// follow, and the edits are named. What was switched to stands whatever
/// this machine could write.
pub(super) async fn files_follow(stage: &mut Stage<'_>, installation: &BoundInstallation) {
    let on = advice::scope(&stage.on(installation));
    let copy = match stage.copy_here(installation) {
        Ok(Some(copy)) => copy,
        Ok(None) => return,
        Err(error) => return cannot_follow(&error, &on),
    };
    match config::refresh(&mut stage.link, &copy).await {
        Ok(Files { standing, .. }) => {
            say_refreshed(installation, &standing);
            if !standing.edited.is_empty() {
                eprintln!(
                    "Edited here and not installed: {}; `vsd config apply {on}` sends that, \
                     `vsd config pull {on}` takes the installed files",
                    names(standing.edited.keys())
                );
            }
            for file in &standing.conflicts {
                eprintln!(
                    "Edited here, and changed on the server since: {file}; `vsd config pull {file} \
                     {on}` takes the server's and keeps yours beside it"
                );
            }
        }
        Err(error) => cannot_follow(&error.into(), &on),
    }
}

fn cannot_follow(error: &CliError, on: &str) {
    eprintln!(
        "vsd: the config files here were not brought up to date: {error}; `vsd config pull {on}` \
         takes the installed ones"
    );
}

/// How `config apply` was asked for.
struct Applying {
    command: &'static str,
    no_deploy: bool,
    restart: Vec<LogicalName>,
    allow_changeme: bool,
    yes: bool,
}

/// Send the files edited here with the installed Release; `None` when there
/// are none.
async fn apply(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    how: Applying,
) -> Result<Option<DeployView>> {
    let copy = stage.copy(installation)?;
    let files = config::refresh(&mut stage.link, &copy).await?;
    say_refreshed(installation, &files.standing);
    if files.standing.edits().is_empty() {
        return Ok(None);
    }
    let Some(release) = files.over.release.filter(|_| files.over.active) else {
        return Err(CliError::Usage(format!(
            "nothing is deployed to {} yet; `vsd deploy {}` takes the files along",
            installation.name,
            advice::scope(&stage.on(installation))
        )));
    };
    let declared = Declared::by(&mut stage.link, release).await?;
    let carried = config::carry(&copy, &files, &declared)?;
    say_carried(&carried);
    no_example_values(stage.on(installation), &carried, how.allow_changeme)?;
    if carried.edited.is_empty() {
        return Ok(None);
    }
    let detail = vsdeploy_workspace::settings::of(&mut stage.link, installation.id).await?;
    let changing = Changing {
        command: how.command,
        no_deploy: how.no_deploy,
        restart: how.restart,
        yes: how.yes,
        files: Some(carried),
    };
    let input = SettingsInput::default();
    let view = settings::change(stage, installation, &detail, input, &changing).await?;
    Ok(Some(view))
}

/// Which files `config pull` takes.
struct From {
    revision: Option<Written<RevisionRef>>,
    example: bool,
    release: Option<Written<ReleaseRef>>,
}

async fn pull(
    on: &OnInstallation,
    file: Option<&ConfigName>,
    from: &From,
    discard_local: bool,
    ui: &Ui,
) -> Result<()> {
    let object = if from.example {
        (at(from.release.as_ref()), Field::Release)
    } else {
        (at(from.revision.as_ref()), Field::Revision)
    };
    let scope = Scope::installation(on).object(object.0, object.1);
    let mut stage = Stage::open(ui, scope).await?;
    let mut context = None;
    let (installation, source) = if from.example {
        let named = stage
            .place
            .release(from.release.as_ref(), Unwritten::Default);
        let (installation, release) = stage.release(named).await?;
        let source = match release {
            Some(release) => Source::Release(release.value.id),
            None => Source::Directory(project::examples(
                stage.site.copy()?.root(),
                manifest_definitions(),
            )?),
        };
        (installation, source)
    } else if let Some(chosen) = stage
        .place
        .revision(from.revision.as_ref(), Unwritten::Default)
    {
        let (installation, revision) = stage.revision(chosen).await?;
        let place = stage.context(Some(&installation));
        context = Some(with_revision(place, revision.id, &revision.label));
        (installation, Source::Revision(revision.id))
    } else {
        (stage.installation().await?, Source::Installed)
    };
    let copy = stage.copy(&installation)?;
    let link = &mut stage.link;
    let pulled = config::pull(link, &copy, &source, file, discard_local).await;
    let view = match pulled {
        Err(WorkspaceError::Copy(CopyError::Edited { files, .. })) if confirm::terminal() => {
            replace(&copy, &files).await?;
            config::pull(link, &copy, &source, file, true).await?
        }
        pulled => pulled?,
    };
    let context = context.unwrap_or_else(|| stage.context(Some(&installation)));
    stage.chose(context);
    stage.finish(view).await
}

/// Ask before edits are replaced.
async fn replace(copy: &LocalCopy, files: &[ConfigName]) -> Result<()> {
    let kept: Vec<String> = files
        .iter()
        .map(|file| copy.before(file).display().to_string())
        .collect();
    let prompt = format!(
        "Edited here and not installed: {}. Replace it? What it is now is kept in {}.",
        names(files),
        kept.join(", ")
    );
    Ok(confirm::agree(&prompt, confirm::UNCHANGED).await?)
}

/// What `config edit` did.
#[derive(Debug, Serialize)]
pub(crate) struct ConfigEditView {
    pub(crate) installation: InstallationId,
    pub(crate) file: ConfigName,
    pub(crate) path: PathBuf,
    /// What the file started from, if it was not here.
    pub(crate) started: Option<StartedFrom>,
    /// Whether it differs from the installed one now.
    pub(crate) edited: bool,
    /// The files here that were brought to what is installed first.
    pub(crate) refreshed: Vec<ConfigName>,
    /// Whether anything is installed that the edit can be applied to.
    #[serde(skip)]
    pub(crate) active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) apply: Option<DeployView>,
}

/// The examples in the directory. A manifest that is being written must not
/// keep a person from an installed file.
fn examples(stage: &Stage<'_>) -> Result<BTreeMap<ConfigName, Vec<u8>>> {
    let examples = project::examples(stage.site.copy()?.root(), manifest_definitions());
    Ok(examples.unwrap_or_else(|error| {
        eprintln!("vsd: the examples in this directory cannot be read: {error}");
        BTreeMap::new()
    }))
}

async fn edit(
    on: &OnInstallation,
    file: Option<ConfigName>,
    apply_as: Option<Agreed>,
    ui: &Ui,
) -> Result<()> {
    let mut stage = Stage::open(ui, Scope::installation(on)).await?;
    let installation = stage.installation().await?;
    let copy = stage.copy(&installation)?;
    let examples = examples(&stage)?;
    let editing = config::edit(&mut stage.link, &copy, file, &examples).await?;
    say_refreshed(&installation, &editing.standing);
    if let Some(from) = editing.started {
        let from = match from {
            StartedFrom::Installed => "the installed one",
            StartedFrom::Example => "its example",
        };
        eprintln!("{} starts from {from}", editing.file);
    }
    run_editor(&editing.path, ui).await?;
    let edited = config::edited(&copy, &editing)?;
    let apply = match apply_as {
        Some(agreed) => {
            let how = Applying {
                command: "config edit --apply",
                no_deploy: false,
                restart: Vec::new(),
                allow_changeme: false,
                yes: agreed.yes,
            };
            apply(&mut stage, &installation, how).await?
        }
        None => None,
    };
    let view = ConfigEditView {
        installation: installation.id,
        file: editing.file,
        path: editing.path,
        started: editing.started,
        edited: edited && apply.is_none(),
        refreshed: editing.standing.behind,
        active: editing.active,
        apply,
    };
    stage.finish(view).await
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
