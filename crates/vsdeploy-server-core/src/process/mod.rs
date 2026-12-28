//! The only place the server runs child processes (docs/server.md, B2): the
//! core's implementation of [`Work`]. Every command runs in its own process
//! group, in a directory the server owns, with a minimal environment plus the
//! backend's variables, a time limit and cooperative cancellation. Output that
//! is not captured goes to the operation log line by line; captured standard
//! output is bounded. When the command ends, whatever is left of its process
//! group is killed, so nothing it started keeps changing state.
mod child;
pub(crate) mod interactive;

use crate::store::{StoreError, StoreRoot, logs::OperationLog};
use child::{Running, Stop};
use std::{
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use vsdeploy_backend::{Completed, NativeCommand, RunError, RuntimeAccount, Work};
use vsdeploy_domain::OperationId;

/// `PATH` of every command.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// `LANG` of every command.
const LANG: &str = "C.UTF-8";
/// How long a process group has between `SIGTERM` and `SIGKILL`.
const GRACE: Duration = Duration::from_secs(10);
/// How often a running command looks for a cancel request.
const CANCEL_POLL: Duration = Duration::from_secs(1);

/// Answers whether the operation was asked to stop; the worker reads the
/// Store's cancel request.
pub trait CancelSignal {
    fn requested(&self) -> bool;
}

/// A signal that is never raised: for work outside a cancellable operation.
pub struct NeverCancelled;
impl CancelSignal for NeverCancelled {
    fn requested(&self) -> bool {
        false
    }
}

/// [`Work`] backed by real processes and an operation log.
pub struct ProcessWork<'a> {
    environment: Vec<(String, String)>,
    directory: PathBuf,
    log: OperationLog,
    cancel: &'a dyn CancelSignal,
    grace: Duration,
}
impl<'a> ProcessWork<'a> {
    /// The `Work` of one operation of a Store: commands run in the Store's
    /// directory and log to the operation's log.
    pub fn for_operation(
        account: &RuntimeAccount,
        root: &StoreRoot,
        operation: OperationId,
        cancel: &'a dyn CancelSignal,
    ) -> Result<Self, StoreError> {
        let log = OperationLog::open(root, operation)?;
        Ok(Self::new(account, root.path().to_path_buf(), log, cancel))
    }

