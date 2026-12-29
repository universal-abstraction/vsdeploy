//! `vsd exec`: a command inside a running service, and who ran one.
use crate::{
    confirm::Weight,
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation},
    output::Format,
    progress::Ui,
    run::{Action, Stage, close},
    scope::Scope,
    terminal,
};
use std::io::IsTerminal as _;
use vsdeploy_domain::{
    LogicalName,
    exec::{CommandLine, ExecEnd},
};
use vsdeploy_protocol::PageLimit;
use vsdeploy_workspace::{
    WorkspaceError,
    exec::{self, Inside, Streams},
    link::Link,
};

/// What a terminal runs when the command line names no command.
const SHELL: &str = "sh";

#[derive(clap::Args)]
pub(crate) struct ExecArgs {
    /// The service whose container the command runs in
    #[arg(value_name = "SERVICE", required_unless_present = "history")]
    service: Option<LogicalName>,
    /// The command and its arguments, as they are written: options behind
    /// COMMAND are its own [default on a terminal: sh]
    #[arg(
        value_name = "COMMAND",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<String>,
    /// Give the command no terminal although there is one
    #[arg(short = 'T', long, conflicts_with = "history")]
    no_tty: bool,
    /// Give the command an empty standard input: in a loop that reads one of
    /// its own
    #[arg(long, conflicts_with = "history")]
    no_stdin: bool,
    /// Show who ran commands in the Installation's services and when,
    /// instead of running one
    #[arg(long, conflicts_with_all = ["service", "yes"])]
    pub(crate) history: bool,
    /// How many of them, newest first (1 to 500)
    #[arg(long, value_name = "COUNT", requires = "history", default_value_t = 20)]
    limit: u16,
    #[command(flatten)]
    on: OnInstallation,
    #[command(flatten)]
    agreed: Agreed,
}

pub(crate) async fn run(args: ExecArgs, ui: &Ui) -> Result<()> {
    if args.history {
        return history(&args, ui).await;
    }
    let Some(service) = args.service else {
        return Err(CliError::Usage("name the service".into()));
    };
    if ui.format != Format::Text {
        return Err(CliError::Usage(
            "vsd exec prints what the command prints; -o goes with --history".into(),
        ));
    }
    let tty = terminal::present() && !args.no_tty && !args.no_stdin;
    let (command, default) = words(args.command, tty)?;
    let scope = Scope::installation(&args.on);
    let mut stage = Stage::reach(ui, scope, Effect::Changes).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command: "exec",
        weight: Weight::Changes,
        installation: Some(&installation),
        object: None,
        yes: args.agreed.yes,
    };
    // For a person. A program that reads standard error wants the command's.
    if std::io::stderr().is_terminal() {
        eprintln!("{} · {service}", stage.acting(&action));
    }
    stage.asking(&action).ask().await?;
    let inside = Inside {
        installation: installation.id,
        service: service.clone(),
        command,
        terminal: tty.then(terminal::size),
        caller: caller(),
    };
    let on = stage.on(&installation);
    let end = match carry(&mut stage.link, inside, !args.no_stdin).await {
        Err(CliError::Workspace(source)) => {
            return Err(CliError::Refused {
                on: Box::new(on),
                source: Box::new(source),
            });
        }
        ended => ended?,
    };
    close(stage.link).await;
    match end {
        ExecEnd::Exited(0) => Ok(()),
        ExecEnd::Exited(code) => {
            if default && code == NOT_FOUND {
                eprintln!("vsd: the image has no {SHELL}; name a command it has");
            }
            Err(CliError::Exited(code))
        }
        ExecEnd::ServiceStopped | ExecEnd::ClientGone | ExecEnd::ServerGone | ExecEnd::Failed => {
            Err(CliError::ExecEnded { service, end })
        }
    }
}

/// Run the command with the streams of this process, and with its terminal
/// if it gets one.
async fn carry(link: &mut Link, inside: Inside, input: bool) -> Result<ExecEnd> {
    let tty = inside.terminal.is_some();
    let sizes = if tty { Some(terminal::sizes()?) } else { None };
    let (mut output, mut errors) = (tokio::io::stdout(), tokio::io::stderr());
    let streams = Streams {
        input: input.then(terminal::input),
        sizes,
        output: &mut output,
        errors: &mut errors,
    };
    let (mut raw, mut started) = (None, false);
    let ended = exec::run(link, inside, streams, || {
        started = true;
        if tty {
            match terminal::Raw::enter() {
                Ok(entered) => raw = Some(entered),
                Err(error) => eprintln!("vsd: keys go to the command line by line: {error}"),
            }
        }
    })
    .await;
    // What `vsd` says next is for a terminal as it was before.
    drop(raw);
    match ended {
        Ok(end) => Ok(end),
        Err(WorkspaceError::Io(error)) if error.kind() == std::io::ErrorKind::BrokenPipe => {
            Err(CliError::Exited(PIPE_CLOSED))
        }
        Err(error) if started => Err(CliError::ExecCut(Box::new(error))),
        Err(error) => Err(error.into()),
    }
}

/// What a shell says of a program that nobody reads any more: 128 + SIGPIPE.
const PIPE_CLOSED: u8 = 141;
/// The exit code for a program that does not exist.
const NOT_FOUND: u8 = 127;

/// The command to run, and whether it is the default one.
fn words(written: Vec<String>, tty: bool) -> Result<(CommandLine, bool)> {
    let default = written.is_empty();
    if default && !tty {
        return Err(CliError::Usage(
            "name a command after the service; only on a terminal it is sh by default (-i names \
             the Installation here, not an interactive input)"
                .into(),
        ));
    }
    no_option("exec", &written)?;
    let words = if default {
        vec![SHELL.to_owned()]
    } else {
        written
    };
    let command = CommandLine::new(words).map_err(|error| CliError::Usage(error.to_string()))?;
    Ok((command, default))
}

/// Refuse a command that begins like an option: one of `vsd` with a typing
/// error, or of another tool.
pub(super) fn no_option(command: &str, written: &[String]) -> Result<()> {
    match written.first().filter(|word| word.starts_with('-')) {
        Some(option) => Err(CliError::Usage(format!(
            "{option} is no option of vsd {command}, and those go before the command; a command \
             that begins so is given to sh: sh -c '{option} …'"
        ))),
        None => Ok(()),
    }
}

/// `user@machine`, for the record on the server.
fn caller() -> Option<String> {
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME"));
    let system = rustix::system::uname();
    let machine = system.nodename().to_string_lossy();
    Some(format!("{}@{machine}", user.ok()?))
}

async fn history(args: &ExecArgs, ui: &Ui) -> Result<()> {
    let limit = PageLimit::new(args.limit)?;
    let scope = Scope::installation(&args.on);
    let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
    let installation = stage.installation().await?;
    let page = exec::list(&mut stage.link, installation.id, limit).await?;
    stage.finish(page).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn only_a_terminal_opens_a_shell_by_itself() {
        let (command, default) = words(Vec::new(), true).unwrap();
        assert_eq!((command.words(), default), (&written(&["sh"])[..], true));
        assert!(words(Vec::new(), false).is_err());
        let (command, default) = words(written(&["ls", "-la"]), false).unwrap();
        assert_eq!(command.words(), written(&["ls", "-la"]));
        assert!(!default);
    }

    #[test]
    fn an_option_behind_the_service_is_no_command() {
        let error = words(written(&["--user", "root", "ls"]), true).unwrap_err();
        assert!(error.to_string().contains("before the command"), "{error}");
    }
}
