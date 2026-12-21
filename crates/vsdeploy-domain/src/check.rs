//! Immutable Checks of a prepared Plan.
use crate::{
    id::{CheckId, InstallationId, PlanId},
    installation::{Installation, Selection},
    plan::Plan,
    rule::RuleError,
    value::{LogicalName, Reason, Timestamp, ValueError},
};
use std::fmt;

/// How data moves from the running to the new version. Managed state adds a
/// state plan here later (extensions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DataTransition {
    /// The application migrates its own data on start.
    ApplicationManaged,
}

/// The newest bytes of a check's output kept with its result (D25).
pub const CHECK_OUTPUT_MAX: usize = 4096;

/// The longest name a check may be given in the manifest.
pub const DECLARED_CHECK_NAME_MAX: usize = 32;

/// The longest check name: a default name is its service's (at most 48
/// bytes) with a number.
const CHECK_NAME_MAX: usize = 64;

/// The name of a declared check (D40): `[a-z0-9][a-z0-9-]*`, at most 64
/// bytes, unique within its Release. The manifest gives one of at most
/// [`DECLARED_CHECK_NAME_MAX`] bytes, or the check is named after its
/// service ([`CheckName::default_for`]). A value, so the phase that names
/// the running check stays one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CheckName {
    len: u8,
    bytes: [u8; CHECK_NAME_MAX],
}
impl CheckName {
    pub fn new(value: &str) -> Result<Self, ValueError> {
        let bytes = value.as_bytes();
        let allowed = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-';
        if bytes.is_empty()
            || bytes.len() > CHECK_NAME_MAX
            || bytes[0] == b'-'
            || !bytes.iter().all(allowed)
        {
            return Err(ValueError::new(
                "check name",
                "expected lowercase letters, digits and '-', starting with a letter or digit",
            ));
        }
        let mut name = Self {
            len: u8::try_from(bytes.len()).unwrap_or(u8::MAX),
            bytes: [0; CHECK_NAME_MAX],
        };
        name.bytes[..bytes.len()].copy_from_slice(bytes);
        Ok(name)
    }
    /// The name of a check the manifest leaves unnamed: its service's for
    /// the service's first check, `SERVICE-N` for its N-th (counting every
    /// check of the service, named or not), so a check added later renames
    /// none before it.
    pub fn default_for(service: &LogicalName, number: usize) -> Self {
        let text = if number <= 1 {
            service.as_str().to_owned()
        } else {
            format!("{service}-{number}")
        };
        // A logical name is at most 48 bytes of the same alphabet.
        Self::new(&text).unwrap_or_else(|_| Self::new("check").unwrap_or(Self::EMPTY))
    }
    const EMPTY: Self = Self {
        len: 0,
        bytes: [0; CHECK_NAME_MAX],
    };
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }
}
impl fmt::Display for CheckName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl fmt::Debug for CheckName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CheckName({:?})", self.as_str())
    }
}
impl std::str::FromStr for CheckName {
    type Err = ValueError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}
impl serde::Serialize for CheckName {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("CheckName", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for CheckName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("CheckName", deserializer)
    }
}

/// The names of checks of these services when none was given: after its
/// service (D40); see [`names`].
pub fn default_names<'a>(services: impl IntoIterator<Item = &'a LogicalName>) -> Vec<CheckName> {
    let services: Vec<&LogicalName> = services.into_iter().collect();
    names(&vec![None; services.len()], services)
}

/// The name of every check (D40): a given name as given; a check without
/// one after its service and its place among that service's checks, `app`
/// for the first check of `app`, `app-3` for the third, or the next number
/// when that name is given or was taken by an earlier check. So a manifest of 0.8.0 whose plain defaults would
/// collide still gets one name per check: unnamed checks of `app`, `app`
/// and `app-2` are `app`, `app-2` and `app-2-2`. The same declaration
/// always gets the same names. Two given names that are the same are the
/// manifest's error, not this function's.
pub fn names<'a>(
    given: &[Option<CheckName>],
    services: impl IntoIterator<Item = &'a LogicalName>,
) -> Vec<CheckName> {
    let mut taken: std::collections::BTreeSet<CheckName> =
        given.iter().flatten().copied().collect();
    let mut seen: std::collections::BTreeMap<&LogicalName, usize> =
        std::collections::BTreeMap::new();
    services
        .into_iter()
        .zip(given)
        .map(|(service, given)| {
            let place = seen.entry(service).or_default();
            *place += 1;
            if let Some(name) = given {
                return *name;
            }
            let mut number = *place;
            let mut name = CheckName::default_for(service, number);
            while taken.contains(&name) {
                number += 1;
                name = CheckName::default_for(service, number);
            }
            taken.insert(name);
            name
        })
        .collect()
}

