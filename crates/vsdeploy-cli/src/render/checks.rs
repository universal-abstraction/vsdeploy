//! The checks of a Check (D40): every declared check with its place, how
//! each that ran ended, and the output of the one that failed
//! (docs/contracts/cli-output.md, "Checks").
use vsdeploy_domain::{
    OperationId,
    check::{CheckName, CheckRun, clean_output},
    operation::{CheckPhase, OperationState, Phase},
};
use vsdeploy_protocol::{OperationDetail, OperationView};

/// How many of the failed check's newest lines an answer prints.
pub(crate) const OUTPUT_LINES: usize = 20;

/// From the text column of a step to the end of its duration: the column
/// durations end in, for step lines and the lines of checks alike.
pub(crate) const LINE: usize = 37;

/// The checks of a Check operation as the view knows them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Checks<'a> {
    pub(crate) declared: &'a [CheckName],
    pub(crate) runs: &'a [CheckRun],
    /// The check that runs now: its place (from 1) and name.
    pub(crate) running: Option<(u16, CheckName)>,
    /// Whether the Check passed, once it has a verdict.
    pub(crate) verdict: Option<bool>,
    /// The operation still runs: checks after the running one may run yet.
    pub(crate) live: bool,
}

impl<'a> Checks<'a> {
    /// The checks of a Check operation's view; `None` for another
    /// operation or a view without them.
    pub(crate) fn of(view: &'a OperationView) -> Option<Self> {
        let running = match view.state {
            OperationState::Running {
                phase: Phase::Check(CheckPhase::RunningCheck { index, name, .. }),
            } => Some((index, name)),
            OperationState::Accepted
            | OperationState::Running { .. }
            | OperationState::Succeeded { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. } => None,
        };
        let live = view.finished_at.is_none();
        match view.detail.as_deref()? {
            OperationDetail::Checked(check) => Some(Self {
                declared: &check.declared,
                runs: &check.runs,
                running: None,
                verdict: Some(check.passed),
                live: false,
            }),
            OperationDetail::Checking(checking) => Some(Self {
                declared: &checking.declared,
                runs: &checking.runs,
                running: running.filter(|(index, _)| usize::from(*index) > checking.runs.len()),
                verdict: None,
                live,
            }),
            OperationDetail::Published(_)
            | OperationDetail::InstallationCreated(_)
            | OperationDetail::RevisionCreated(_)
            | OperationDetail::Settled(_)
            | OperationDetail::Prepared(_)
            | OperationDetail::Started { .. }
            | OperationDetail::Stopped(_)
            | OperationDetail::Cancelled(_)
            | OperationDetail::NetworkCreated(_)
            | OperationDetail::Ran(_)
            | OperationDetail::Gone => None,
        }
    }

    pub(crate) fn failed(&self) -> Option<&'a CheckRun> {
        self.runs.iter().find(|run| !run.passed())
    }

    /// What the step line says: "4 checks passed", "files failed · 2 of 4
    /// ran", "no checks declared · passed", and while it runs "2/4 files".
    /// `None` without a verdict and with no check running.
    pub(crate) fn summary(&self) -> Option<String> {
        let total = self.declared.len();
        match self.verdict {
            Some(true) if total == 0 && self.runs.is_empty() => {
                Some("no checks declared · passed".to_owned())
            }
            Some(true) => Some(format!(
                "{} passed",
                super::operations::count(as_u64(self.runs.len()), "check")
            )),
            Some(false) => Some(match self.failed() {
                Some(run) => format!(
                    "{} failed · {} of {} ran",
                    run.name,
                    self.runs.len(),
                    total.max(self.runs.len())
                ),
                None => "a check did not pass".to_owned(),
            }),
            None => self
                .running
                .map(|(index, name)| format!("{index}/{total} {name}")),
        }
    }

    /// One line per check under the step: each that ended, the one that
    /// runs with `frame` and the seconds it runs, and, once nothing runs
    /// any more, those that did not run. While the Check runs, the checks
    /// after the running one are left out: the step line counts them.
    pub(crate) fn lines(&self, frame: Option<(char, u64)>) -> Vec<Row> {
        let mut rows = Vec::new();
        for (place, name) in self.declared.iter().enumerate() {
            if let Some(run) = self.runs.get(place) {
                rows.push(ran(run));
            } else if self
                .running
                .is_some_and(|(index, _)| usize::from(index) == place + 1)
            {
                if let Some((frame, seconds)) = frame {
                    rows.push(Row {
                        text: format!("{frame} {name}"),
                        took: Some(format!("{seconds}s")),
                    });
                }
            } else if !self.live {
                rows.push(Row {
                    text: format!("○ {name}  not run"),
                    took: None,
                });
            }
        }
        rows
    }
}

