//! `vsd status`: one answer for what runs and what is pending. It reads the
//! server and the configuration copy; when the server does not answer, it
//! still says what the copy holds.
use crate::{
    error::{CliError, Problem, Result},
    options::OnInstallation,
    output,
    progress::Ui,
    run::{self, Site, Stage},
    scope::{Place, Scope},
};
use serde::Serialize;
use vsdeploy_workspace::{
    status::{self, CopySide, ServerSide},
    target::Target,
    workdir::context::InstallationAt,
};

#[derive(clap::Args)]
pub(crate) struct StatusArgs {
    #[command(flatten)]
    on: OnInstallation,
}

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
    /// `None` when the Installation is not known without the server.
    pub(crate) copy: Option<CopySide>,
    /// Where the command acts, for the text form: "web on box/main".
    #[serde(skip)]
    pub(crate) place: String,
}

pub(crate) async fn run(args: &StatusArgs, ui: &Ui) -> Result<()> {
    let site = Site::find()?;
    let place = site.place(&Scope::installation(&args.on))?;
    let (endpoint, place) = run::located(&site, place)?;
    let offline = without_server(&site, &place)?;
    let mut stage = match Stage::connect(ui, site, place, endpoint).await {
        Ok(stage) => stage,
        Err(error) => {
            let view = Status {
                server_error: Some(Problem::of(&error)),
                ..offline
            };
            output::result(&view, ui.format)?;
            return Err(CliError::Reported(Box::new(error)));
        }
    };
    let installation = stage.installation().await?;
    let copy = stage.copy(&installation)?;
    let server = status::server(&mut stage.link, installation.id).await?;
    let copy = status::copy(&mut stage.link, &copy, &installation).await?;
    let view = Status {
        place: format!("{} on {}", installation.name, offline.target),
        target: offline.target,
        installation: Some(InstallationAt {
            id: installation.id,
            name: installation.name,
        }),
        server: Some(server),
        server_error: None,
        copy: Some(copy),
    };
    output::result(&view, ui.format)?;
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
        target,
        installation,
        server: None,
        server_error: None,
        copy,
    })
}
