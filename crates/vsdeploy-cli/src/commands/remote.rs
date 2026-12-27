//! `vsd remote`: the Remote profiles of this machine as their files say. No
//! command here opens a connection or writes a file.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::{
    error::{Problem, Result},
    output::{self, Format},
};
use clap::Subcommand;
use serde::Serialize;
use std::{collections::BTreeMap, io::Write, path::PathBuf};
use vsdeploy_workspace::{
    Access, StoreId, StoreName,
    home::Home,
    remote::{EXAMPLE, Listed, Remote, RemoteName},
};

#[derive(Subcommand)]
pub(crate) enum RemoteCommand {
    /// List the Remote profiles, also those that cannot be used
    #[command(visible_alias = "ls")]
    List,
    /// Show one Remote profile with its Stores
    Show {
        /// A Remote profile name
        #[arg(value_name = "REMOTE")]
        remote: RemoteName,
    },
    /// Print a commented profile to start from
    ///
    /// Save it as ~/.config/vsdeploy/remotes/NAME.toml and edit it. The
    /// command only prints: it writes no file.
    Example,
}

/// What a profile says. A field it leaves out comes from the OpenSSH
/// configuration and is not looked up here.
#[derive(Debug, Serialize)]
pub(crate) struct Profile {
    pub(crate) host: String,
    pub(crate) user: Option<String>,
    pub(crate) port: Option<u16>,
    pub(crate) identity_file: Option<String>,
    pub(crate) ssh_config: Option<String>,
    pub(crate) access: AccessView,
    /// Absolute path of `vsd-server` on the host.
    pub(crate) server_binary: String,
    pub(crate) stores: BTreeMap<StoreName, StoreView>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub(crate) enum AccessView {
    Sudo { runtime_user: String },
    Direct,
}

pub(crate) fn access_view(access: &Access) -> AccessView {
    match access {
        Access::Sudo { runtime_user } => AccessView::Sudo {
            runtime_user: runtime_user.as_str().to_owned(),
        },
        Access::Direct => AccessView::Direct,
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct StoreView {
    pub(crate) id: StoreId,
    pub(crate) protected: bool,
}

impl Profile {
    fn of(remote: &Remote) -> Self {
        let connection = remote.connection();
        let stores = remote.stores().iter().map(|(name, entry)| {
            let view = StoreView {
                id: entry.id,
                protected: entry.protected,
            };
            (name.clone(), view)
        });
        Self {
            host: connection.host.as_str().to_owned(),
            user: connection.user.as_ref().map(|it| it.as_str().to_owned()),
            port: connection.port.map(std::num::NonZero::get),
            identity_file: connection
                .identity_file
                .as_ref()
                .map(|it| it.as_str().to_owned()),
            ssh_config: connection
                .ssh_config
                .as_ref()
                .map(|it| it.as_str().to_owned()),
            access: access_view(remote.access()),
            server_binary: remote.server().to_owned(),
            stores: stores.collect(),
        }
    }
}

/// `remote show`: a profile that can be used.
#[derive(Debug, Serialize)]
pub(crate) struct RemoteView {
    pub(crate) name: RemoteName,
    pub(crate) path: PathBuf,
    #[serde(flatten)]
    pub(crate) profile: Profile,
}

/// A row of `remote list`: a profile, or its problem.
#[derive(Debug, Serialize)]
pub(crate) struct RemoteRow {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) profile: Option<Profile>,
    /// Why it cannot be used.
    pub(crate) problem: Option<Problem>,
    /// The same without the file, for the row that names it.
    #[serde(skip)]
    pub(crate) reason: Option<String>,
}
impl RemoteRow {
    pub(crate) fn of(listed: Listed) -> Self {
        let (profile, problem, reason) = match listed.profile {
            Ok(remote) => (Some(Profile::of(&remote)), None, None),
            Err(error) => {
                let reason = error.reason();
                (None, Some(Problem::of(&error.into())), Some(reason))
            }
        };
        Self {
            name: listed.name,
            path: listed.path,
            profile,
            problem,
            reason,
        }
    }
}

/// The profiles by name.
#[derive(Debug, Serialize)]
pub(crate) struct RemoteList {
    /// Where they are.
    pub(crate) directory: PathBuf,
    pub(crate) remotes: Vec<RemoteRow>,
}

pub(crate) fn run(command: RemoteCommand, format: Format) -> Result<()> {
    match command {
        RemoteCommand::List => {
            let remotes = Home::from_environment()?.remotes();
            let rows = remotes.list()?.into_iter().map(RemoteRow::of);
            let list = RemoteList {
                remotes: rows.collect(),
                directory: remotes.directory().to_path_buf(),
            };
            output::result(&list, format)
        }
        RemoteCommand::Show { remote } => {
            let (path, profile) = Home::from_environment()?.remotes().load(&remote)?;
            let view = RemoteView {
                name: remote,
                path,
                profile: Profile::of(&profile),
            };
            output::result(&view, format)
        }
        RemoteCommand::Example => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(EXAMPLE.as_bytes())?;
            stdout.flush()?;
            Ok(())
        }
    }
}