/// A check that ended: "✓ config", "✗ files  exited with 2", with its time.
fn ran(run: &CheckRun) -> Row {
    let text = if run.passed() {
        format!("✓ {}", run.name)
    } else {
        format!("✗ {}  {}", run.name, run.ended())
    };
    Row {
        text,
        took: Some(seconds(run.duration_ms)),
    }
}

/// "0.8s".
pub(crate) fn seconds(millis: u64) -> String {
    let tenths = millis.div_ceil(100);
    format!("{}.{}s", tenths / 10, tenths % 10)
}

fn as_u64(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// One line under a step: its text and how long it took.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) text: String,
    pub(crate) took: Option<String>,
}

/// `text` from column `indent`, with `took` ending at `indent + LINE`, at
/// least two spaces after the text.
pub(crate) fn aligned(indent: usize, text: &str, took: Option<&str>) -> String {
    let mut line = format!("{:indent$}{text}", "");
    if let Some(took) = took {
        let used = indent + text.chars().count();
        let end = indent + LINE;
        let gap = end.saturating_sub(used + took.chars().count()).max(2);
        line.push_str(&" ".repeat(gap));
        line.push_str(took);
    }
    line
}

/// The rows under a step whose text starts at column `indent`, hung from
/// it with a tree guide.
pub(crate) fn tree(indent: usize, rows: &[Row]) -> Vec<String> {
    rows.iter()
        .enumerate()
        .map(|(place, row)| {
            let guide = if place + 1 == rows.len() {
                '└'
            } else {
                '├'
            };
            aligned(
                indent,
                &format!("{guide} {}", row.text),
                row.took.as_deref(),
            )
        })
        .collect()
}

/// The rows of a standalone answer, two spaces in, without a guide.
pub(crate) fn listed(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|row| aligned(2, &row.text, row.took.as_deref()))
        .collect()
}

/// The newest lines a check printed, cleaned, each two spaces in, after a
/// line that says what was left out; the answer to "why did the Check
/// fail" (D40).
pub(crate) fn output(run: &CheckRun, operation: OperationId) -> Vec<String> {
    let text = clean_output(&run.output);
    let lines: Vec<&str> = text.lines().collect();
    if lines.iter().all(|line| line.trim().is_empty()) {
        // A blank tail of a longer output says where the rest is.
        return vec![if run.output_cut {
            format!(
                "  {} printed only blank lines at its end: vsd operation log {operation}",
                run.name
            )
        } else {
            format!("  {} printed nothing", run.name)
        }];
    }
    let kept = lines.len().min(OUTPUT_LINES);
    let earlier = lines.len() - kept;
    let log = format!("vsd operation log {operation}");
    let mut shown = Vec::with_capacity(kept + 1);
    match (earlier, run.output_cut) {
        (0, false) => {}
        (0, true) => shown.push(format!("  … earlier lines: {log}")),
        (1, false) => shown.push(format!("  … 1 earlier line: {log}")),
        (count, false) => shown.push(format!("  … {count} earlier lines: {log}")),
        (count, true) => shown.push(format!("  … more than {count} earlier lines: {log}")),
    }
    shown.extend(lines[earlier..].iter().map(|line| format!("  {line}")));
    shown
}

/// With `--verbose`: what each check that passed printed, under its name.
pub(crate) fn passed_output(checks: &Checks<'_>) -> Vec<String> {
    let mut shown = Vec::new();
    for run in checks.runs.iter().filter(|run| run.passed()) {
        let text = clean_output(&run.output);
        if text.trim().is_empty() {
            continue;
        }
        shown.push(format!("  output of {}:", run.name));
        shown.extend(text.lines().map(|line| format!("    {line}")));
    }
    shown
}

#[cfg(test)]
#[path = "checks_tests.rs"]
pub(crate) mod tests;
