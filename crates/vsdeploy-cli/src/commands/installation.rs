//! `vsd installation`: the Installations of the Project on a Target. The
//! Installation is the object of the group, so `show` and `remove` take it
//! as their argument, not as `-i`.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::{
    confirm::{self, Weight},
    error::Result,
    options::{Agreed, OnInstallation, OnTarget, Waiting, Written},
    progress::Ui,
    run::{Action, Stage, on_target},
    scope::{Chosen, Origin, Scope},
};
use clap::Subcommand;
use vsdeploy_domain::{InstallationName, resource::ResourceState};
use vsdeploy_protocol::{InstallationSelector, PageLimit};
use vsdeploy_workspace::{WorkspaceError, installations, references::BoundInstallation};

#[derive(Subcommand)]
pub(crate) enum InstallationCommand {
    /// Create an empty Installation of the Project
    Create {
        /// Name of the new Installation; unique in the Project, never hex
        /// digits only
        #[arg(value_name = "NAME")]
        name: InstallationName,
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
        on: OnTarget,
        /// Rows per page (1 to 500)
        #[arg(long, value_name = "COUNT", default_value_t = 20)]
        limit: u16,
        /// Only Installations after this row: the name of the last one shown
        #[arg(long, value_name = "NAME")]
        after: Option<InstallationName>,
    },
    /// Show an Installation with its resources and newest Revision
    Show {
        /// The Installation, by name, ID or ID prefix [context;
        /// VSD_INSTALLATION]
        #[arg(value_name = "INSTALLATION")]
        installation: Option<Written<InstallationSelector>>,
        #[command(flatten)]
        on: OnTarget,
    },
    /// Remove an Installation with its resources and configuration
    #[command(visible_alias = "rm")]
    Remove {
        /// The Installation, by name, ID or ID prefix
        #[arg(value_name = "INSTALLATION")]
        installation: Written<InstallationSelector>,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
}

pub(crate) async fn run(command: InstallationCommand, ui: &Ui) -> Result<()> {
    match command {
        InstallationCommand::Create {
            name,
            on,
            waiting,
            agreed,
        } => create(name, &on, (!waiting.no_wait, agreed.yes), ui).await,
        InstallationCommand::List { on, limit, after } => {
            let on = on_target(&on);
            let mut stage = Stage::open(ui, Scope::target(&on)).await?;
            let limit = PageLimit::new(limit)?;
            let page = installations::list(&mut stage.link, limit, after).await?;
            stage.finish(page).await
        }
        InstallationCommand::Show { installation, on } => {
            let on = OnInstallation { on, installation };
            let mut stage = Stage::open(ui, Scope::installation(&on)).await?;
            let installation = stage.installation().await?;
            let detail = installations::show(&mut stage.link, installation.id).await?;
            stage.finish(detail).await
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

async fn create(
    name: InstallationName,
    on: &OnTarget,
    (wait, yes): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let on = on_target(on);
    let mut stage = Stage::open(ui, Scope::target(&on)).await?;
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
    let answer = installations::create(&mut stage.link, name, wait).await?;
    stage.sent(answer, wait).await
}

async fn remove(on: &OnInstallation, (wait, yes): (bool, bool), ui: &Ui) -> Result<()> {
    let scope = Scope::installation(on).unattended(yes);
    let mut stage = Stage::open(ui, scope).await?;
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
/// its name is asked for whatever the person's setting; otherwise the
/// command asks as every removal does.
async fn confirm_removal(
    stage: &mut Stage<'_>,
    action: &Action<'_>,
    installation: &BoundInstallation,
) -> Result<()> {
    if action.yes {
        return Ok(());
    }
    let detail = installations::show(&mut stage.link, installation.id).await?;
    let volumes: Vec<String> = detail
        .resources
        .iter()
        .filter(|(_, resource)| !matches!(resource.state, ResourceState::Reserved))
        .map(|(name, _)| name.to_string())
        .collect();
    if volumes.is_empty() {
        return Ok(stage.asking(action).ask().await?);
    }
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
    confirm::type_name(&format!("Removing {loss}."), name, "nothing was removed").await?;
    Ok(())
}
