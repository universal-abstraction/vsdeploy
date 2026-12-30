//! Local presentation while the client's existing status poll is running:
//! it follows the observations of the mutation path (D33).
use crate::{
    again::Again, cli::Cli, commands, error::Result, interrupt::Interrupts, render::paint,
};
use std::{
    io::{self, Write},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use vsdeploy_domain::{
    OperationId, Remedy,
    operation::{CheckPhase, OperationKind, OperationResult, OperationState, Phase},
    symptom::told,
};
use vsdeploy_protocol::{OperationDetail, OperationView};
use vsdeploy_workspace::{
    deploy::Chain,
    interrupt::Interrupt,
    operations::{LocalNote, OperationObserver, failed_text, outcome_text, succeeded},
};

const DELAY: Duration = Duration::from_secs(2);
const FRAME: Duration = Duration::from_millis(100);
const FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
/// The exit status of a command that Ctrl-C or SIGTERM ended.
pub(crate) const INTERRUPTED: u8 = 130;
const CLEAR: &str = "\r\x1b[2K";
/// One line up, for a frame of more than one line.
const UP: &str = "\x1b[1A";

pub(crate) struct Ui {
    pub(crate) format: crate::output::Format,
    /// The command line, for an error that prints it again.
    pub(crate) typed: Again,
    pub(crate) progress: Arc<Progress>,
    /// Raised by Ctrl-C or SIGTERM once the command has sent or follows an operation.
    pub(crate) interrupt: Interrupt,
}

/// Command-scoped state shared by synchronous observations and the local clock.
#[derive(Debug)]
pub(crate) struct Progress {
    screen: Mutex<Screen>,
    changed: Notify,
    pub(crate) interrupts: Interrupts,
}

impl Progress {
    fn new(screen: Screen) -> Self {
        Self {
            screen: Mutex::new(screen),
            changed: Notify::new(),
            interrupts: Interrupts::default(),
        }
    }

    fn screen(&self) -> MutexGuard<'_, Screen> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Show the table of a Plan as a block of its own, before the question
    /// if there is one.
    pub(crate) fn plan(&self, table: &str) {
        eprintln!("\n{table}\n");
        self.screen().last = Last::Apart;
    }

    /// The question was answered, on a line that what follows belongs to.
    pub(crate) fn answered(&self) {
        self.screen().last = Last::Steps;
    }

    /// The outcome of the command comes next: it stands apart from the steps.
    pub(crate) fn outcome(&self) {
        self.screen().outcome(&mut io::stderr().lock());
    }

    /// The screen as wide as the terminal is now.
    fn screen_now(&self) -> MutexGuard<'_, Screen> {
        let mut screen = self.screen();
        screen.columns = crate::output::canvas().columns;
        screen
    }
}