    /// The `Work` of reads (observation, bounded logs): commands run in the
    /// Store's directory, nothing is logged and nothing cancels them; their
    /// own time limits bound them.
    pub fn for_reads(account: &RuntimeAccount, root: &StoreRoot) -> ProcessWork<'static> {
        ProcessWork::new(
            account,
            root.path().to_path_buf(),
            OperationLog::discard(),
            &NeverCancelled,
        )
    }

    /// Reads of the host that need no Store (`vsd-server doctor`), run in
    /// the runtime account's home and logged nowhere.
    pub fn for_host(account: &RuntimeAccount) -> ProcessWork<'static> {
        ProcessWork::new(
            account,
            account.home.clone(),
            OperationLog::discard(),
            &NeverCancelled,
        )
    }

    /// Commands run in `directory` with the runtime account's minimal
    /// environment (D18: never the environment the server was started with).
    pub(crate) fn new(
        account: &RuntimeAccount,
        directory: PathBuf,
        log: OperationLog,
        cancel: &'a dyn CancelSignal,
    ) -> Self {
        let home = account.home.to_string_lossy().into_owned();
        let environment = [
            ("HOME", home.as_str()),
            ("USER", account.name.as_str()),
            ("LOGNAME", account.name.as_str()),
            ("PATH", PATH),
            ("LANG", LANG),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        Self {
            environment,
            directory,
            log,
            cancel,
            grace: GRACE,
        }
    }

    /// The time a stopped command's group gets between `SIGTERM` and
    /// `SIGKILL` (default 10 s).
    #[must_use]
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// `command` as a process that is not started yet, without its streams.
    fn command(&self, command: &NativeCommand) -> Command {
        let mut process = Command::new(command.program());
        process
            .args(command.arguments())
            .env_clear()
            .envs(self.environment.iter().map(|(k, v)| (k, v)))
            .envs(command.environment().iter().map(|(k, v)| (k, v)))
            .current_dir(&self.directory);
        std::os::unix::process::CommandExt::process_group(&mut process, 0);
        process
    }

    fn spawn(&mut self, command: &NativeCommand) -> Result<Running, RunError> {
        let mut process = self.command(command);
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = process.spawn().map_err(|error| {
            self.log
                .line(&format!("cannot start {}: {error}", command.program()));
            RunError::Start(error.to_string())
        })?;
        Running::start(child, command)
    }

    /// Wait for the command, stopping it on cancel (unless it runs despite
    /// one), time limit or too much captured output; then kill what is left of
    /// its group.
    fn supervise(&mut self, running: &mut Running, command: &NativeCommand) -> Option<Stop> {
        let started = Instant::now();
        let mut polled = started;
        let mut stop = None;
        while !running.exited() {
            running.pump(&mut self.log);
            if stop.is_none() {
                stop = if running.overflowed() {
                    Some(Stop::OutputTooLarge)
                } else if started.elapsed() >= command.time_limit() {
                    Some(Stop::TimedOut)
                } else if !command.runs_despite_cancel() && polled.elapsed() >= CANCEL_POLL && {
                    polled = Instant::now();
                    self.cancel.requested()
                } {
                    Some(Stop::Cancelled)
                } else {
                    None
                };
                if let Some(reason) = stop {
                    self.log
                        .line(&format!("stopping the command: {}", reason.text()));
                    running.terminate(self.grace);
                }
            }
            running.kill_when_due();
        }
        running.kill_group();
        stop
    }
}

impl Work for ProcessWork<'_> {
    fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError> {
        self.log.line(&format!("$ {}", shell_words(command)));
        let started = Instant::now();
        let mut running = self.spawn(command)?;
        let stop = self.supervise(&mut running, command);
        let finished = running.finish(&mut self.log);
        let elapsed = started.elapsed();
        let seconds = elapsed.as_secs_f64();
        if stop == Some(Stop::TimedOut) && command.completes_on_timeout() {
            self.log
                .line(&format!("stopped at its time limit after {seconds:.1} s"));
            return Ok(Completed {
                code: None,
                output: finished.output?,
                truncated: finished.truncated,
                log_tail: finished.log_tail,
                log_tail_cut: finished.log_tail_cut,
                timed_out: true,
                elapsed,
            });
        }
        if let Some(stop) = stop {
            return Err(stop.error());
        }
        let ending = finished
            .code
            .map_or("ended by a signal".to_owned(), |code| {
                format!("exit {code}")
            });
        self.log.line(&format!("{ending} after {seconds:.1} s"));
        let output = finished.output.inspect_err(|error| {
            self.log.line(&error.to_string());
        })?;
        Ok(Completed {
            code: finished.code,
            output,
            truncated: finished.truncated,
            log_tail: finished.log_tail,
            log_tail_cut: finished.log_tail_cut,
            timed_out: false,
            elapsed,
        })
    }

    fn note(&mut self, line: &str) {
        self.log.line(line);
    }

    fn wait(&mut self, duration: Duration) -> Result<(), RunError> {
        let until = Instant::now() + duration;
        loop {
            if self.cancel.requested() {
                return Err(RunError::Cancelled);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(CANCEL_POLL));
        }
    }

    fn try_listen(&mut self, address: SocketAddr) -> std::io::Result<()> {
        TcpListener::bind(address).map(drop)
    }
}

/// The command line as a person would type it, for the log.
fn shell_words(command: &NativeCommand) -> String {
    std::iter::once(command.program())
        .chain(command.arguments().iter().map(String::as_str))
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_./=:@+,%".contains(&c));
            if plain {
                word.to_owned()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
