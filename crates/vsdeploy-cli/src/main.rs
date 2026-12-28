/// `eprintln!` and `eprint!` of this crate: a note that cannot be written is
/// dropped. Those of the standard library panic when the reader of standard
/// error is gone, in the middle of whatever the command does.
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($text)*);
    }};
}
macro_rules! eprint {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stderr(), $($text)*);
    }};
}

mod address;
mod again;
mod bash_line;
mod candidates;
mod cli;
mod commands;
mod confirm;
mod elsewhere;
mod error;
mod help;
mod interrupt;
mod options;
mod output;
mod progress;
mod render;
mod run;
mod scope;

#[cfg(test)]
mod interface_tests;

use cli::Cli;
use std::path::Path;
use vsdeploy_workspace::WorkspaceError;

/// `-C DIR`: change into the directory before anything is read, as
/// `git -C` does, so the Project, its `.vsd/` and the relative paths of
/// arguments are found from there (D31).
fn enter(directory: Option<&Path>) -> error::Result<()> {
    let Some(directory) = directory else {
        return Ok(());
    };
    std::env::set_current_dir(directory).map_err(|source| {
        let error = WorkspaceError::LocalIo {
            operation: "change into",
            path: directory.to_path_buf(),
            source,
        };
        error.into()
    })
}

/// An unknown command people often type gets a pointer to what does it
/// instead of clap's nearest spelling; any other error stays as it is.
fn unknown_command(error: clap::Error) -> clap::Error {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    if error.kind() != ErrorKind::InvalidSubcommand {
        return error;
    }
    let Some(ContextValue::String(word)) = error.get(ContextKind::InvalidSubcommand) else {
        return error;
    };
    match help::instead_of(word) {
        Some(hint) => help::command().error(
            ErrorKind::InvalidSubcommand,
            format!("vsd has no command '{word}'\n\n  tip: {hint}"),
        ),
        None => error,
    }
}

/// The two calls of completion, which no person types and no help lists:
/// one prints a shell's script, the other answers it. `None`: this is
/// neither.
fn for_a_shell() -> Option<error::Result<bool>> {
    let mut words = std::env::args_os().skip(1);
    let first = words.next()?;
    let words = || -> Vec<String> { words.map(|it| it.to_string_lossy().into_owned()).collect() };
    if first == candidates::ASK {
        Some(candidates::answer(&words()))
    } else if first == commands::completions::PRINT {
        Some(commands::completions::print(&words()))
    } else {
        None
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if let Some(done) = for_a_shell() {
        return match done {
            Ok(true) => std::process::ExitCode::SUCCESS,
            Ok(false) => std::process::ExitCode::FAILURE,
            // Said to nobody: a shell is completing a line.
            Err(error) => output::exit_code(&error),
        };
    }
    let mut command = help::command();
    let matches = command
        .try_get_matches_from_mut(std::env::args_os())
        .unwrap_or_else(|error| unknown_command(error).exit());
    let cli = Cli::from_matches(&command, &matches).unwrap_or_else(|error| error.exit());
    if let Err(message) = cli.check_format() {
        help::command()
            .error(clap::error::ErrorKind::ArgumentConflict, message)
            .exit();
    }
    let json = cli.format() == output::Format::Json;
    output::present(output::Presentation {
        columns: cli.shared.columns.clone(),
        whole: cli.shared.whole,
        typed: cli.typed.clone(),
    });
    let result = match enter(cli.shared.directory.as_deref()) {
        Ok(()) => Box::pin(progress::run(cli)).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            output::error(&error, json);
            output::exit_code(&error)
        }
    }
}
