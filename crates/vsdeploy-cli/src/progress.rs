//! Local presentation while the client's existing status poll is running,
//! and the record of the command's operations in the context journal: both
//! follow the same observations of the mutation path (D31, D33).
use crate::{cli::Cli, commands, error::Result};
use std::{
    io::{self, IsTerminal, Write},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use vsdeploy_domain::{
    OperationId,
    operation::{OperationKind, OperationState, Phase},
};
use vsdeploy_protocol::{OperationDetail, OperationView};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::Chain,
    operations::{LocalNote, OperationAnswer, OperationObserver, outcome_text, succeeded},
    workdir::context::{Change, Context, ContextError, Journal},
};

const DELAY: Duration = Duration::from_secs(2);
const FRAME: Duration = Duration::from_millis(100);
const FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const CLEAR: &str = "\r\x1b[2K";

pub(crate) struct Ui {
    pub(crate) format: crate::output::Format,
    pub(crate) progress: Arc<Progress>,
}

/// Command-scoped state shared by synchronous observations and the local clock.
#[derive(Debug)]
pub(crate) struct Progress {
    screen: Mutex<Screen>,
    changed: Notify,
    recorder: Mutex<Option<Recorder>>,
}

/// The journal entry the command's operations are recorded with (D31).
#[derive(Debug)]
struct Recorder {
    journal: Journal,
    context: Context,
    /// An operation was accepted: the context is the current one.
    used: bool,
}

impl Recorder {
    /// The first accepted operation makes the context the current one; a
    /// further one of the same command stays with its entry, so a choice
    /// another terminal made meanwhile is not taken back.
    fn accepted(&mut self, view: &OperationView) -> std::result::Result<(), ContextError> {
        let context = self.context.clone();
        let change = if self.used {
            Change::Sent {
                context,
                operation: view.operation,
            }
        } else {
            Change::Use {
                context,
                operation: Some(view.operation),
            }
        };
        self.journal.apply(&[change], false)?;
        self.used = true;
        Ok(())
    }

    /// What the operation made is the context's from here on.
    fn finished(&mut self, view: &OperationView) -> std::result::Result<(), ContextError> {
        if let Some(context) = self.journal.learned(view)? {
            self.context = context;
        }
        Ok(())
    }
}

impl Progress {
    fn new(screen: Screen) -> Self {
        Self {
            screen: Mutex::new(screen),
            changed: Notify::new(),
            recorder: Mutex::new(None),
        }
    }

    fn screen(&self) -> MutexGuard<'_, Screen> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pend(&self, id: OperationId, stage: Stage) {
        self.screen().pending = Some(Pending { id, stage });
        self.changed.notify_one();
    }

    /// Record the operations the command sends from here on with `context`.
    pub(crate) fn record(&self, journal: Journal, context: Context) {
        let recorder = Recorder {
            journal,
            context,
            used: false,
        };
        *self.recorder.lock().unwrap_or_else(PoisonError::into_inner) = Some(recorder);
    }

    /// Write to the journal. Failing to never fails the command: it warns
    /// once and the journal is left alone (D31).
    fn recorded(&self, write: impl FnOnce(&mut Recorder) -> std::result::Result<(), ContextError>) {
        let mut recorder = self.recorder.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(active) = recorder.as_mut() else {
            return;
        };
        if let Err(error) = write(active) {
            eprintln!("vsd: cannot record the context: {error}");
            *recorder = None;
        }
    }
}

/// What a person is told about this machine's own state, or nothing where
/// the command's own answer says it already.
fn note_line(operation: OperationId, note: &LocalNote) -> Option<String> {
    Some(match note {
        // The push's own line names the Revision the copy stands on.
        LocalNote::Pushed { .. } => return None,
        LocalNote::Followed {
            installation,
            release,
            version,
        } => format!(
            "The configuration copy of {installation} now follows {}; send it with `vsd config push`",
            crate::render::operations::release_name(*release, version)
        ),
        LocalNote::MovedOn { installation, kind } => format!(
            "vsd: the configuration copy of {installation} moved on since `{}` {operation} was sent; \
             its outcome changed nothing in the copy",
            crate::render::operations::command_name(*kind)
        ),
        LocalNote::Unapplied { reason } => format!(
            "vsd: what operation {operation} changes on this machine could not be applied: {reason}; \
             `vsd operation show {operation}` tries again"
        ),
        LocalNote::TicketNotUpdated { reason } => {
            format!("vsd: the ticket of operation {operation} could not be updated: {reason}")
        }
    })
}

