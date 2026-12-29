//! `vsd run`: a command once in a new container of a service.
use super::exec::no_option;
use crate::{
    confirm::Weight,
    elsewhere::Effect,
    error::{CliError, Result},
    options::{Agreed, OnInstallation, Waiting},
    output::Format,
    progress::{INTERRUPTED, Ui},
    run::{Action, Stage, close},
    scope::Scope,
};
use std::{
    io::{ErrorKind, IsTerminal as _, Write},
    sync::mpsc,
};
use tokio::sync::oneshot;
use vsdeploy_domain::{
    LogicalName, OperationId,
    exec::CommandLine,
    logs::LogStream,
    once::{OnceEnd, TimeLimit},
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
    let output = Output::begin();
    let followed = once::follow(&mut stage.link, accepted.operation, |said| {
        if shown {
            output.show(said);
        }
    })
    .await;
    // What came before a lost connection is shown, too.
    let written = ui.interrupt.or(output.end()).await;
    let answer = followed?;
    if !shown {
        return stage.sent(answer, true).await;
    }
    let Some(written) = written else {
        return Err(CliError::Exited(INTERRUPTED));
    };
    let operation = answer.operation.operation;
    let ran = failed_command(&answer.operation.state).cloned();
    if let Some(ran) = &ran {
        eprintln!(
            "vsd: the command in {} {}; its log: vsd operation log {operation}",
            ran.service, ran.end
        );
    } else {
        into_outcome(stage.link.target(), answer)?;
    }
    close(stage.link).await;
    written.map_err(|error| incomplete(&error, operation))?;
    ran.map_or(Ok(()), |ran| Err(CliError::Exited(exit_code(ran.end))))
}

/// The command ran, and what it printed is not whole here.
fn incomplete(error: &std::io::Error, operation: OperationId) -> CliError {
    CliError::Io(std::io::Error::new(
        error.kind(),
        format!("the output is not complete here: {error}; its log: vsd operation log {operation}"),
    ))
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

/// The command's output on the streams of this process, written on a thread
/// of its own: a reader that stops reading holds neither Ctrl-C nor the wait
/// for the end. What waits to be written is at most the operation's log. The
/// command runs on the server whether anybody reads it or not, so a stream
/// that is closed (`| head`) is written no more, and `vsd` still waits.
struct Output {
    pieces: mpsc::Sender<(LogStream, Vec<u8>)>,
    written: oneshot::Receiver<std::io::Result<()>>,
}
impl Output {
    fn begin() -> Self {
        let (pieces, waiting) = mpsc::channel();
        let (done, written) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = done.send(write_all(&waiting));
        });
        Self { pieces, written }
    }

    fn show(&self, said: Said<'_>) {
        let piece = match said {
            Said::Printed(printed) => {
                let mut bytes = printed.text.as_bytes().to_vec();
                bytes.extend(printed.whole.then_some(b'\n'));
                (printed.stream, bytes)
            }
            Said::Full => {
                let full = "vsd: the operation log is full; the command goes on, but what it \
                            prints from here on is not kept\n";
                (LogStream::Stderr, full.into())
            }
        };
        let _ = self.pieces.send(piece);
    }

    /// When everything is written, or with the first error that kept some of
    /// it from being written.
    async fn end(self) -> std::io::Result<()> {
        drop(self.pieces);
        self.written.await.map_err(std::io::Error::other)?
    }
}

fn write_all(pieces: &mpsc::Receiver<(LogStream, Vec<u8>)>) -> std::io::Result<()> {
    let (mut stdout, mut stderr) = (Ok(()), Ok(()));
    for (stream, bytes) in pieces {
        match stream {
            LogStream::Stdout if stdout.is_ok() => {
                stdout = write(&mut std::io::stdout().lock(), &bytes);
            }
            LogStream::Stderr if stderr.is_ok() => {
                stderr = write(&mut std::io::stderr().lock(), &bytes);
            }
            LogStream::Stdout | LogStream::Stderr => {}
        }
    }
    let unless_closed = |written: std::io::Result<()>| match written {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    };
    unless_closed(stdout).and(unless_closed(stderr))
}

fn write(stream: &mut impl Write, bytes: &[u8]) -> std::io::Result<()> {
    stream.write_all(bytes)?;
    stream.flush()
}
