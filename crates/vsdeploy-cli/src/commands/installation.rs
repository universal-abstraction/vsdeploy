//! `vsd installation`: the Installations of the Project on a Target. The
//! Installation is the object of the group, so `show` and `remove` take it
//! as their argument, not as `-i`.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use super::settings::{self, Changing};
use crate::{
    address::Address,
    confirm::{self, Question, Weight},
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, OnProject, OnTarget, Values, Waiting, Written},
    progress::Ui,
    run::{Action, Stage, on_target},
    scope::{Chosen, Origin, Scope},
};
use clap::Subcommand;
use serde::Serialize;
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    InstallationId, InstallationName, LogicalName,
    settings::{SettingsChange, SettingsInput},
};
use vsdeploy_project::installations::{delivery, file_of, rewrite};
use vsdeploy_protocol::PageLimit;
use vsdeploy_workspace::{
    WorkspaceError, installations,
    references::BoundInstallation,
    settings::{of as values_of, of_new, text::exported},
};

#[derive(Subcommand)]
pub(crate) enum InstallationCommand {
    /// Create an Installation of the Project and settle its ports and networks
    ///
    /// The Project's newest Release says which ports it has and which
    /// networks it needs. Their values come from the options, from
    /// deploy/installations/NAME.toml if the Project has that file, and for
    /// the rest a terminal is asked. Without a terminal, or with --yes, a
    /// port nobody named stays closed and a network nobody named is an
    /// error.
    #[command(after_help = "Examples:\n  vsd installation create production\n  \
                            vsd installation create staging --port app.http=3456 --network edge=proxy")]
    Create {
        /// Name of the new Installation; unique in the Project, never hex
        /// digits only
        #[arg(value_name = "NAME")]
        name: InstallationName,
        #[command(flatten)]
        values: Values,
        /// Take the values from this file [default:
        /// deploy/installations/NAME.toml, if there is one]
        #[arg(long, value_name = "FILE")]
        settings: Option<PathBuf>,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// List the Project's Installations, newest first, with what runs
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnProject,
        /// Rows per page (1 to 500)
        #[arg(long, value_name = "COUNT", default_value_t = 20)]
        limit: u16,
        /// Only Installations after this row: the name of the last one shown
        #[arg(long, value_name = "NAME")]
        after: Option<InstallationName>,
    },
    /// Show an Installation with its resources and newest Revision
    Show {
        /// The Installation: its name, ID or ID prefix,
        /// PROJECT/INSTALLATION or REMOTE/STORE/PROJECT/INSTALLATION;
        /// outside a Project directory one word is a Project that has only
        /// one [context; VSD_INSTALLATION]
        #[arg(value_name = "INSTALLATION")]
        installation: Option<Written<Address>>,
        #[command(flatten)]
        on: OnTarget,
    },
    /// Change the ports and networks of an Installation in your editor
    ///
    /// Opens the values the server has now. Saving shows what changes and,
    /// where the Installation runs, deploys it: a new Revision with the same
    /// Release and configs.
    #[command(after_help = "Examples:\n  vsd installation edit\n  \
                            vsd installation edit production")]
    Edit {
        /// The Installation, by name, ID, ID prefix or address [context;
        /// VSD_INSTALLATION]
        #[arg(value_name = "INSTALLATION")]
        installation: Option<Written<Address>>,
        #[command(flatten)]
        deploying: Deploying,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Change some ports or networks of an Installation
    ///
    /// What no option names stays. Where the Installation runs, the change
    /// is deployed: a new Revision with the same Release and configs.
    #[command(
        after_help = "Examples:\n  vsd installation set --port app.http=3457\n  \
                            vsd installation set production --network edge=proxy\n  \
                            vsd installation set production --port app.admin=false"
    )]
    Set {
        /// The Installation, by name, ID, ID prefix or address [context;
        /// VSD_INSTALLATION]
        #[arg(value_name = "INSTALLATION")]
        installation: Option<Written<Address>>,
        #[command(flatten)]
        values: Values,
        #[command(flatten)]
        deploying: Deploying,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Write the ports and networks the server has into a file for Git
    ///
    /// The file is deploy/installations/NAME.toml. One that exists keeps its
    /// comments; only values that differ change.
    Export {
        /// The Installation, by name, ID, ID prefix or address [context;
        /// VSD_INSTALLATION]
        #[arg(value_name = "INSTALLATION")]
        installation: Option<Written<Address>>,
        /// Write this file instead
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        #[command(flatten)]
        on: OnTarget,
    },
    /// Remove an Installation with its resources and configuration
    #[command(visible_alias = "rm")]
    Remove {
        /// The Installation, by name, ID, ID prefix or address
        #[arg(value_name = "INSTALLATION")]
        installation: Written<Address>,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
}

/// How a change of an Installation is deployed.
#[derive(clap::Args)]
pub(crate) struct Deploying {
    /// Only make the Revision; `vsd deploy` starts it later
    #[arg(long)]
    no_deploy: bool,
    /// Allow replacing this service with on_change = "confirm" (repeatable)
    #[arg(long = "restart", value_name = "SERVICE", conflicts_with = "no_deploy")]
    restart: Vec<LogicalName>,
}
impl Deploying {
    fn of(self, command: &'static str, agreed: Agreed) -> Changing {
        Changing {
            command,
            no_deploy: self.no_deploy,
            restart: self.restart,
            yes: agreed.yes,
        }
    }
}

/// What `installation export` wrote.
#[derive(Debug, Serialize)]
pub(crate) struct ExportView {
    pub(crate) installation: InstallationId,
    pub(crate) path: PathBuf,
    /// Whether the file differs from the one before.
    pub(crate) changed: bool,
}

/// `installation edit` that changed nothing.
#[derive(Debug, Serialize)]
pub(crate) struct Unchanged {
    pub(crate) installation: InstallationId,
}

pub(crate) async fn run(command: InstallationCommand, ui: &Ui) -> Result<()> {
    match command {
        InstallationCommand::Create {
            name,
            values,
            settings,
            on,
            waiting,
            agreed,
        } => {
            let start = (values.change()?, settings.as_deref());
            create(name, start, &on, (!waiting.no_wait, agreed.yes), ui).await
        }
        InstallationCommand::Edit {
            installation,
            deploying,
            on,
            agreed,
        } => {
            let how = deploying.of("installation edit", agreed);
            edit(&OnInstallation { on, installation }, &how, ui).await
        }
        InstallationCommand::Set {
            installation,
            values,
            deploying,
            on,
            agreed,
        } => {
            let how = deploying.of("installation set", agreed);
            let on = OnInstallation { on, installation };
            set(&on, &values, &how, ui).await
        }
        InstallationCommand::Export {
            installation,
            file,
            on,
        } => write_file(&OnInstallation { on, installation }, file, ui).await,
        InstallationCommand::List { on, limit, after } => list(&on, limit, after, ui).await,
        InstallationCommand::Show { installation, on } => {
            show(&OnInstallation { on, installation }, ui).await
        }
        InstallationCommand::Remove {
            installation,
            on,
            waiting,
            agreed,
        } => {
            let on = OnInstallation {
                on,
                installation: Some(installation),
            };
            remove(&on, (!waiting.no_wait, agreed.yes), ui).await
        }
    }
}

async fn list(on: &OnProject, limit: u16, after: Option<InstallationName>, ui: &Ui) -> Result<()> {
    let target = on_target(&on.on);
    let scope = Scope::project(&target, on.project.as_ref());
    let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
    let limit = PageLimit::new(limit)?;
    let page = installations::list(&mut stage.link, limit, after).await?;
    stage.finish(page).await
}

async fn show(on: &OnInstallation, ui: &Ui) -> Result<()> {
    let mut stage = Stage::reach(ui, Scope::installation(on), Effect::Reads).await?;
    let installation = stage.installation().await?;
    let detail = installations::show(&mut stage.link, installation.id).await?;
    stage.finish(detail).await
}

async fn edit(on: &OnInstallation, how: &Changing, ui: &Ui) -> Result<()> {
    let mut stage = Stage::reach(ui, Scope::installation(on), Effect::Changes).await?;
    let installation = stage.installation().await?;
    if let Some(view) = settings::edit(&mut stage, &installation, how).await? {
        return stage.finish(view).await;
    }
    let installation = installation.id;
    stage.finish(Unchanged { installation }).await
}

async fn set(on: &OnInstallation, values: &Values, how: &Changing, ui: &Ui) -> Result<()> {
    let change = values.change()?;
    if change.is_empty() {
        return Err(CliError::Usage(
            "name a value to change: --port, --network or --alias; `vsd installation edit` opens \
             all of them in an editor"
                .into(),
        ));
    }
    let mut stage = Stage::reach(ui, Scope::installation(on), Effect::Changes).await?;
    let installation = stage.installation().await?;
    let detail = values_of(&mut stage.link, installation.id).await?;
    let view = settings::change(&mut stage, &installation, &detail, change.into(), how).await?;
    stage.finish(view).await
}

/// `installation export`.
async fn write_file(on: &OnInstallation, file: Option<PathBuf>, ui: &Ui) -> Result<()> {
    let scope = Scope::installation(on);
    let mut stage = if file.is_some() {
        // Its place needs no Project directory.
        Stage::reach(ui, scope, Effect::Reads).await?
    } else {
        Stage::open(ui, scope).await?
    };
    let installation = stage.installation().await?;
    let detail = values_of(&mut stage.link, installation.id).await?;
    let path = match file {
        Some(path) => path,
        None => file_of(stage.site.copy()?.root(), &installation.name),
    };
    let changed = rewrite(&path, |before| {
        exported(before, &installation.name, &detail.settings)
    })?;
    let installation = installation.id;
    let view = ExportView {
        installation,
        path,
        changed,
    };
    stage.finish(view).await
}

async fn create(
    name: InstallationName,
    (options, file): (SettingsChange, Option<&Path>),
    on: &OnTarget,
    (wait, yes): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let on = on_target(on);
    let mut stage = Stage::open(ui, Scope::target(&on)).await?;
    let file = settings::file_of_new(&stage, &name, file)?;
    let mut change = options;
    if let Some(view) = of_new(&mut stage.link).await?
        && !yes
        && confirm::terminal()
    {
        // Before the questions, not after the last answer.
        installations::name_free(&mut stage.link, &name).await?;
        let mut given: SettingsChange = change.clone();
        given.extend(file.iter().flat_map(|(_, values)| values.iter().cloned()));
        let answers = settings::ask(&mut stage, &view, &given).await?;
        change.extend(answers.iter().cloned());
    }
    let action = Action {
        command: "installation create",
        weight: Weight::Changes,
        installation: None,
        object: Some(Chosen {
            value: name.to_string(),
            origin: Origin::Written,
        }),
        yes,
    };
    let context = stage.context(None);
    stage.begin(&action, context).await?;
    if let Some((path, values)) = &file {
        eprintln!("Values from {}:", settings::typed(path));
        settings::show(values);
    }
    let start = SettingsInput {
        change,
        file: file.map(|(path, values)| delivery(&path, values, None, false)),
        seen: None,
    };
    let answer = installations::create(&mut stage.link, name, start, wait).await?;
    if let Some(id) = answer.installation_made() {
        settings::keep_copy(&mut stage, id).await;
    }
    stage.sent(answer, wait).await
}

async fn remove(on: &OnInstallation, (wait, yes): (bool, bool), ui: &Ui) -> Result<()> {
    let scope = Scope::installation(on).unattended(yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command: "installation remove",
        weight: Weight::Removes,
        installation: Some(&installation),
        object: None,
        yes,
    };
    eprintln!("{}", stage.acting(&action));
    confirm_removal(&mut stage, &action, &installation).await?;
    // A removal never makes its object current: the context stays the
    // Target's, and the Installation is cleared from it once it is gone.
    let context = stage.context(None);
    stage.link.record(context);
    let answer = installations::remove(&mut stage.link, installation.id, wait).await?;
    stage.sent(answer, wait).await
}

/// Removing an Installation deletes its volumes for good: when it has any,
/// its name is asked for whatever the person's setting, on a protected
/// Target its whole address; otherwise the
/// command asks as every removal does.
async fn confirm_removal(
    stage: &mut Stage<'_>,
    action: &Action<'_>,
    installation: &BoundInstallation,
) -> Result<()> {
    if action.yes {
        return Ok(());
    }
    let volumes = installations::lost_with(&mut stage.link, installation.id).await?;
    let volumes: Vec<&str> = volumes.iter().map(LogicalName::as_str).collect();
    if volumes.is_empty() {
        return Ok(stage.asking(action).ask().await?);
    }
    let asking = stage.asking(action);
    let name = &installation.name;
    // A Store backup holds the configuration, never the data: say so here,
    // where the data goes.
    let loss = format!(
        "{name} deletes its volumes {} for good (a Store backup does not hold them)",
        volumes.join(", ")
    );
    if !confirm::terminal() {
        let refusal = format!("removing {loss}; pass --yes to confirm");
        return Err(WorkspaceError::NotConfirmed(refusal).into());
    }
    let answer = match (asking.question, &asking.address) {
        (Question::Address, Some(address)) => address,
        (Question::Address | Question::Agree | Question::None, _) => name.as_str(),
    };
    confirm::type_out(&format!("Removing {loss}."), answer, "nothing was removed").await?;
    Ok(())
}
