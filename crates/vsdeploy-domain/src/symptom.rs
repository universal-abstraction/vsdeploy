//! What was seen of a failure: which service or artifact it is about, what
//! went wrong with it, and what it printed. The reason of a failed operation
//! is one line; this is what a person needs beside it to fix the cause without
//! opening a log.
use crate::{LogicalName, check::clean_output, status::HealthCheck};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What went wrong with a service or an artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Trouble {
    /// The service did not come up.
    DidNotStart,
    /// It runs or ran, and its health check did not pass.
    DidNotBecomeHealthy,
    /// It started and then ended or was started again.
    DidNotKeepRunning,
    /// The image of the artifact was not built.
    WasNotBuilt,
}
impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DidNotStart => "did not start",
            Self::DidNotBecomeHealthy => "did not become healthy",
            Self::DidNotKeepRunning => "did not keep running",
            Self::WasNotBuilt => "was not built",
        })
    }
}

/// One service or artifact of a failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symptom {
    pub subject: LogicalName,
    pub trouble: Trouble,
    /// The newest run of the service's health check, when it failed and the
    /// backend could still read it.
    pub check: Option<HealthCheck>,
    /// The newest lines the service or the build printed, oldest first, as
    /// they were indented; at most [`Symptom::LINES_MAX`].
    pub output: Vec<String>,
}
impl Symptom {
    pub const LINES_MAX: usize = 12;
    /// The most characters of a line, with the ellipsis of a shortened one.
    pub const LINE_MAX: usize = 200;
    /// How many services of one failure are described.
    pub const COUNT_MAX: usize = 4;

    pub fn new(subject: LogicalName, trouble: Trouble) -> Self {
        Self {
            subject,
            trouble,
            check: None,
            output: Vec::new(),
        }
    }

    #[must_use]
    pub fn check(mut self, check: Option<HealthCheck>) -> Self {
        self.check = check.filter(|check| !check.passed());
        self
    }

    /// Keep the newest of `lines`, safe to print, without the indentation all
    /// of them share.
    #[must_use]
    pub fn output(mut self, lines: &[String]) -> Self {
        let lines: Vec<String> = lines
            .iter()
            .map(|line| clean_output(line).replace('\n', " ").replace('\t', "    "))
            .map(|line| line.trim_end().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        let newest = &lines[lines.len().saturating_sub(Self::LINES_MAX)..];
        let indent = |line: &String| line.len() - line.trim_start_matches(' ').len();
        let shared = newest.iter().map(indent).min().unwrap_or_default();
        self.output = newest
            .iter()
            .map(|line| shortened(&line[shared..]))
            .collect();
        self
    }
}

fn shortened(line: &str) -> String {
    if line.chars().count() <= Symptom::LINE_MAX {
        return line.to_owned();
    }
    let kept = line.chars().take(Symptom::LINE_MAX - 1);
    kept.chain(['…']).collect()
}

/// `api did not start`, `db and worker did not start; api did not become
/// healthy`: each trouble once, with every service or artifact that has it.
/// `of` follows the names: ` of Release 4 (1.3.0)`, or nothing.
pub fn told(symptoms: &[Symptom], of: &str) -> String {
    let mut troubles: Vec<(Trouble, Vec<&str>)> = Vec::new();
    for symptom in symptoms {
        let name = symptom.subject.as_str();
        match troubles.iter_mut().find(|(t, _)| *t == symptom.trouble) {
            Some((_, names)) => names.push(name),
            None => troubles.push((symptom.trouble, vec![name])),
        }
    }
    let told: Vec<String> = troubles
        .iter()
        .map(|(trouble, names)| {
            let trouble = trouble.to_string();
            let trouble = match names.len() {
                1 => trouble,
                _ => trouble.replace("was ", "were "),
            };
            format!("{}{of} {trouble}", listed(names))
        })
        .collect();
    told.join("; ")
}

/// `a`, `a and b`, `a, b and c`.
pub fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timestamp;

    fn of(name: &str, trouble: Trouble) -> Symptom {
        Symptom::new(LogicalName::new(name).unwrap(), trouble)
    }

    #[test]
    fn a_failure_names_each_trouble_once() {
        let one = [of("api", Trouble::DidNotStart)];
        assert_eq!(told(&one, ""), "api did not start");
        assert_eq!(
            told(&one, " of Release 4 (1.3.0)"),
            "api of Release 4 (1.3.0) did not start"
        );
        let several = [
            of("db", Trouble::DidNotStart),
            of("api", Trouble::DidNotBecomeHealthy),
            of("worker", Trouble::DidNotStart),
        ];
        assert_eq!(
            told(&several, ""),
            "db and worker did not start; api did not become healthy"
        );
    }

    #[test]
    fn output_keeps_its_newest_lines_and_their_indentation() {
        let lines: Vec<String> = (0..20).map(|n| format!("    line {n}")).collect();
        let symptom = of("api", Trouble::DidNotStart).output(&lines);
        assert_eq!(symptom.output.len(), Symptom::LINES_MAX);
        assert_eq!(symptom.output.last().unwrap(), "line 19");
        let told = [
            "Traceback:".to_owned(),
            "  File \"a.py\"\u{1b}[31m".to_owned(),
            "é".repeat(300),
        ];
        let symptom = of("api", Trouble::DidNotStart).output(&told);
        assert_eq!(symptom.output[..2], ["Traceback:", "  File \"a.py\""]);
        let kept = "é".repeat(Symptom::LINE_MAX - 1);
        assert_eq!(symptom.output[2], format!("{kept}…"));
    }

    #[test]
    fn a_health_check_that_passed_is_no_symptom() {
        let check = |code| Some(HealthCheck::new(Timestamp::from_unix_millis(0), code, "x"));
        let symptom = of("api", Trouble::DidNotStart);
        assert!(symptom.clone().check(check(0)).check.is_none());
        assert!(symptom.check(check(1)).check.is_some());
    }
}
