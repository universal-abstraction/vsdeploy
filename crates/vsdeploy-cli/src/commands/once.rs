//! `vsd run`: a command once in a new container of a service.
use super::exec::no_option;
use crate::{
    confirm::Weight,
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Waiting},
    output::Format,
    progress::Ui,
    run::{Action, Stage, close},
    scope::Scope,
};
use std::io::{ErrorKind, IsTerminal as _, Write};
use vsdeploy_domain::{
    LogicalName,
    exec::CommandLine,
    logs::LogStream,
    once::{OnceEnd, Printed, TimeLimit},
    operation::command,
};
use vsdeploy_workspace::{
    once::{self, Said},
    operations::{failed_command, into_outcome},
};

#[derive(clap::Args)]
pub(crate) struct RunArgs {
    /// The service whose image, configuration, volumes and networks the
    /// command gets
    #[arg(value_name = "SERVICE")]
    service: LogicalName,
    /// The command and its arguments, as they are written: options behind
    /// COMMAND are its own. The server records them, so they are no place
    /// for a password
    #[arg(
        value_name = "COMMAND",
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<String>,
    /// End the command after this time (30s, 10m, 1h30m; at most 168h)
    #[arg(long, value_name = "DURATION", default_value = "1h")]
    timeout: TimeLimit,
    #[command(flatten)]
    on: OnInstallation,
    #[command(flatten)]
    agreed: Agreed,
    #[command(flatten)]
    waiting: Waiting,
}

pub(crate) async fn run(args: RunArgs, ui: &Ui) -> Result<()> {
    no_option("run", &args.command)?;
    let command =
        CommandLine::new(args.command).map_err(|error| CliError::Usage(error.to_string()))?;
    let scope = Scope::installation(&args.on);
    let mut stage = Stage::reach(ui, scope, Effect::Changes).await?;
    let installation = stage.installation().await?;
    let action = Action {
        command: "run",
        weight: Weight::Changes,
        installation: Some(&installation),
        object: None,
        yes: args.agreed.yes,
    };
    let context = stage.context(Some(&installation));
    if std::io::stderr().is_terminal() {
        eprintln!("{} · {}", stage.acting(&action), args.service);
    }
    stage.asking(&action).ask().await?;
    stage.link.record(context);
    let request = command::Run {
        installation: installation.id,
        service: args.service,
        command,
        limit: args.timeout,
    };
    let accepted = once::run(&mut stage.link, request).await?;
    if args.waiting.no_wait {
        return stage.sent(accepted, false).await;
    }
    // A document of the outcome cannot have the output in front of it.
    let shown = matches!(ui.format, Format::Text | Format::Wide);
    let mut output = Output::default();
    let answer = once::follow(&mut stage.link, accepted.operation, |said| {
        if shown {
            output.show(said);
        }
    })
    .await?;
    if !shown {
        return stage.sent(answer, true).await;
    }
    let ran = failed_command(&answer.operation.state).cloned();
    let Some(ran) = ran else {
        into_outcome(stage.link.target(), answer)?;
        close(stage.link).await;
        return Ok(());
    };
    eprintln!(
        "vsd: the command in {} {}; its log: vsd operation log {}",
        ran.service, ran.end, answer.operation.operation
    );
    close(stage.link).await;
    Err(CliError::Exited(exit_code(ran.end)))
}

/// What `timeout` exits with, too.
const TIMED_OUT: u8 = 124;

/// The exit code of `vsd run` for a command that ended so.
pub(crate) fn exit_code(end: OnceEnd) -> u8 {
    match end {
        OnceEnd::Exited(code) => code,
        OnceEnd::TimedOut => TIMED_OUT,
    }
}

/// The command's output on the streams of this process. The command runs on
/// the server whether anybody reads it or not, so a stream that is closed
/// (`| head`) is written no more, and `vsd` still waits for the end.
#[derive(Default)]
struct Output {
    closed: [bool; 2],
}
impl Output {
    fn show(&mut self, said: Said<'_>) {
        match said {
            Said::Printed(printed) => {
                let (closed, shown) = match printed.stream {
                    LogStream::Stdout => (
                        &mut self.closed[0],
                        write(&mut std::io::stdout().lock(), printed),
                    ),
                    LogStream::Stderr => (
                        &mut self.closed[1],
                        write(&mut std::io::stderr().lock(), printed),
                    ),
                };
                if let Err(error) = shown
                    && !std::mem::replace(closed, true)
                    && error.kind() != ErrorKind::BrokenPipe
                {
                    eprintln!("vsd: the output is not complete: {error}");
                }
            }
            Said::Full => eprintln!(
                "vsd: the operation log is full; the command goes on, but what it prints from \
                 here on is not kept"
            ),
        }
    }
}

fn write(stream: &mut impl Write, printed: &Printed<&str>) -> std::io::Result<()> {
    stream.write_all(printed.text.as_bytes())?;
    if printed.whole {
        stream.write_all(b"\n")?;
    }
    stream.flush()
}
