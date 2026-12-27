//! Setup commands, which need no Project: `server install|upgrade`,
//! `store init|show` and `version`. They reach a Remote without a session.
use crate::{
    address::Own,
    error::{CliError, Problem, Result},
    options::OnTarget,
    output::{self, Format},
    render::{self, Render},
    run::{self, on_target},
    scope::{Chosen, Origin, Scope, ScopeError},
};
use clap::Subcommand;
use serde::Serialize;
use std::path::PathBuf;
use vsdeploy_setup::{self as setup, ServerBinary};
use vsdeploy_workspace::{
    VERSION,
    home::Home,
    remote::RemoteName,
    target::Target,
    workdir::{WorkingCopy, context::Entries},
};

#[derive(Subcommand)]
pub(crate) enum ServerCommand {
    /// Upload and verify vsd-server, print the administrator's commands
    Install(ServerArgs),
    /// Like install, and report the version installed before
    Upgrade(ServerArgs),
}

#[derive(clap::Args)]
pub(crate) struct ServerArgs {
    /// A Remote profile name
    #[arg(value_name = "REMOTE")]
    remote: RemoteName,
    /// vsd-server of this client's version [default: the one install.sh installed]
    #[arg(long, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
    server_binary: Option<PathBuf>,
    /// Go back to an older vsd-server than the installed one, which cannot
    /// open the Stores the newer one updated
    #[arg(long)]
    allow_downgrade: bool,
}

#[derive(Subcommand)]
pub(crate) enum StoreCommand {
    /// Create a Store on a Remote and print its profile entry
    Init {
        /// The Store to create; the Remote's profile need not list it yet
        #[arg(value_name = "REMOTE/STORE")]
        target: Target,
    },
    /// Show a Store's ID, backend and schema
    Show {
        #[command(flatten)]
        on: OnTarget,
    },
}

#[derive(clap::Args)]
pub(crate) struct VersionArgs {
    #[command(flatten)]
    on: OnTarget,
}

/// `vsd-server` as the client finds it: the file named, else the one
/// install.sh put in `PREFIX/libexec/vsdeploy/` for the running `vsd`, else
/// the one next to it.
fn server_binary(explicit: Option<PathBuf>) -> Result<ServerBinary> {
    if let Some(path) = explicit {
        return Ok(ServerBinary::named(path));
    }
    let vsd = std::env::current_exe()?;
    let directory = vsd
        .parent()
        .ok_or_else(|| CliError::Usage("cannot locate vsd-server next to vsd".into()))?;
    Ok(ServerBinary::beside(directory)?)
}

pub(crate) async fn server(command: ServerCommand, format: Format) -> Result<()> {
    let (args, upgrade) = match command {
        ServerCommand::Install(args) => (args, false),
        ServerCommand::Upgrade(args) => (args, true),
    };
    let (_, remote) = Home::from_environment()?.remotes().load(&args.remote)?;
    let binary = server_binary(args.server_binary)?;
    let installation = if upgrade {
        setup::upgrade(&remote, &binary, args.allow_downgrade).await?
    } else {
        setup::install(&remote, &binary, args.allow_downgrade).await?
    };
    output::result(&installation, format)
}

/// The Target of a command that also runs outside a Project: written, the
/// variable, else the context of the working copy the command runs in, if
/// it runs in one; outside, the only Store there is.
fn target(on: &OnTarget) -> Result<Chosen<Target>> {
    let here = match run::here() {
        Ok(here) => Some(here),
        Err(error) if run::outside(&error) => None,
        Err(error) => {
            unused(&error);
            None
        }
    };
    let own = here.as_ref().map(|(copy, name)| Own {
        id: copy.project(),
        name: name.as_deref(),
    });
    let journal = |copy: &WorkingCopy| -> Result<Option<Entries>> { Ok(copy.journal()?.read()?) };
    let entries = here.as_ref().and_then(|(copy, _)| {
        journal(copy).unwrap_or_else(|error| {
            unused(&error);
            None
        })
    });
    let remotes = Home::from_environment()?.remotes();
    let on = on_target(on);
    let place = run::place(&Scope::target(&on), (entries.as_ref(), own), &remotes)?;
    Ok(place.target)
}

fn unused(error: &CliError) {
    eprintln!("vsd: the context is not used: {error}");
}

pub(crate) async fn store(command: StoreCommand, format: Format) -> Result<()> {
    let (target, init) = match command {
        StoreCommand::Init { target } => (target, true),
        StoreCommand::Show { on } => (target(&on)?.value, false),
    };
    let (_, remote) = Home::from_environment()?.remotes().load(target.remote())?;
    let answer = if init {
        setup::store_init(&remote, &target).await?
    } else {
        setup::store_show(&remote, &target).await?
    };
    output::result(&answer, format)
}

/// `vsd doctor`: the report, and exit 1 when a check found a problem.
pub(crate) async fn doctor(args: &VersionArgs, format: Format) -> Result<()> {
    let target = target(&args.on)?.value;
    let (_, remote) = Home::from_environment()?.remotes().load(target.remote())?;
    let report = setup::doctor(&remote, &target).await?;
    output::result(&report, format)?;
    match report.problems() {
        0 => Ok(()),
        problems => Err(CliError::Problems {
            problems,
            checks: report.findings.len(),
        }),
    }
}

/// The version of the server a Target's Remote runs.
#[derive(Serialize)]
pub(crate) struct ServerVersion {
    pub(crate) target: Target,
    pub(crate) version: String,
    /// `None` also for a server of protocol 30 or older, which does not say.
    pub(crate) protocol: Option<u32>,
    /// Where the Target came from, for the text form.
    #[serde(skip)]
    pub(crate) origin: Origin,
}

/// `vsd version`: the client's version and, when the command has a Target,
/// its server's.
#[derive(Serialize)]
pub(crate) struct Version {
    #[serde(rename = "client_version")]
    pub(crate) client: &'static str,
    pub(crate) client_protocol: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) server: Option<ServerVersion>,
    /// Why the server's version is missing although the command has a Target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) server_error: Option<Problem>,
}
impl Render for Version {
    fn text(&self, _: &render::Style<'_>) -> Result<String> {
        Ok(render::version(self))
    }
}

/// The server is asked without a session, so it answers also when its
/// version differs from the client's: that is when a person asks. The
/// client's own version is printed whatever comes of that.
pub(crate) async fn version(args: &VersionArgs, format: Format) -> Result<()> {
    let (server, error) = match version_of_server(args).await {
        Ok(server) => (server, None),
        Err(error) => (None, Some(error)),
    };
    let view = Version {
        client: VERSION,
        client_protocol: vsdeploy_protocol::PROTOCOL,
        server,
        server_error: error.as_ref().map(Problem::of),
    };
    output::result(&view, format)?;
    error.map_or(Ok(()), |error| Err(CliError::Reported(Box::new(error))))
}

/// `None` for a command without a Target.
async fn version_of_server(args: &VersionArgs) -> Result<Option<ServerVersion>> {
    let chosen = match target(&args.on) {
        Ok(chosen) if chosen.origin != Origin::Only => chosen,
        // `vsd version` alone asks no server a person did not choose.
        Ok(_) | Err(CliError::Scope(ScopeError::NoTarget(_))) => return Ok(None),
        Err(error) => return Err(error),
    };
    let remotes = Home::from_environment()?.remotes();
    let (_, remote) = remotes.load(chosen.value.remote())?;
    let build = setup::server_version(&remote).await?;
    Ok(Some(ServerVersion {
        version: build.version,
        protocol: build.protocol,
        target: chosen.value,
        origin: chosen.origin,
    }))
}