impl OperationObserver for Progress {
    fn noted(&self, operation: OperationId, note: &LocalNote) {
        if let Some(line) = note_line(operation, note) {
            eprintln!("{line}");
        }
    }

    fn uploading(&self, id: OperationId) {
        self.pend(id, Stage::Uploading);
    }

    fn submitting(&self, id: OperationId) {
        self.pend(id, Stage::Submitting);
    }

    fn accepted(&self, view: &OperationView) {
        self.recorded(|recorder| recorder.accepted(view));
    }

    fn tracking(&self, id: OperationId) {
        self.pend(id, Stage::Accepted);
    }

    fn updated(&self, view: &OperationView) {
        self.screen()
            .update(view, Instant::now(), &mut io::stderr().lock());
        if view.finished_at.is_some() {
            self.recorded(|recorder| recorder.finished(view));
        }
        self.changed.notify_one();
    }
}

pub(crate) async fn run(cli: Cli) -> Result<()> {
    let chain = cli.command.chain();
    let redraw = io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let format = cli.format();
    let ui = Ui {
        format,
        progress: Arc::new(Progress::new(Screen::new(
            redraw,
            chain,
            format == crate::output::Format::Json,
        ))),
    };
    let progress = &ui.progress;
    let command = commands::run(cli, &ui);
    tokio::pin!(command);
    // Commands without a submitted or observed operation retain normal signal handling.
    tokio::select! {
        biased;
        result = &mut command => return result,
        () = progress.changed.notified() => {}
    }
    let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let result = loop {
        let tick = progress.screen().needs_tick();
        tokio::select! {
            biased;
            _ = signal.recv() => break Err(progress.screen().detach().into()),
            result = &mut command => break result,
            () = progress.changed.notified() => {}
            () = tokio::time::sleep(FRAME), if tick => {
                progress.screen().tick(Instant::now(), &mut io::stderr().lock());
            }
        }
    };
    progress
        .screen()
        .end(result.is_ok(), &mut io::stderr().lock());
    result
}

#[derive(Debug)]
struct Screen {
    redraw: bool,
    /// The chain whose steps are reported one line each, if the command is
    /// one.
    chain: Option<Chain>,
    json: bool,
    pending: Option<Pending>,
    active: Option<Active>,
    steps: Vec<OperationAnswer>,
}

/// The operation a Ctrl-C would leave, and how far it got, so the message
/// can say whether it exists.
#[derive(Clone, Copy, Debug)]
struct Pending {
    id: OperationId,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Its content is being put: nothing is submitted (D28).
    Uploading,
    /// Its submission is being sent: the server may or may not have it.
    Submitting,
    /// The server answered for it.
    Accepted,
}

#[derive(Debug)]
struct Active {
    view: OperationView,
    since: Instant,
    shown: Vec<Phase>,
    frame: usize,
    painted: bool,
}

impl Screen {
    fn new(redraw: bool, chain: Option<Chain>, json: bool) -> Self {
        Self {
            redraw,
            chain,
            json,
            pending: None,
            active: None,
            steps: Vec::new(),
        }
    }

    fn update(&mut self, view: &OperationView, now: Instant, out: &mut impl Write) {
        self.pending = Some(Pending {
            id: view.operation,
            stage: Stage::Accepted,
        });
        if view.finished_at.is_some() {
            self.end(succeeded(view), out);
            if let Some(chain) = self.chain {
                if !self.json {
                    let _ = writeln!(out, "{}", step_line(view, step_width(chain)));
                }
                self.steps.push(OperationAnswer {
                    operation: view.clone(),
                });
            }
            return;
        }
        if let Some(active) = &mut self.active {
            active.view.clone_from(view);
        } else {
            self.active = Some(Active {
                view: view.clone(),
                since: now,
                shown: Vec::new(),
                frame: 0,
                painted: false,
            });
        }
        self.tick(now, out);
    }

