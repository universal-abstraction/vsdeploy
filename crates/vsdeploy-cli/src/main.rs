mod address;
mod again;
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
mod terminal;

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

/// `-it` and its like in front of the service of a command to run: other
/// tools ask for a terminal with it, and here `-i` and `-t` say where.
fn habit(line: &[std::ffi::OsString]) -> Option<String> {
    const HABITS: [&str; 5] = ["-it", "-ti", "--interactive", "--tty", "-itd"];
    let words: Vec<_> = line.iter().map(|word| word.to_string_lossy()).collect();
    let command = words
        .iter()
        .position(|word| word == "exec" || word == "run")?;
    let options = words.get(command + 1..)?;
    let habit = options
        .iter()
        .take_while(|word| word.starts_with('-') && *word != "--")
        .position(|word| HABITS.contains(&word.as_ref()))?;
    let (option, rest) = (options.get(habit)?, options.get(habit + 1..)?);
    Some(format!(
        "vsd takes no {option}: a command gets a terminal and its input by itself, and -i and -t \
         say where it runs\n\n  tip: vsd {} {}",
        words.get(command)?,
        rest.join(" ")
    ))
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut command = help::command();
    let line: Vec<_> = std::env::args_os().collect();
    if let Some(message) = habit(&line) {
        command
            .error(clap::error::ErrorKind::UnknownArgument, message)
            .exit();
    }
    let matches = command
        .try_get_matches_from_mut(line)
        .unwrap_or_else(|error| unknown_command(error).exit());
    let cli = Cli::from_matches(&command, &matches).unwrap_or_else(|error| error.exit());
    if let Err(message) = cli.check_format() {
        help::command()
            .error(clap::error::ErrorKind::ArgumentConflict, message)
            .exit();
    }
    // The exit status of a command inside a service is its own, so a failure
    // of `vsd` has one that programs rarely use.
    let carries = matches!(&cli.command, cli::Command::Run(_))
        || matches!(&cli.command, cli::Command::Exec(args) if !args.history);
    let json = cli.format() == output::Format::Json;
    output::present(output::Presentation {
        columns: cli.shared.columns.clone(),
        whole: cli.shared.whole,
    });
    let result = match enter(cli.shared.directory.as_deref()) {
        Ok(()) => Box::pin(progress::run(cli)).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            output::error(&error, json);
            if carries {
                output::exit_code_of_command(&error)
            } else {
                output::exit_code(&error)
            }
        }
    }
}