/// Check output made safe to print and to carry (D40): terminal control
/// sequences (CSI, OSC and other escapes) and control characters other than
/// newline and tab are dropped; invalid UTF-8 was replaced when it was
/// read. A carriage return before a newline goes with it.
pub fn clean_output(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    #[allow(
        clippy::while_let_on_iterator,
        reason = "an escape consumes the characters of its sequence from the same iterator"
    )]
    while let Some(c) = chars.next() {
        match c {
            '\n' | '\t' => clean.push(c),
            '\u{1b}' => skip_escape(&mut chars),
            // C1 introducers open a sequence as their ESC forms do: CSI, then
            // DCS, SOS, OSC, PM and APC, which run to a string terminator.
            '\u{9b}' => skip_csi(&mut chars),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => skip_string(&mut chars),
            c if c.is_control() => {}
            c => clean.push(c),
        }
    }
    clean
}

fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => skip_csi(chars),
        // OSC, DCS, SOS, PM and APC run to a string terminator.
        Some(']' | 'P' | 'X' | '^' | '_') => skip_string(chars),
        // Intermediate bytes, then one final byte (ESC ( B, ESC # 8).
        Some(c) if (' '..='/').contains(&c) => {
            while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
            chars.next();
        }
        Some(_) | None => {}
    }
}

/// Parameter and intermediate bytes up to the final byte `@`–`~`; a
/// character that belongs to neither ends the sequence and is kept.
fn skip_csi(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
    chars.next_if(|c| ('@'..='~').contains(c));
}

/// Up to BEL, ESC \ or the C1 string terminator. An ESC followed by
/// anything else is part of the string, so its payload is never shown.
fn skip_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    #[allow(
        clippy::while_let_on_iterator,
        reason = "ESC \\ looks at the character after the escape"
    )]
    while let Some(c) = chars.next() {
        match c {
            '\u{7}' | '\u{9c}' => break,
            '\u{1b}' if chars.next_if_eq(&'\\').is_some() => break,
            _ => {}
        }
    }
}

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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CheckRun {
    pub name: CheckName,
    pub service: LogicalName,
    /// The command as the manifest declares it.
    pub command: Vec<String>,
    pub outcome: CheckRunOutcome,
    pub duration_ms: u64,
    /// The newest output (standard output and error as they arrived), at
    /// most [`CHECK_OUTPUT_MAX`] bytes, cleaned ([`clean_output`]); of a
    /// run that timed out, what it printed until then.
    pub output: String,
    /// Earlier output was dropped to keep [`CHECK_OUTPUT_MAX`] bytes; the
    /// operation log has all of it.
    pub output_cut: bool,
}

/// A run as written, also by 0.8.0, which named no check and kept no cut.
#[derive(serde::Deserialize)]
struct StoredRun {
    #[serde(default)]
    name: Option<CheckName>,
    service: LogicalName,
    command: Vec<String>,
    outcome: CheckRunOutcome,
    duration_ms: u64,
    output: String,
    #[serde(default)]
    output_cut: bool,
}
impl StoredRun {
    fn into_run(self, default: CheckName) -> CheckRun {
        CheckRun {
            name: self.name.unwrap_or(default),
            service: self.service,
            command: self.command,
            outcome: self.outcome,
            duration_ms: self.duration_ms,
            // 0.8.0 stored output as printed: it is cleaned when read, so
            // every reader gets the same clean text (D40).
            output: clean_output(&self.output),
            output_cut: self.output_cut,
        }
    }
}
/// The form a compact format (the wire protocol) carries: every field, in
/// the order [`CheckRun`] serializes them.
#[derive(serde::Deserialize)]
#[serde(rename = "CheckRun")]
struct WireRun {
    name: CheckName,
    service: LogicalName,
    command: Vec<String>,
    outcome: CheckRunOutcome,
    duration_ms: u64,
    output: String,
    output_cut: bool,
}
impl From<WireRun> for CheckRun {
    fn from(run: WireRun) -> Self {
        Self {
            name: run.name,
            service: run.service,
            command: run.command,
            outcome: run.outcome,
            duration_ms: run.duration_ms,
            output: run.output,
            output_cut: run.output_cut,
        }
    }
}
/// Text formats (the Store's JSON, CLI JSON) may hold a run of 0.8.0; a
/// compact one only the current form.
impl<'de> serde::Deserialize<'de> for CheckRun {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !deserializer.is_human_readable() {
            return WireRun::deserialize(deserializer).map(Self::from);
        }
        let stored = StoredRun::deserialize(deserializer)?;
        let default = CheckName::default_for(&stored.service, 1);
        Ok(stored.into_run(default))
    }
}

