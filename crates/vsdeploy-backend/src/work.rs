//! How a backend runs native commands: it describes them, the core runs them
//! (docs/server.md, B2 and B6).
use std::{net::SocketAddr, time::Duration};

/// Standard output a command may return to the backend unless it sets its own
/// limit; what happens beyond it is the command's [`Capture`].
pub const CAPTURE_MAX_BYTES: usize = 1024 * 1024;
/// Time limit of a command that does not set its own.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_mins(1);

/// One native command as a backend describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeCommand {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    timeout: Duration,
    capture: Capture,
    capture_limit: usize,
    log_tail: usize,
    complete_on_timeout: bool,
    despite_cancel: bool,
    mark_output: bool,
}

/// What happens to a command's standard output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    /// Written to the operation log.
    Log,
    /// Returned to the backend; more than the limit is an error.
    All,
    /// Returned to the backend, keeping the newest bytes within the limit.
    Tail,
    /// Returned to the backend, keeping the first bytes within the limit: for
    /// output that comes newest first.
    Head,
}
impl NativeCommand {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            capture: Capture::Log,
            capture_limit: CAPTURE_MAX_BYTES,
            log_tail: 0,
            complete_on_timeout: false,
            despite_cancel: false,
            mark_output: false,
        }
    }
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }
    #[must_use]
    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, args: I) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
    /// Add a variable to the minimal environment the core provides (`HOME`,
    /// `USER`, `LOGNAME`, `PATH`, `LANG`); the backend adds what it needs (D18).
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
    /// Stop the command after `timeout` instead of [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    /// Return standard output to the backend instead of writing it to the log.
    #[must_use]
    pub fn capture_output(mut self) -> Self {
        self.capture = Capture::All;
        self
    }
    /// Return the newest bytes of standard output; those beyond the limit
    /// are dropped and [`Completed::truncated`] says so. Neither form is
    /// written to the log, which keeps private output (application logs) out.
    #[must_use]
    pub fn capture_tail(mut self) -> Self {
        self.capture = Capture::Tail;
        self
    }
    /// Return the first bytes of standard output; those beyond the limit
    /// are dropped and [`Completed::truncated`] says so. For a
    /// command that writes the newest first; not written to the log either.
    #[must_use]
    pub fn capture_head(mut self) -> Self {
        self.capture = Capture::Head;
        self
    }
    /// Capture up to `bytes` instead of [`CAPTURE_MAX_BYTES`]: for output the
    /// backend condenses before it answers.
    #[must_use]
    pub fn capture_limit(mut self, bytes: usize) -> Self {
        self.capture_limit = bytes;
        self
    }
    /// Also return the newest `bytes` of the lines the command wrote to the
    /// log (standard output and error, as they arrived) in
    /// [`Completed::log_tail`].
    #[must_use]
    pub fn keep_log_tail(mut self, bytes: usize) -> Self {
        self.log_tail = bytes;
        self
    }
    pub fn log_tail_bytes(&self) -> usize {
        self.log_tail
    }
    /// A command stopped at its time limit completes with
    /// [`Completed::timed_out`] and what it wrote until then, instead of
    /// [`RunError::TimedOut`]: for a check, whose output says why it hung.
    #[must_use]
    pub fn complete_on_timeout(mut self) -> Self {
        self.complete_on_timeout = true;
        self
    }
    pub fn completes_on_timeout(&self) -> bool {
        self.complete_on_timeout
    }
    /// A cancel request does not stop the command, only its time limit: for
    /// the cleanup that follows one.
    #[must_use]
    pub fn despite_cancel(mut self) -> Self {
        self.despite_cancel = true;
        self
    }
    pub fn runs_despite_cancel(&self) -> bool {
        self.despite_cancel
    }
    /// What the command prints is what the operation was asked for: the log
    /// marks it as [`vsdeploy_domain::once::Printed`], so that a client can
    /// give it to a person as it was printed.
    #[must_use]
    pub fn mark_output(mut self) -> Self {
        self.mark_output = true;
        self
    }
    pub fn marks_output(&self) -> bool {
        self.mark_output
    }
    pub fn program(&self) -> &str {
        &self.program
    }
    pub fn arguments(&self) -> &[String] {
        &self.args
    }
    pub fn environment(&self) -> &[(String, String)] {
        &self.env
    }
    pub fn time_limit(&self) -> Duration {
        self.timeout
    }
    pub fn captures_output(&self) -> bool {
        self.capture != Capture::Log
    }
    pub fn capture(&self) -> Capture {
        self.capture
    }
    pub fn capture_limit_bytes(&self) -> usize {
        self.capture_limit
    }
}

/// A command that ran to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completed {
    /// Exit code; `None` when a signal ended the command.
    pub code: Option<i32>,
    /// Captured standard output; empty unless the command asked for it.
    pub output: Vec<u8>,
    /// Captured bytes were dropped: the first ones ([`Capture::Tail`]) or
    /// the last ones ([`Capture::Head`]).
    pub truncated: bool,
    /// The newest lines the command wrote to the log, at most what
    /// [`NativeCommand::keep_log_tail`] asked for; empty otherwise.
    pub log_tail: String,
    /// Earlier lines of the log tail were dropped to keep its size.
    pub log_tail_cut: bool,
    /// It was stopped at its time limit
    /// ([`NativeCommand::complete_on_timeout`]); `code` is `None`.
    pub timed_out: bool,
    /// How long the command ran.
    pub elapsed: Duration,
}
impl Completed {
    /// A command that ended with `code` and printed `output`.
    pub fn new(code: Option<i32>, output: Vec<u8>) -> Self {
        Self {
            code,
            output,
            truncated: false,
            log_tail: String::new(),
            log_tail_cut: false,
            timed_out: false,
            elapsed: Duration::ZERO,
        }
    }
}
impl Completed {
    /// Whether the command exited with code 0.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// Why a command did not run to its end.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    #[error("the operation was cancelled")]
    Cancelled,
    #[error("the command exceeded its time limit")]
    TimedOut,
    #[error("the command could not be started: {0}")]
    Start(String),
    #[error("the command wrote more output than may be captured")]
    OutputTooLarge,
    /// A process outside the command's group still holds its standard output,
    /// so what was captured may not be all of it.
    #[error("the command ended but its output was not complete")]
    OutputIncomplete,
}

/// What the core gives every long backend call: the only way to run a native
/// command, and the operation's log. Anything else with its own duration joins
/// this trait when a backend needs it: waits, a try to listen on an address of
/// the host, socket connections as described in docs/extensions.md ("Socket protocols for backends").
pub trait Work {
    /// Run `command` to its end in its own process group. Output that is not
    /// captured goes to the operation log.
    fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError>;
    /// Add one line to the operation log.
    fn note(&mut self, line: &str);
    /// Sleep for `duration`, ending early with [`RunError::Cancelled`] when
    /// the operation is cancelled; backends never sleep themselves (B6).
    fn wait(&mut self, duration: Duration) -> Result<(), RunError>;
    /// Listen on a TCP address of the host and stop at once: whether it could
    /// be done now, as the runtime account.
    fn try_listen(&mut self, address: SocketAddr) -> std::io::Result<()>;
}
