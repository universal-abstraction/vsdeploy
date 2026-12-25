//! `vsd network`: the networks of a Target's Store, which services of its
//! Installations join (`[networks]` of their settings). A network belongs to
//! no Project, so these commands run in any directory; inside a working copy
//! its context gives the Target.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::{
    confirm::Weight,
    error::Result,
    options::{Agreed, OnTarget, Waiting},
    progress::Ui,
    run::{Action, Stage, on_target},
    scope::{Chosen, Origin, Scope},
};
use clap::Subcommand;
use vsdeploy_domain::NetworkName;
use vsdeploy_protocol::PageLimit;
use vsdeploy_workspace::networks;

#[derive(Subcommand)]
pub(crate) enum NetworkCommand {
    /// Create a network that services of any Installation may join
    Create {
        /// Name of the new network; unique in the Store, and never changed
        #[arg(value_name = "NAME")]
        name: NetworkName,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// List the Store's networks by name
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnTarget,
        /// Rows per page (1 to 500)
        #[arg(long, value_name = "COUNT", default_value_t = 20)]
        limit: u16,
        /// Only networks after this row: the name of the last one shown
        #[arg(long, value_name = "NAME")]
        after: Option<NetworkName>,
    },
    /// Show a network
    Show {
        /// The network, by name
        #[arg(value_name = "NAME")]
        name: NetworkName,
        #[command(flatten)]
        on: OnTarget,
    },
    /// Remove a network no Installation uses
    #[command(visible_alias = "rm")]
    Remove {
        /// The network, by name
        #[arg(value_name = "NAME")]
        name: NetworkName,
        #[command(flatten)]
        on: OnTarget,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
}

pub(crate) async fn run(command: NetworkCommand, ui: &Ui) -> Result<()> {
    match command {
        NetworkCommand::Create {
            name,
            on,
            waiting,
            agreed,
        } => {
            let on = on_target(&on);
            let mut stage = Stage::on_store(ui, Scope::target(&on)).await?;
            let action = action("network create", Weight::Changes, &name, agreed);
            let context = stage.context(None);
            stage.begin(&action, context).await?;
            let wait = !waiting.no_wait;
            let answer = networks::create(&mut stage.link, name, wait).await?;
            stage.sent(answer, wait).await
        }
        NetworkCommand::List { on, limit, after } => {
            let on = on_target(&on);
            let mut stage = Stage::on_store(ui, Scope::target(&on)).await?;
            let limit = PageLimit::new(limit)?;
            let page = networks::list(&mut stage.link, limit, after).await?;
            stage.finish(page).await
        }
        NetworkCommand::Show { name, on } => {
            let on = on_target(&on);
            let mut stage = Stage::on_store(ui, Scope::target(&on)).await?;
            let network = networks::show(&mut stage.link, name).await?;
            stage.finish(network).await
        }
        NetworkCommand::Remove {
            name,
            on,
            waiting,
            agreed,
        } => {
            let on = on_target(&on);
            let scope = Scope::target(&on).unattended(agreed.yes);
            let mut stage = Stage::on_store(ui, scope).await?;
            let network = networks::show(&mut stage.link, name).await?;
            let action = action(
                "network remove",
                Weight::Removes,
                &network.summary.name,
                agreed,
            );
            let context = stage.context(None);
            stage.begin(&action, context).await?;
            let wait = !waiting.no_wait;
            let answer = networks::remove(&mut stage.link, network.summary.id, wait).await?;
            stage.sent(answer, wait).await
        }
    }
}

fn action(
    command: &'static str,
    weight: Weight,
    name: &NetworkName,
    agreed: Agreed,
) -> Action<'static> {
    Action {
        command,
        weight,
        installation: None,
        object: Some(Chosen {
            value: name.to_string(),
            origin: Origin::Written,
        }),
        yes: agreed.yes,
    }
}
