//! Setup commands, which need no Project: `server install|upgrade`,
//! `store init|show` and `version`. They reach a Remote without a session.
use crate::{
    error::{CliError, Problem, Result},
    options::OnTarget,
    output::{self, Format},
    render::{self, Render},
    run::{self, on_target},
    scope::{Chosen, Origin, ScopeError, Sources, Variables, Wanted},
};
use clap::Subcommand;
use serde::Serialize;
use std::path::PathBuf;
use vsdeploy_workspace::{
    VERSION, bootstrap, home::Home, remote::RemoteName, server_binary::ServerBinary,
    target::Target, workdir::context::Entries,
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
        bootstrap::upgrade(&remote, &binary, args.allow_downgrade).await?
    } else {
        bootstrap::install(&remote, &binary, args.allow_downgrade).await?
    };
    output::result(&installation, format)
}

/// The context of the working copy the command runs in; none outside a
/// Project.
fn journal() -> Result<Option<Entries>> {
    match run::working_copy() {
        Ok(copy) => Ok(copy.journal()?.read()?),
        Err(error) if run::outside(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The Target of a command that also runs outside a Project: written, the
/// variable, else the context of the working copy the command runs in, if
/// it runs in one.
fn target(on: &OnTarget) -> Result<Chosen<Target>> {
    let entries = journal().unwrap_or_else(|error| {
        eprintln!("vsd: the context is not used: {error}");
        None
    });
    let variables = Variables::read();
    let sources = Sources {
        journal: entries.as_ref(),
        variables: &variables,
        unattended: false,
    };
    Ok(sources.place(&on_target(on), Wanted::Target, None)?.target)
}

pub(crate) async fn store(command: StoreCommand, format: Format) -> Result<()> {
    let (target, init) = match command {
        StoreCommand::Init { target } => (target, true),
        StoreCommand::Show { on } => (target(&on)?.value, false),
    };
    let (_, remote) = Home::from_environment()?.remotes().load(target.remote())?;
    let answer = if init {
        bootstrap::store_init(&remote, &target).await?
    } else {
        bootstrap::store_show(&remote, &target).await?
    };
    output::result(&answer, format)
}

/// `vsd doctor`: the report, and exit 1 when a check found a problem.
pub(crate) async fn doctor(args: &VersionArgs, format: Format) -> Result<()> {
    let target = target(&args.on)?.value;
    let (_, remote) = Home::from_environment()?.remotes().load(target.remote())?;
    let report = bootstrap::doctor(&remote, &target).await?;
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
        Ok(chosen) => chosen,
        Err(CliError::Scope(ScopeError::NoTarget(_))) => return Ok(None),
        Err(error) => return Err(error),
    };
    let remotes = Home::from_environment()?.remotes();
    let (_, remote) = remotes.load(chosen.value.remote())?;
    let build = bootstrap::server_version(&remote).await?;
    Ok(Some(ServerVersion {
        version: build.version,
        protocol: build.protocol,
        target: chosen.value,
        origin: chosen.origin,
    }))
}
