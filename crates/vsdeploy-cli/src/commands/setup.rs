//! Setup commands, which need no Project: `server install|upgrade`,
//! `store init|show` and `version`. They reach a Remote without a session.
use crate::{
    error::{CliError, Result},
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
    VERSION, bootstrap, home::Home, remote::RemoteName, server_binary::ServerBinary, target::Target,
};

#[derive(Subcommand)]
pub(crate) enum ServerCommand {
    /// Upload and verify vsd-server, print the administrator's commands
    Install {
        /// A Remote profile name
        #[arg(value_name = "REMOTE")]
        remote: RemoteName,
        /// vsd-server of this client's version [default: the one install.sh installed]
        #[arg(long, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        server_binary: Option<PathBuf>,
    },
    /// Like install, and report the version installed before
    Upgrade {
        /// A Remote profile name
        #[arg(value_name = "REMOTE")]
        remote: RemoteName,
        /// vsd-server of this client's version [default: the one install.sh installed]
        #[arg(long, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        server_binary: Option<PathBuf>,
    },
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
    let (name, binary, upgrade) = match command {
        ServerCommand::Install {
            remote,
            server_binary,
        } => (remote, server_binary, false),
        ServerCommand::Upgrade {
            remote,
            server_binary,
        } => (remote, server_binary, true),
    };
    let (_, remote) = Home::from_environment()?.remotes().load(&name)?;
    let binary = server_binary(binary)?;
    let installation = if upgrade {
        bootstrap::upgrade(&remote, &binary).await?
    } else {
        bootstrap::install(&remote, &binary).await?
    };
    output::result(&installation, format)
}

/// The Target of a command that also runs outside a Project: written, the
/// variable, else the context of the working copy the command runs in, if
/// it runs in one.
fn target(on: &OnTarget) -> Result<Chosen<Target>> {
    let entries = run::working_copy()
        .ok()
        .and_then(|copy| copy.journal().ok())
        .and_then(|journal| journal.read().ok().flatten());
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
}
impl Render for Version {
    fn text(&self, _: &render::Style<'_>) -> Result<String> {
        Ok(render::version(self))
    }
}

/// The server is asked without a session, so it answers also when its
/// version differs from the client's: that is when a person asks.
pub(crate) async fn version(args: &VersionArgs, format: Format) -> Result<()> {
    let server = match target(&args.on) {
        Ok(chosen) => {
            let (_, remote) = Home::from_environment()?
                .remotes()
                .load(chosen.value.remote())?;
            let build = bootstrap::server_version(&remote).await?;
            Some(ServerVersion {
                version: build.version,
                protocol: build.protocol,
                target: chosen.value,
                origin: chosen.origin,
            })
        }
        Err(CliError::Scope(ScopeError::NoTarget(_))) => None,
        Err(error) => return Err(error),
    };
    let view = Version {
        client: VERSION,
        client_protocol: vsdeploy_protocol::PROTOCOL,
        server,
    };
    output::result(&view, format)
}