impl CheckRunOutcome {
    /// How a run that did not pass ended, after its name: "exited with 2",
    /// "timed out after 60s", "ended by a signal (a memory limit?)";
    /// "passed" for one that passed.
    pub fn ended(self, duration_ms: u64) -> String {
        match self {
            Self::Passed => "passed".to_owned(),
            Self::Exited { code } => format!("exited with {code}"),
            Self::Signalled => "ended by a signal (a memory limit?)".to_owned(),
            Self::TimedOut => format!("timed out after {}s", duration_ms.div_ceil(1000)),
        }
    }
}

impl CheckRun {
    pub fn passed(&self) -> bool {
        self.outcome == CheckRunOutcome::Passed
    }
    /// How it ended: "exited with 2".
    pub fn ended(&self) -> String {
        self.outcome.ended(self.duration_ms)
    }
    /// Why it did not pass, in one line: "files exited with 2"; `None`
    /// when it passed.
    pub fn reason(&self) -> Option<String> {
        (!self.passed()).then(|| format!("{} {}", self.name, self.ended()))
    }
    /// Cut to the newest [`CHECK_OUTPUT_MAX`] bytes and clean the output.
    fn kept(mut self) -> Self {
        let mut output = clean_output(&self.output);
        if output.len() > CHECK_OUTPUT_MAX {
            let mut cut = output.len() - CHECK_OUTPUT_MAX;
            while !output.is_char_boundary(cut) {
                cut += 1;
            }
            output.drain(..cut);
            self.output_cut = true;
        }
        self.output = output;
        self
    }
}

/// The declared checks in their order, as far as they ran: the first that
/// does not pass ends the Check. No runs and none declared means the
/// Release declares none.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CheckResult {
    /// The names of every check the Release declares, in order.
    declared: Vec<CheckName>,
    runs: Vec<CheckRun>,
}

/// A result as written, also by 0.8.0, whose runs had no names and which
/// listed no declared checks: those are the runs' names then.
#[derive(serde::Deserialize)]
struct StoredResult {
    #[serde(default)]
    declared: Option<Vec<CheckName>>,
    runs: Vec<StoredRun>,
}
/// The compact form of a [`CheckResult`]: every field, in order.
#[derive(serde::Deserialize)]
#[serde(rename = "CheckResult")]
struct WireResult {
    declared: Vec<CheckName>,
    runs: Vec<CheckRun>,
}
impl<'de> serde::Deserialize<'de> for CheckResult {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !deserializer.is_human_readable() {
            let wire = WireResult::deserialize(deserializer)?;
            return Ok(Self {
                declared: wire.declared,
                runs: wire.runs,
            });
        }
        let stored = StoredResult::deserialize(deserializer)?;
        // The runs are the first declared checks, so a run's default name
        // is the one its place among them gives.
        let defaults = default_names(stored.runs.iter().map(|run| &run.service));
        let runs: Vec<CheckRun> = stored
            .runs
            .into_iter()
            .zip(defaults)
            .map(|(run, default)| run.into_run(default))
            .collect();
        let declared = stored
            .declared
            .unwrap_or_else(|| runs.iter().map(|run| run.name).collect());
        Ok(Self { declared, runs })
    }
}

