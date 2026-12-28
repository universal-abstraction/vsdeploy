//! `vsd status`: one answer for what runs and what is pending. For one
//! Installation it reads the server and the configuration copy; when the
//! server does not answer, it still says what the copy holds. With no
//! Installation to go by, or with `--all`, it is the tree of every Store
//! (`crate::commands::tree`).
use crate::{
    address::Settled,
    commands::tree::{self, Depth},
    elsewhere::{self, Effect, Seeking},
    error::{CliError, Problem, Result},
    options::{OnAddress, Written},
    output,
    progress::Ui,
    run::{self, Ground, Site, Stage},
    scope::{Place, Scope, ScopeError, Variables},
};
use serde::Serialize;
use vsdeploy_workspace::{
    status::{self, CopySide, ServerSide},
    target::{InstallationOn, Target},
    workdir::context::InstallationAt,
};

#[derive(clap::Args)]
pub(crate) struct StatusArgs {
    #[command(flatten)]
    on: OnAddress,
    /// Show every Project on every server, also in a Project directory;
    /// with -t, on that Store
    #[arg(short = 'a', long, conflicts_with_all = ["address", "installation"])]
    all: bool,
    /// The last level to show, by name or as a number from 1 (server) to 5
    /// (service); server, store and project are levels of the tree only
    #[arg(short, long, value_enum, default_value_t = Depth::Installation)]
    depth: Depth,
}

/// One Installation.
#[derive(Debug, Serialize)]
pub(crate) struct Status {
    pub(crate) target: Target,
    /// `None` when only the server knows which one the command names.
    pub(crate) installation: Option<InstallationAt>,
    /// `None` when the server did not answer.
    pub(crate) server: Option<ServerSide>,
    /// Why it did not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) server_error: Option<Problem>,
    /// `None` when the Installation is not known without the server, and
    /// for one of another Project than the directory's.
    pub(crate) copy: Option<CopySide>,
    /// Where the command acts, for the text form: "box/main/app/web".
    #[serde(skip)]
    pub(crate) place: String,
    /// The same for a command; `None` when the server did not answer.
    #[serde(skip)]
    pub(crate) on: Option<InstallationOn>,
    /// It is the directory's Project, which may have a local copy.
    #[serde(skip)]
    pub(crate) own: bool,
    #[serde(skip)]
    pub(crate) detailed: bool,
}

pub(crate) async fn run(args: &StatusArgs, ui: &Ui) -> Result<()> {
    let ground = Ground::anywhere()?;
    let on = args.on.scope();
    let scope = Scope::installation(&on);
    let settled = ground.settle(&scope);
    // Outside a Project nothing names an Installation.
    let nameless = matches!(settled, Err(CliError::Scope(ScopeError::Nameless)));
    let above = args.depth < Depth::Installation;
    if args.all || nameless || (above && on.installation.is_none()) {
        let home = ground.home.clone();
        let target = match &on.on.target {
            Some(Written::Value(target)) => Some(target.clone()),
            Some(Written::At(_)) => Some(ground.site()?.place(&Scope::target(&on))?.target.value),
            None if args.all || !nameless => None,
            None => Variables::read().target()?.map(|chosen| chosen.value),
        };
        return tree::show(&home, target, args.depth, ui).await;
    }
    if above {
        return Err(CliError::Usage(
            "an address names one Installation; --depth server, store and project show the tree"
                .into(),
        ));
    }
    let stage = match settled? {
        Settled::Here { .. } => here(ground.site()?, &scope, ui).await?,
        Settled::Elsewhere(wanted) => {
            let seeking = Seeking {
                effect: Effect::Reads,
                typed: &ui.typed,
            };
            let sought = elsewhere::seek(&ground.home, wanted, seeking).await?;
            Stage::found(ui, ground, sought)?
        }
    };
    one(stage, args.depth == Depth::Service).await
}

/// Reach the server of the directory's Project; without its answer, print
/// what this machine knows.
async fn here<'a>(site: Site, scope: &Scope<'_>, ui: &'a Ui) -> Result<Stage<'a>> {
    let place = site.place(scope)?;
    let (endpoint, place) = run::located(&site, place)?;
    let offline = without_server(&site, &place)?;
    match Stage::connect(ui, site, place, endpoint).await {
        Ok(stage) => Ok(stage),
        Err(error) => {
            let view = Status {
                server_error: Some(Problem::of(&error)),
                ..offline
            };
            output::result(&view, ui.format)?;
            Err(CliError::Reported(Box::new(error)))
        }
    }
}

async fn one(mut stage: Stage<'_>, detailed: bool) -> Result<()> {
    let installation = stage.installation().await?;
    let own = stage.site.work.is_some();
    let copy = stage.copy_here(&installation)?;
    let server = status::server(&mut stage.link, installation.id).await?;
    let copy = match copy {
        Some(copy) => Some(status::copy(&mut stage.link, &copy, &installation).await?),
        None => None,
    };
    let on = stage.on(&installation);
    let view = Status {
        place: on.to_string(),
        on: Some(on),
        target: stage.link.target().clone(),
        installation: Some(InstallationAt {
            id: installation.id,
            name: installation.name,
        }),
        server: Some(server),
        server_error: None,
        copy,
        own,
        detailed,
    };
    output::result(&view, stage.format())?;
    run::close(stage.link).await;
    Ok(())
}

/// What this machine knows alone: the Installation as the context recorded
/// it, if the command acts on that one, and its copy.
fn without_server(site: &Site, place: &Place) -> Result<Status> {
    let target = place.target.value.clone();
    let installation = place.lineage().and_then(|entry| entry.installation.clone());
    let copy = match &installation {
        Some(at) => Some(status::local(&site.copy()?.copy(&target, at.id, &at.name)?)),
        None => None,
    };
    let named = installation
        .as_ref()
        .map(|at| format!("{} on {target}", at.name));
    Ok(Status {
        place: named.unwrap_or_else(|| place.describe()),
        on: None,
        target,
        installation,
        server: None,
        server_error: None,
        copy,
        own: true,
        detailed: false,
    })
}
