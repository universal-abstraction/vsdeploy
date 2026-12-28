//! `vsd-server`: the composition root of the vsdeploy server.
//!
//! This binary only parses its arguments, resolves the runtime account and
//! wires concrete adapters into the server core. It contains no domain rules,
//! persistence or backend logic; see `docs/server.md` for the crate layout.
/// `eprintln!` of this crate: a line that cannot be written is dropped, as
/// when the connection is gone. The standard library's panics then.
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($text)*);
    }};
}

mod account;
mod commands;

use clap::{
    Parser, Subcommand,
    builder::{PathBufValueParser, PossibleValuesParser, TypedValueParser},
};
use std::{path::PathBuf, process::ExitCode};
use vsdeploy_domain::{OperationId, StoreName, manifest::BackendKind};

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
    /// Print what an administrator sets up on this host once for a runtime
    /// account, as JSON, without changing anything. Any user may ask.
    Prepare {
        /// The runtime account.
        #[arg(long, value_name = "NAME")]
        account: String,
        /// The backend that will work under it.
        #[arg(long, value_parser = backend_kinds(), default_value_t = vsdeploy_backends::DEFAULT)]
        backend: BackendKind,
    },
    #[command(flatten)]
    Runtime(RuntimeCommand),
}

/// The commands that work as the runtime account, which is whoever runs them.
#[derive(Subcommand)]
enum RuntimeCommand {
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
        /// The Store's backend.
        #[arg(long, value_parser = backend_kinds(), default_value_t = vsdeploy_backends::DEFAULT)]
        backend: BackendKind,
    },
    /// Print a Store's facts as JSON without changing anything.
    Show { name: StoreName },
    /// Print the names of this account's Stores as JSON.
    List,
    /// Write a backup of a Store to a new file.
    Backup {
        name: StoreName,
        /// An absolute path.
        #[arg(value_parser = absolute_path())]
        file: PathBuf,
    },
    /// Restore a backup as a new Store.
    Restore {
        name: StoreName,
        /// An absolute path.
        #[arg(value_parser = absolute_path())]
        file: PathBuf,
    },
}

/// Refuses a relative path: the server works in the home of the runtime
/// account ([`account::RuntimeHost::resolve`]), not where its caller stands.
fn absolute_path() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.is_absolute() {
            Ok(path)
        } else {
            Err("give an absolute path; a relative one would start at the home of the runtime account")
        }
    })
}

/// Reads a backend by its key; help and errors list the known ones.
fn backend_kinds() -> impl TypedValueParser<Value = BackendKind> {
    PossibleValuesParser::new(BackendKind::ALL.iter().map(|kind| kind.key()))
        .try_map(|key| key.parse::<BackendKind>())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let command = match (cli.version, cli.command) {
        (true, None) => {
            let build = vsdeploy_protocol::ServerBuild::current(env!("CARGO_PKG_VERSION"));
            return match commands::line(&build.line()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            };
        }
        (false, Some(command)) => command,
        (true, Some(_)) | (false, None) => {
            eprintln!(
                "usage: vsd-server --version | session | worker | store | doctor | prepare (see --help)"
            );
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Prepare { account, backend } => commands::prepare(&account, backend),
        Command::Runtime(command) => {
            account::RuntimeHost::resolve().and_then(|host| run(&host, command))
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("vsd-server: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(host: &account::RuntimeHost, command: RuntimeCommand) -> Result<(), commands::Error> {
    match command {
        RuntimeCommand::Session { store } => commands::session(host, &store),
        RuntimeCommand::Worker { store, operation } => commands::worker(host, &store, operation),
        RuntimeCommand::Store(command) => self::store(host, command),
        RuntimeCommand::Doctor { store } => commands::doctor(host, &store),
    }
}

fn store(host: &account::RuntimeHost, command: StoreCommand) -> Result<(), commands::Error> {
    match command {
        StoreCommand::Init { name, backend } => commands::store_init(host, &name, backend),
        StoreCommand::Show { name } => commands::store_show(host, &name),
        StoreCommand::List => commands::store_list(host),
        StoreCommand::Backup { name, file } => commands::store_backup(host, &name, &file),
        StoreCommand::Restore { name, file } => commands::store_restore(host, &name, &file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    fn init_backend(args: &[&str]) -> Result<BackendKind, clap::Error> {
        let words = ["vsd-server", "store", "init", "main"];
        match Cli::try_parse_from(words.iter().chain(args))?.command {
            Some(Command::Runtime(RuntimeCommand::Store(StoreCommand::Init {
                backend, ..
            }))) => Ok(backend),
            _ => panic!("not store init"),
        }
    }

    #[test]
    fn a_backup_file_is_named_by_an_absolute_path() {
        for command in ["backup", "restore"] {
            let parse =
                |file| Cli::try_parse_from(["vsd-server", "store", command, "main", file]).err();
            assert!(parse("/srv/main.tar").is_none());
            let error = parse("./main.tar").unwrap();
            assert_eq!(error.kind(), ErrorKind::ValueValidation);
            assert!(error.to_string().contains("give an absolute path"));
        }
    }

    #[test]
    fn a_store_is_created_for_the_named_backend_or_the_default() {
        assert_eq!(init_backend(&[]).unwrap(), vsdeploy_backends::DEFAULT);
        assert_eq!(
            init_backend(&["--backend", "podman-quadlet"]).unwrap(),
            BackendKind::PodmanQuadlet
        );
        let error = init_backend(&["--backend", "docker"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn prepare_names_an_account_and_may_name_a_backend() {
        let parse = |args: &[&str]| {
            let words = ["vsd-server", "prepare"];
            match Cli::try_parse_from(words.iter().chain(args))?.command {
                Some(Command::Prepare { account, backend }) => Ok((account, backend)),
                _ => panic!("not prepare"),
            }
        };
        let expected = ("vsd".to_owned(), vsdeploy_backends::DEFAULT);
        assert_eq!(parse(&["--account", "vsd"]).unwrap(), expected);
        let named = ["--account", "vsd", "--backend", "podman-quadlet"];
        assert_eq!(parse(&named).unwrap(), expected);
        let error: clap::Error = parse(&[]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MissingRequiredArgument);
    }
}