    fn needs_tick(&self) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active
                .phase()
                .is_some_and(|phase| self.redraw || !active.shown.contains(&phase))
        })
    }

    fn tick(&mut self, now: Instant, out: &mut impl Write) {
        let Some(active) = &mut self.active else {
            return;
        };
        let Some(phase) = active.phase() else {
            active.clear(out);
            return;
        };
        if now.duration_since(active.since) < DELAY {
            return;
        }
        let first = !active.shown.contains(&phase);
        if first {
            active.shown.push(phase);
        }
        if self.redraw {
            // The time since the operation was first seen: a long readiness
            // wait shows that it is still waiting, not stuck.
            let seconds = now.duration_since(active.since).as_secs();
            let _ = write!(
                out,
                "{CLEAR}{} {phase}  {}",
                FRAMES[active.frame],
                crate::render::span(seconds)
            );
            let _ = out.flush();
            active.frame = (active.frame + 1) % FRAMES.len();
            active.painted = true;
        } else if first {
            let _ = writeln!(out, "{phase}");
        }
    }

    fn end(&mut self, success: bool, out: &mut impl Write) {
        if let Some(mut active) = self.active.take() {
            active.clear(out);
            if self.redraw && !success {
                for phase in active.shown {
                    let _ = writeln!(out, "  {phase}");
                }
            }
        }
    }

    fn detach(&mut self) -> WorkspaceError {
        let Some(Pending { id, stage }) = self.pending else {
            return WorkspaceError::Input("no operation to follow".into());
        };
        let cause = match stage {
            Stage::Uploading => WorkspaceError::UploadInterrupted,
            Stage::Submitting => WorkspaceError::SubmissionInterrupted { id },
            Stage::Accepted => {
                let last = self
                    .active
                    .as_ref()
                    .map(|active| &active.view)
                    .or_else(|| self.steps.last().map(|step| &step.operation))
                    .filter(|view| view.operation == id);
                WorkspaceError::Detached {
                    id,
                    last: last.cloned().map(Box::new),
                }
            }
        };
        let Some(chain) = self.chain else {
            return cause;
        };
        let mut steps = std::mem::take(&mut self.steps);
        if let Some(active) = &self.active {
            steps.push(OperationAnswer {
                operation: active.view.clone(),
            });
        }
        WorkspaceError::ChainStopped {
            chain,
            steps,
            source: Box::new(cause),
        }
    }
}

impl Active {
    fn phase(&self) -> Option<Phase> {
        if let OperationState::Running { phase } = self.view.state
            && phase != Phase::Recording
        {
            Some(phase)
        } else {
            None
        }
    }

    fn clear(&mut self, out: &mut impl Write) {
        if self.painted {
            let _ = write!(out, "{CLEAR}");
            let _ = out.flush();
            self.painted = false;
        }
    }
}

/// The widest command name among a chain's steps, which aligns their lines.
fn step_width(chain: Chain) -> usize {
    let widest = match chain {
        Chain::Deploy => OperationKind::Prepare,
        Chain::Rollback => OperationKind::RevisionCopy,
    };
    crate::render::operations::command_name(widest).len()
}

/// One finished step of a chain: mark, command, what it did, how long.
fn step_line(view: &OperationView, width: usize) -> String {
    let mark = if succeeded(view) { "✓" } else { "✗" };
    let took = view.finished_at.map_or(0, |finished| {
        finished
            .unix_millis()
            .saturating_sub(view.accepted_at.unix_millis())
    });
    let seconds = Duration::from_millis(took).as_secs_f64();
    format!(
        "  {mark} {:<width$}  {}  {seconds:.1}s",
        crate::render::operations::command_name(view.kind),
        summary(view)
    )
}

fn summary(view: &OperationView) -> String {
    if let Some(findings) = crate::render::operations::check_findings(view) {
        return findings;
    }
    if !matches!(view.state, OperationState::Succeeded { .. }) {
        return outcome_text(&view.state);
    }
    match view.detail.as_deref() {
        Some(OperationDetail::Prepared(plan)) => {
            crate::render::operations::effects(&plan.effects, false, false)
        }
        Some(OperationDetail::Started { effects, .. }) => {
            crate::render::operations::effects(effects, true, false)
        }
        Some(OperationDetail::RevisionCreated(entry)) => match entry.revision.copied_from {
            Some(source) => format!(
                "Revision {}, a copy of {}",
                entry.revision.number, source.number
            ),
            None => outcome_text(&view.state),
        },
        Some(
            OperationDetail::Published(_)
            | OperationDetail::InstallationCreated(_)
            | OperationDetail::Checked(_)
            | OperationDetail::Stopped(_)
            | OperationDetail::Cancelled(_)
            | OperationDetail::Gone,
        )
        | None => outcome_text(&view.state),
    }
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
