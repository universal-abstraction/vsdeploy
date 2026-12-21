//! `vsd-server`: the composition root of the vsdeploy server.
//!
//! This binary only parses its arguments, resolves the runtime account and
//! wires concrete adapters into the server core. It contains no domain rules,
//! persistence or backend logic; see `docs/server.md` for the crate layout.
mod account;
mod commands;

use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode};
use vsdeploy_domain::{OperationId, StoreName};

#[derive(Parser)]
#[command(
    name = "vsd-server",
    disable_version_flag = true,
    about = "The vsdeploy server",
    disable_help_subcommand = true
)]
struct Cli {
    /// Print the version and the protocol (`0.8.0 protocol 31`), which the
    /// client compares with its own.
    #[arg(long)]
    version: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve one client session on standard input and output.
    Session {
        #[arg(long)]
        store: StoreName,
    },
    /// Run one accepted operation (started by the launcher).
    Worker {
        #[arg(long)]
        store: StoreName,
        operation: OperationId,
    },
    /// Create, inspect, back up and restore Stores.
    #[command(subcommand)]
    Store(StoreCommand),
    /// Print what vsd needs of this host and whether it is in order, as
    /// JSON, without changing anything.
    Doctor {
        #[arg(long)]
        store: StoreName,
    },
}

#[derive(Subcommand)]
enum StoreCommand {
    /// Create a Store; prints its facts as JSON.
    Init {
        name: StoreName,
        #[arg(long, value_parser = ["podman-quadlet"])]
        backend: String,
    },
    /// Print a Store's facts as JSON without changing anything.
    Show { name: StoreName },
    /// Print the names of this account's Stores as JSON.
    List,
    /// Write a backup of a Store to a new file.
    Backup { name: StoreName, file: PathBuf },
    /// Restore a backup as a new Store.
    Restore { name: StoreName, file: PathBuf },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let command = match (cli.version, cli.command) {
        (true, None) => {
            println!(
                "{}",
                vsdeploy_protocol::ServerBuild::current(env!("CARGO_PKG_VERSION")).line()
            );
            return ExitCode::SUCCESS;
        }
        (false, Some(command)) => command,
        (true, Some(_)) | (false, None) => {
            eprintln!(
                "usage: vsd-server --version | session | worker | store | doctor (see --help)"
            );
            return ExitCode::from(2);
        }
    };
    let result = account::RuntimeHost::resolve().and_then(|host| match command {
        Command::Session { store } => commands::session(&host, &store),
        Command::Worker { store, operation } => commands::worker(&host, &store, operation),
        Command::Store(command) => store(&host, command),
        Command::Doctor { store } => commands::doctor(&host, &store),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("vsd-server: {error}");
            ExitCode::FAILURE
        }
    }
}

fn store(host: &account::RuntimeHost, command: StoreCommand) -> Result<(), commands::Error> {
    match command {
        StoreCommand::Init { name, .. } => commands::store_init(host, &name),
        StoreCommand::Show { name } => commands::store_show(host, &name),
        StoreCommand::List => commands::store_list(host),
        StoreCommand::Backup { name, file } => commands::store_backup(host, &name, &file),
        StoreCommand::Restore { name, file } => commands::store_restore(host, &name, &file),
    }
}
