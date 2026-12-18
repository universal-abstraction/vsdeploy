//! Immutable Checks of a prepared Plan.
use crate::{
    id::{CheckId, InstallationId, PlanId},
    installation::{Installation, Selection},
    plan::Plan,
    rule::RuleError,
    value::{LogicalName, Reason, Timestamp},
};

/// How data moves from the running to the new version. Managed state adds a
/// state plan here later (extensions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DataTransition {
    /// The application migrates its own data on start.
    ApplicationManaged,
}

/// The newest bytes of a check's output kept with its result (D25).
pub const CHECK_OUTPUT_MAX: usize = 4096;

/// How one declared check ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckRunOutcome {
    Passed,
    Exited {
        code: i32,
    },
    /// Ended by a signal, for example at its memory limit.
    Signalled,
    TimedOut,
}

/// One declared check as it ran.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckRun {
    pub service: LogicalName,
    /// The command as the manifest declares it.
    pub command: Vec<String>,
    pub outcome: CheckRunOutcome,
    pub duration_ms: u64,
    /// The newest output (standard output and error as they arrived), at
    /// most [`CHECK_OUTPUT_MAX`] bytes; empty when it timed out.
    pub output: String,
}
impl CheckRun {
    pub fn passed(&self) -> bool {
        self.outcome == CheckRunOutcome::Passed
    }
    /// Why it did not pass, in one line; `None` when it passed.
    pub fn reason(&self) -> Option<String> {
        let service = &self.service;
        match self.outcome {
            CheckRunOutcome::Passed => None,
            CheckRunOutcome::Exited { code } => {
                Some(format!("the check of {service} exited with {code}"))
            }
            CheckRunOutcome::Signalled => Some(format!(
                "the check of {service} was ended by a signal (a memory limit?)"
            )),
            CheckRunOutcome::TimedOut => Some(format!("the check of {service} timed out")),
        }
    }
}

/// The declared checks in their order, as far as they ran: the first that
/// does not pass ends the Check. No runs means the Release declares none.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckResult {
    runs: Vec<CheckRun>,
}
impl CheckResult {
    /// Runs as the backend reports them; each output is cut to its newest
    /// [`CHECK_OUTPUT_MAX`] bytes.
    pub fn new(mut runs: Vec<CheckRun>) -> Self {
        for run in &mut runs {
            if run.output.len() > CHECK_OUTPUT_MAX {
                let mut cut = run.output.len() - CHECK_OUTPUT_MAX;
                while !run.output.is_char_boundary(cut) {
                    cut += 1;
                }
                run.output.drain(..cut);
            }
        }
        Self { runs }
    }
    pub fn runs(&self) -> &[CheckRun] {
        &self.runs
    }
    pub fn passed(&self) -> bool {
        self.runs.iter().all(CheckRun::passed)
    }
    /// Why the Check did not pass; `None` when it passed.
    pub fn reason(&self) -> Option<Reason> {
        self.runs
            .iter()
            .find_map(CheckRun::reason)
            .map(|reason| Reason::lossy(&reason))
    }
}

/// The persisted form of a [`Check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRecord {
    pub id: CheckId,
    pub installation_id: InstallationId,
    pub plan_id: PlanId,
    /// What was running when the Plan was checked.
    pub active_at_check: Option<Selection>,
    pub data_transition: DataTransition,
    pub result: CheckResult,
    pub checked_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check(CheckRecord);
impl Check {
    /// Record a Check of the Installation's prepared Plan, together with what
    /// was running at that moment.
    pub fn new(
        id: CheckId,
        installation: &Installation,
        plan: &Plan,
        result: CheckResult,
        checked_at: Timestamp,
    ) -> Result<Self, RuleError> {
        installation.ensure_active()?;
        if plan.installation_id() != installation.id() {
            return Err(RuleError::WrongInstallation(installation.id()));
        }
        if installation.prepared().map(|s| s.plan()) != Some(plan.id()) {
            return Err(RuleError::NotPrepared(plan.id()));
        }
        Ok(Self(CheckRecord {
            id,
            installation_id: installation.id(),
            plan_id: plan.id(),
            active_at_check: installation.active(),
            data_transition: DataTransition::ApplicationManaged,
            result,
            checked_at,
        }))
    }
    /// Every combination of fields is a Check that [`Check::new`] can produce.
    pub fn restore(record: CheckRecord) -> Self {
        Self(record)
    }
    pub fn to_record(&self) -> CheckRecord {
        self.0.clone()
    }

    /// The Check that decides whether `plan` may be promoted: the latest Check
    /// of that Plan, which must have passed. A failed re-check blocks Promote
    /// even if an earlier Check passed. Checks of one Installation never run
    /// at the same time; should two share a timestamp, all of them must pass.
    pub fn deciding(plan: PlanId, checks: &[Check]) -> Result<&Check, RuleError> {
        let of_plan = || checks.iter().filter(|check| check.0.plan_id == plan);
        let latest = of_plan()
            .map(|check| check.0.checked_at)
            .max()
            .ok_or(RuleError::NotChecked(plan))?;
        let mut deciding = of_plan().filter(|check| check.0.checked_at == latest);
        let first = deciding.next().ok_or(RuleError::NotChecked(plan))?;
        if !first.passed() || deciding.any(|check| !check.passed()) {
            return Err(RuleError::NotChecked(plan));
        }
        Ok(first)
    }

    pub fn id(&self) -> CheckId {
        self.0.id
    }
    pub fn installation_id(&self) -> InstallationId {
        self.0.installation_id
    }
    pub fn plan_id(&self) -> PlanId {
        self.0.plan_id
    }
    pub fn active_at_check(&self) -> Option<Selection> {
        self.0.active_at_check
    }
    pub fn data_transition(&self) -> DataTransition {
        self.0.data_transition
    }
    pub fn result(&self) -> &CheckResult {
        &self.0.result
    }
    pub fn passed(&self) -> bool {
        self.0.result.passed()
    }
    pub fn checked_at(&self) -> Timestamp {
        self.0.checked_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(outcome: CheckRunOutcome, output: String) -> CheckRun {
        CheckRun {
            service: LogicalName::new("api").unwrap(),
            command: vec!["check".into()],
            outcome,
            duration_ms: 1,
            output,
        }
    }

    #[test]
    fn a_result_keeps_the_newest_output_and_names_the_failure() {
        let long = format!("{}é the end", "x".repeat(CHECK_OUTPUT_MAX));
        let result = CheckResult::new(vec![
            run(CheckRunOutcome::Passed, String::new()),
            run(CheckRunOutcome::Exited { code: 3 }, long),
        ]);
        let output = &result.runs()[1].output;
        assert!(output.len() <= CHECK_OUTPUT_MAX && output.ends_with("é the end"));
        assert!(!result.passed());
        assert_eq!(
            result.reason().unwrap().as_str(),
            "the check of api exited with 3"
        );
        assert!(CheckResult::new(Vec::new()).passed(), "no checks pass");
    }
}