/// What a person is told about this machine's own state, or nothing where
/// the command's own answer says it already.
fn note_line(operation: OperationId, note: &LocalNote) -> Option<String> {
    Some(match note {
        // The push's own line names the Revision the copy stands on.
        LocalNote::Pushed { .. } => return None,
        LocalNote::Followed {
            copy,
            release,
            version,
        } => format!(
            "The local files of {} go with {} now",
            copy.name,
            crate::render::operations::release_name(*release, version),
        ),
        LocalNote::OverOwnCopy { copy, number } => format!(
            "The push has the files of the configuration copy of {}, not those of Revision \
             {number}, which your rollback or `vsd revision copy` made",
            copy.name
        ),
        LocalNote::Placeholders { copy, left } => {
            let places: Vec<String> = left
                .iter()
                .map(|(file, line)| format!("{file} line {line}"))
                .collect();
            format!(
                "The configuration of {} still has the example value CHANGEME: {}; it is sent as \
                 it is, so write the real value before you deploy",
                copy.name,
                places.join(", ")
            )
        }
        LocalNote::MovedOn { copy, kind } => format!(
            "vsd: the configuration copy of {copy} moved on since `{}` {operation} was sent; \
             its outcome changed nothing in the copy",
            crate::render::operations::command_name(*kind)
        ),
        LocalNote::Unapplied { reason } => format!(
            "vsd: what operation {operation} changes on this machine could not be applied: {reason}; \
             `vsd operation show {operation}` tries again"
        ),
        LocalNote::ContextNotRecorded { reason } => {
            format!("vsd: cannot record the context: {reason}")
        }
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

    fn uploading(&self, _: OperationId) {
        self.changed.notify_one();
    }

    fn submitting(&self, _: OperationId) {
        self.changed.notify_one();
    }

    fn tracking(&self, _: OperationId) {
        self.changed.notify_one();
    }

    fn updated(&self, view: &OperationView) {
        self.screen_now()
            .update(view, Instant::now(), &mut io::stderr().lock());
        self.changed.notify_one();
    }
}

pub(crate) async fn run(cli: Cli) -> Result<()> {
    let chain = cli.command.chain();
    let verbose = cli.command.verbose_checks();
    let canvas = crate::output::canvas();
    let format = cli.format();
    let ui = Ui {
        format,
        typed: cli.typed.clone(),
        progress: Arc::new(Progress::new(
            Screen::new(canvas.color, chain, format == crate::output::Format::Json)
                .verbose(verbose),
        )),
        interrupt: Interrupt::default(),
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
    let mut signals = progress.interrupts.take_over()?;
    let mut interrupted = false;
    let result = loop {
        let tick = progress.screen().needs_tick();
        tokio::select! {
            biased;
            // The command ends itself and says where it stood; a second
            // signal does not wait for that.
            () = signals.next(&progress.interrupts) => {
                if interrupted {
                    std::process::exit(i32::from(INTERRUPTED));
                }
                interrupted = true;
                ui.interrupt.raise();
            }
            result = &mut command => break result,
            () = progress.changed.notified() => {}
            () = tokio::time::sleep(FRAME), if tick => {
                progress.screen_now().tick(Instant::now(), &mut io::stderr().lock());
            }
        }
    };
    progress
        .screen()
        .end(result.is_ok(), &mut io::stderr().lock());
    if result.is_err() {
        progress.outcome();
    }
    result
}

/// What the last lines are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Last {
    /// Nothing the outcome has to stand apart from.
    #[default]
    Apart,
    /// Steps of a chain, or a question that was answered.
    Steps,
}

#[derive(Debug)]
struct Screen {
    redraw: bool,
    /// The chain whose steps are reported one line each, if the command is
    /// one.
    chain: Option<Chain>,
    /// The widest command name among the steps, which aligns their lines.
    width: usize,
    json: bool,
    /// `--verbose`: what each check that passed printed, too (D40).
    verbose: bool,
    /// The terminal's width, when known: redrawn lines are cut to it.
    columns: Option<usize>,
    last: Last,
    active: Option<Active>,
}

#[derive(Debug)]
struct Active {
    view: OperationView,
    since: Instant,
    shown: Vec<Phase>,
    frame: usize,
    /// Lines on the terminal that the next frame replaces.
    painted: usize,
    /// The check that runs and when it was first seen running.
    check_since: Option<(u16, Instant)>,
    /// Plain output: the step's first line and the checks already printed.
    plain_head: bool,
    plain_rows: usize,
}

/// A redrawn line cut to one character less than the terminal is wide, so
/// it stays on one row; the characters vsd draws are one column each.
fn fit(line: String, columns: Option<usize>) -> String {
    match columns {
        Some(columns) if line.chars().count() >= columns => {
            line.chars().take(columns.saturating_sub(1)).collect()
        }
        Some(_) | None => line,
    }
}

/// What plain output printed of a Check while it ran: its first line and
/// how many of its check lines.
#[derive(Clone, Copy, Default)]
struct Printed {
    head: bool,
    rows: usize,
}

/// The first line of a Check in plain output: `· check    runs 3 checks`.
fn plain_head(
    view: &OperationView,
    width: usize,
    checks: &crate::render::checks::Checks,
) -> String {
    format!(
        "  · {:<width$}  runs {}",
        crate::render::operations::command_name(view.kind),
        crate::render::operations::count(
            u64::try_from(checks.declared.len()).unwrap_or(u64::MAX),
            "check"
        )
    )
}

impl Screen {
    fn new(redraw: bool, chain: Option<Chain>, json: bool) -> Self {
        Self {
            redraw,
            chain,
            width: chain.map_or(0, step_width),
            json,
            verbose: false,
            columns: None,
            last: Last::Apart,
            active: None,
        }
    }

    fn outcome(&mut self, out: &mut impl Write) {
        if std::mem::take(&mut self.last) == Last::Steps && !self.json {
            let _ = writeln!(out);
        }
    }

    fn update(&mut self, view: &OperationView, now: Instant, out: &mut impl Write) {
        // A deploy may start with a step that is not part of every deploy.
        let name = crate::render::operations::command_name(view.kind);
        self.width = self.width.max(name.len());
        if view.finished_at.is_some() {
            let printed = self
                .active
                .as_ref()
                .filter(|active| active.view.operation == view.operation)
                .map_or_else(Printed::default, |active| Printed {
                    head: active.plain_head,
                    rows: active.plain_rows,
                });
            self.end(succeeded(view), out);
            if self.chain.is_some() {
                if !self.json {
                    self.finished_step(view, printed, out);
                    self.last = Last::Steps;
                }
            } else if self.verbose && !self.json {
                Self::passed_output(view, out);
            }
            return;
        }
        match &mut self.active {
            Some(active) if active.view.operation == view.operation => {
                active.view.clone_from(view);
            }
            Some(_) | None => {
                self.active = Some(Active {
                    view: view.clone(),
                    since: now,
                    shown: Vec::new(),
                    frame: 0,
                    painted: 0,
                    check_since: None,
                    plain_head: false,
                    plain_rows: 0,
                });
            }
        }
        if let Some(active) = &mut self.active {
            active.note_check(now);
        }
        if !self.redraw && !self.json && self.chain.is_some() {
            self.plain_checks(self.width, out);
        }
        self.tick(now, out);
    }

    /// A finished step of a chain: its line and, for a Check, a line per
    /// check under it (D40). Plain output has one order whatever was seen
    /// while the Check ran: its first line, each check, then the step
    /// line; only what was not printed yet is printed now.
    fn finished_step(&self, view: &OperationView, printed: Printed, out: &mut impl Write) {
        let width = self.width;
        let checks = crate::render::checks::Checks::of(view);
        let rows = checks
            .as_ref()
            .map_or_else(Vec::new, |checks| checks.lines(None));
        let indent = text_column(width);
        if self.redraw || rows.is_empty() {
            let _ = writeln!(out, "{}", step_line(view, width, self.redraw));
            for line in crate::render::checks::tree(indent, &rows) {
                let _ = writeln!(out, "{line}");
            }
        } else {
            if !printed.head
                && let Some(checks) = &checks
            {
                let _ = writeln!(out, "{}", plain_head(view, width, checks));
            }
            for line in crate::render::checks::tree(indent, &rows)
                .iter()
                .skip(printed.rows)
            {
                let _ = writeln!(out, "{line}");
            }
            let _ = writeln!(out, "{}", step_line(view, width, self.redraw));
        }
        for line in crate::render::operations::notice_lines(view) {
            let _ = writeln!(out, "{:indent$}{line}", "");
        }
        if self.verbose {
            Self::passed_output(view, out);
        }
    }

    fn passed_output(view: &OperationView, out: &mut impl Write) {
        if let Some(checks) = crate::render::checks::Checks::of(view) {
            for line in crate::render::checks::passed_output(&checks) {
                let _ = writeln!(out, "{line}");
            }
        }
    }

    /// Plain output of a chain's Check: once its checks are known, a first
    /// line, then each check once, as its run is known (D40).
    fn plain_checks(&mut self, width: usize, out: &mut impl Write) {
        let Some(active) = &mut self.active else {
            return;
        };
        let Some(checks) = crate::render::checks::Checks::of(&active.view) else {
            return;
        };
        let rows = checks.lines(None);
        if rows.len() <= active.plain_rows {
            return;
        }
        let indent = text_column(width);
        if !active.plain_head {
            let _ = writeln!(out, "{}", plain_head(&active.view, width, &checks));
            active.plain_head = true;
            self.last = Last::Steps;
        }
        // The guide of a check depends on what follows it in the
        // declaration, not on what is known yet.
        let total = checks.declared.len();
        for (place, row) in rows.iter().enumerate().skip(active.plain_rows) {
            let guide = if place + 1 == total { '└' } else { '├' };
            let text = format!("{guide} {}", row.text);
            let line = crate::render::checks::aligned(indent, &text, row.took.as_deref());
            let _ = writeln!(out, "{line}");
        }
        active.plain_rows = rows.len();
    }

    /// The width of the terminal the redrawn lines are drawn on.
    #[cfg(test)]
    #[must_use]
    fn columns(mut self, columns: Option<usize>) -> Self {
        self.columns = columns;
        self
    }

    #[must_use]
    fn verbose(mut self, verbose: bool) -> Self {
        self.verbose = verbose;
        self
    }

    fn needs_tick(&self) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.phase().is_some_and(|phase| {
                self.redraw || (!active.shown.contains(&phase) && !self.checks_of_chain(active))
            })
        })
    }

    /// A chain's Check shows its checks instead of its phases.
    fn checks_of_chain(&self, active: &Active) -> bool {
        self.chain.is_some() && active.view.kind == OperationKind::Check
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
        let check_block =
            self.chain.is_some() || crate::render::checks::Checks::of(&active.view).is_some();
        let block = if check_block && active.view.kind == OperationKind::Check {
            Some(check_block_lines(active, self.width, now))
        } else {
            None
        };
        if self.redraw {
            let lines = block.unwrap_or_else(|| {
                // The time since the operation was first seen: a long readiness
                // wait shows that it is still waiting, not stuck.
                let seconds = now.duration_since(active.since).as_secs();
                vec![format!(
                    "{} {phase}  {}",
                    FRAMES[active.frame],
                    crate::render::span(seconds)
                )]
            });
            // A redrawn line never wraps, so clearing it clears its row.
            let lines: Vec<String> = lines
                .into_iter()
                .map(|line| fit(line, self.columns))
                .collect();
            active.clear(out);
            let _ = write!(out, "{}", lines.join("\n"));
            let _ = out.flush();
            active.frame = (active.frame + 1) % FRAMES.len();
            active.painted = lines.len();
        } else if first && !(self.chain.is_some() && active.view.kind == OperationKind::Check) {
            let width = self.width;
            let _ = if self.chain.is_some() {
                self.last = Last::Steps;
                let name = crate::render::operations::command_name(active.view.kind);
                writeln!(out, "  · {name:<width$}  {phase}")
            } else {
                writeln!(out, "{phase}")
            };
        }
    }

    fn end(&mut self, success: bool, out: &mut impl Write) {
        if let Some(mut active) = self.active.take() {
            active.clear(out);
            // A Check's lines say where it got; its phases would repeat them.
            let lines = crate::render::checks::Checks::of(&active.view).is_some();
            if self.redraw && !success && !lines {
                if self.chain.is_some() && !active.shown.is_empty() {
                    self.last = Last::Steps;
                }
                for phase in active.shown {
                    let _ = writeln!(out, "  {phase}");
                }
            }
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

    /// Remove the painted lines: the cursor stays on the last of them.
    fn clear(&mut self, out: &mut impl Write) {
        if self.painted > 0 {
            let _ = write!(out, "{CLEAR}");
            for _ in 1..self.painted {
                let _ = write!(out, "{UP}{CLEAR}");
            }
            let _ = out.flush();
            self.painted = 0;
        }
    }

    /// Remember when the running check was first seen, for its seconds.
    fn note_check(&mut self, now: Instant) {
        if let OperationState::Running {
            phase: Phase::Check(CheckPhase::RunningCheck { index, .. }),
        } = self.view.state
            && self.check_since.is_none_or(|(seen, _)| seen != index)
        {
            self.check_since = Some((index, now));
        }
    }
}

/// The column a step's text starts in: after the mark and the command.
fn text_column(width: usize) -> usize {
    width + 6
}

/// A Check while it runs: its step line with the spinner and the check
/// that runs, and a line per check that ended and the one that runs (D40).
fn check_block_lines(active: &Active, width: usize, now: Instant) -> Vec<String> {
    let frame = FRAMES[active.frame];
    let name = crate::render::operations::command_name(active.view.kind);
    let checks = crate::render::checks::Checks::of(&active.view);
    let summary = checks
        .and_then(|checks| checks.summary())
        .or_else(|| active.phase().map(|phase| phase.to_string()))
        .unwrap_or_default();
    let mut lines = vec![format!("  {frame} {name:<width$}  {summary}")];
    if let Some(checks) = checks {
        let seconds = active
            .check_since
            .map_or(0, |(_, since)| now.duration_since(since).as_secs());
        let rows = checks.lines(Some((frame, seconds)));
        lines.extend(crate::render::checks::tree(text_column(width), &rows));
    }
    lines
}

/// The widest command name among the steps every chain of its kind has.
fn step_width(chain: Chain) -> usize {
    let widest = match chain {
        Chain::Deploy => OperationKind::Prepare,
        Chain::Configure => OperationKind::InstallationConfigure,
        Chain::Rollback => OperationKind::RevisionCopy,
        Chain::Prune => OperationKind::RevisionRemove,
    };
    crate::render::operations::command_name(widest).len()
}

/// One finished step of a chain: mark, command, what it did, how long.
fn step_line(view: &OperationView, width: usize, color: bool) -> String {
    let mark = if succeeded(view) {
        "✓".to_owned()
    } else {
        paint::failure("✗", color)
    };
    let took = view.finished_at.map_or(0, |finished| {
        finished
            .unix_millis()
            .saturating_sub(view.accepted_at.unix_millis())
    });
    let head = format!(
        "  {mark} {:<width$}  ",
        crate::render::operations::command_name(view.kind)
    );
    let summary = summary(view);
    // A Check that declares none ran nothing: no time to tell.
    let took = (summary != NO_CHECKS)
        .then(|| format!("{:.1}s", Duration::from_millis(took).as_secs_f64()));
    let column = text_column(width);
    let line = crate::render::checks::aligned(column, &summary, took.as_deref());
    format!("{head}{}", &line[column..])
}

/// What stopped a step, in a few words: the error under the steps says it all.
fn unsuccessful(state: &OperationState) -> String {
    if let OperationState::Failed {
        phase,
        remedy,
        symptoms,
        ..
    } = state
    {
        return match remedy {
            Some(Remedy::AllowRestart(service)) => format!("{service} needs a confirmation"),
            Some(_) | None if symptoms.is_empty() => failed_text(*phase),
            Some(_) | None => told(symptoms, ""),
        };
    }
    outcome_text(state)
}

const NO_CHECKS: &str = "no checks declared · passed";

fn summary(view: &OperationView) -> String {
    if let Some(findings) = crate::render::operations::check_findings(view) {
        return findings;
    }
    if !matches!(view.state, OperationState::Succeeded { .. }) {
        return unsuccessful(&view.state);
    }
    if let OperationState::Succeeded {
        result: OperationResult::ReleaseRemoved(release),
    } = &view.state
    {
        return crate::render::operations::release_name(release.sequence, &release.version);
    }
    if let OperationState::Succeeded {
        result: OperationResult::RevisionRemoved(revision),
    } = &view.state
    {
        return revision.number.map_or_else(
            || format!("Revision {}", revision.revision),
            |number| format!("Revision {number}"),
        );
    }
    match view.detail.as_deref() {
        Some(OperationDetail::Prepared(plan)) => {
            let effects = crate::render::operations::effects(&plan.effects, false, false);
            match crate::render::operations::displaced(plan) {
                Some(displaced) => format!("{effects} · {displaced}"),
                None => effects,
            }
        }
        Some(OperationDetail::Started { effects, .. }) => {
            crate::render::operations::went(view, effects, false)
        }
        Some(OperationDetail::RevisionCreated(entry)) => match entry.revision.copied_from {
            Some(source) => format!(
                "Revision {}, a copy of {}",
                entry.revision.number, source.number
            ),
            None if view.kind == OperationKind::InstallationConfigure => {
                format!("Revision {}", entry.revision.number)
            }
            None => outcome_text(&view.state),
        },
        Some(OperationDetail::Settled(_)) => "nothing to change".to_owned(),
        Some(
            OperationDetail::Published(_)
            | OperationDetail::InstallationCreated(_)
            | OperationDetail::Checked(_)
            | OperationDetail::Checking(_)
            | OperationDetail::Stopped(_)
            | OperationDetail::Cancelled(_)
            | OperationDetail::NetworkCreated(_)
            | OperationDetail::Ran(_)
            | OperationDetail::Gone,
        )
        | None => outcome_text(&view.state),
    }
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