impl CheckResult {
    /// Runs as the backend reports them, of the checks `declared` names;
    /// each output is cleaned and cut to its newest [`CHECK_OUTPUT_MAX`]
    /// bytes.
    pub fn new(declared: Vec<CheckName>, runs: Vec<CheckRun>) -> Self {
        Self {
            declared,
            runs: runs.into_iter().map(CheckRun::kept).collect(),
        }
    }
    /// A run as the record keeps it ([`CheckResult::new`]).
    pub fn kept_run(run: CheckRun) -> CheckRun {
        run.kept()
    }
    pub fn declared(&self) -> &[CheckName] {
        &self.declared
    }
    pub fn runs(&self) -> &[CheckRun] {
        &self.runs
    }
    pub fn passed(&self) -> bool {
        self.runs.iter().all(CheckRun::passed)
    }
    /// The run that ended the Check without passing.
    pub fn failed(&self) -> Option<&CheckRun> {
        self.runs.iter().find(|run| !run.passed())
    }
    /// Why the Check did not pass; `None` when it passed.
    pub fn reason(&self) -> Option<Reason> {
        self.failed()
            .and_then(CheckRun::reason)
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

    fn name(text: &str) -> CheckName {
        CheckName::new(text).unwrap()
    }

    fn run(outcome: CheckRunOutcome, output: String) -> CheckRun {
        CheckRun {
            name: name("api"),
            service: LogicalName::new("api").unwrap(),
            command: vec!["check".into()],
            outcome,
            duration_ms: 1,
            output,
            output_cut: false,
        }
    }

    #[test]
    fn a_result_keeps_the_newest_output_and_names_the_failure() {
        let long = format!("{}é the end", "x".repeat(CHECK_OUTPUT_MAX));
        let result = CheckResult::new(
            vec![name("api"), name("api")],
            vec![
                run(CheckRunOutcome::Passed, String::new()),
                run(CheckRunOutcome::Exited { code: 3 }, long),
            ],
        );
        let output = &result.runs()[1].output;
        assert!(output.len() <= CHECK_OUTPUT_MAX && output.ends_with("é the end"));
        assert!(result.runs()[1].output_cut && !result.runs()[0].output_cut);
        assert!(!result.passed());
        assert_eq!(result.reason().unwrap().as_str(), "api exited with 3");
        assert!(
            CheckResult::new(Vec::new(), Vec::new()).passed(),
            "no checks pass"
        );
    }

    #[test]
    fn a_check_ends_in_words() {
        assert_eq!(
            CheckRunOutcome::TimedOut.ended(60_000),
            "timed out after 60s"
        );
        assert_eq!(
            CheckRunOutcome::Signalled.ended(1),
            "ended by a signal (a memory limit?)"
        );
        assert_eq!(
            CheckRunOutcome::Exited { code: 2 }.ended(1),
            "exited with 2"
        );
    }

    #[test]
    fn check_names_follow_their_grammar_and_default_to_the_service() {
        for valid in ["a", "token", "2fa", "bot-token", &"a".repeat(64)] {
            assert!(CheckName::new(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "-x", "Token", "a_b", "a b", "ä", &"a".repeat(65)] {
            assert!(CheckName::new(invalid).is_err(), "{invalid}");
        }
        let app = LogicalName::new("app").unwrap();
        let db = LogicalName::new("db").unwrap();
        let names: Vec<String> = default_names([&app, &db, &app, &app])
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(names, ["app", "db", "app-2", "app-3"]);
        let longest = LogicalName::new(format!("a{}", "b".repeat(47))).unwrap();
        assert_eq!(CheckName::default_for(&longest, 999).as_str().len(), 52);
        assert_eq!(serde_json::to_string(&name("files")).unwrap(), "\"files\"");
        assert!(serde_json::from_str::<CheckName>("\"Files\"").is_err());
    }

    #[test]
    fn output_loses_terminal_controls_and_keeps_its_text() {
        let raw = "\u{1b}[31mred\u{1b}[0m \u{1b}]0;title\u{7}tab\there\r\n\
                   \u{1b}[2J\u{1b}[1;1Hmoved\u{1b}(B \u{9b}2Kc1 \u{8}bell\u{7}\n";
        assert_eq!(clean_output(raw), "red tab\there\nmoved c1 bell\n");
        assert_eq!(clean_output("plain\nlines\n"), "plain\nlines\n");
        // C1 string introducers hide their payload as their ESC forms do.
        for introducer in ['\u{90}', '\u{98}', '\u{9d}', '\u{9e}', '\u{9f}'] {
            let text = format!("{introducer}payload\u{9c}error");
            assert_eq!(clean_output(&text), "error", "{introducer:?}");
        }
        // Only ESC \\ ends a string; another ESC is part of it.
        assert_eq!(
            clean_output("\u{1b}Xhidden\u{1b}!more\u{1b}\\visible"),
            "visible"
        );
        // A CSI cut short by a newline keeps the newline.
        assert_eq!(clean_output("a\u{1b}[1\nb"), "a\nb");
        let kept = CheckResult::new(Vec::new(), vec![run(CheckRunOutcome::Passed, raw.into())]);
        assert_eq!(kept.runs()[0].output, "red tab\there\nmoved c1 bell\n");
    }

    /// A 0.8.0 result has no names and no declared checks: the runs are
    /// named by their services, in the order they ran.
    #[test]
    fn a_result_of_080_reads_with_default_names() {
        let stored = r#"{"runs":[
            {"service":"app","command":["a"],"outcome":"Passed","duration_ms":5,"output":""},
            {"service":"app","command":["b"],"outcome":{"Exited":{"code":1}},"duration_ms":5,"output":"\u001b[31mno\u001b[0m\n"}
        ]}"#;
        let result: CheckResult = serde_json::from_str(stored).unwrap();
        let names: Vec<&str> = result.runs().iter().map(|run| run.name.as_str()).collect();
        assert_eq!(names, ["app", "app-2"]);
        assert_eq!(result.declared(), [name("app"), name("app-2")]);
        assert_eq!(result.reason().unwrap().as_str(), "app-2 exited with 1");
        assert_eq!(result.runs()[1].output, "no\n", "cleaned when read");
        let again: CheckResult =
            serde_json::from_str(&serde_json::to_string(&result).unwrap()).unwrap();
        assert_eq!(again, result);
        let wire: CheckResult =
            postcard::from_bytes(&postcard::to_stdvec(&result).unwrap()).unwrap();
        assert_eq!(wire, result, "the compact form carries every field");
    }
}
