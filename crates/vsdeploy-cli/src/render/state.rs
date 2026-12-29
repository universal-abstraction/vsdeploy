//! How an Installation is, in a word and what the word leaves open
//! (docs/contracts/cli-output.md, "Status"): what the backend observed, next
//! to what was asked for and how the last deploy ended. The page of one
//! Installation, the tree and the lists say it the same way.
use super::paint;
use std::collections::BTreeMap;
use vsdeploy_domain::{
    LogicalName,
    installation::{Attention, RunIntent},
    status::{Health, RunState},
    symptom::listed,
};
use vsdeploy_protocol::{Condition, InstallationSummary, RuntimeView, ServiceView};

/// The word for an application that does not come up.
pub(crate) const NOT_READY: &str = "not ready";

/// How much a person should mind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mood {
    Fine,
    Warning,
    Failure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    /// "running", "not ready", "degraded 2/3"
    pub(crate) word: String,
    /// "api keeps failing"
    pub(crate) detail: Option<String>,
    pub(crate) mood: Mood,
    /// It should run and does not, and nothing tries: `vsd start` is the way.
    pub(crate) to_start: bool,
    /// The last deploy put a version there that did not become ready.
    pub(crate) not_ready: bool,
}
impl State {
    fn new(word: impl Into<String>, detail: Option<String>, mood: Mood) -> Self {
        Self {
            word: word.into(),
            detail,
            mood,
            to_start: false,
            not_ready: false,
        }
    }

    /// Nothing runs, and nothing should: only a deploy that did not end well
    /// is worth a look.
    fn idle(word: &str, unfinished: Option<String>) -> Self {
        let mood = if unfinished.is_some() {
            Mood::Warning
        } else {
            Mood::Fine
        };
        Self::new(word, unfinished, mood)
    }

    pub(crate) fn of(summary: &InstallationSummary, runtime: &RuntimeView) -> Self {
        let failed_deploy = summary.attention.as_ref().is_some_and(Attention::not_ready);
        let wanted = summary.run_intent == RunIntent::Started;
        let condition = runtime.condition();
        let wrong = wrong(runtime, wanted);
        match condition {
            Condition::NotDeployed => Self::idle("not deployed", unfinished(summary)),
            Condition::Unknown => {
                let reason = if let RuntimeView::Unavailable { reason } = runtime {
                    Some(reason.to_string())
                } else {
                    None
                };
                Self::new("unknown", reason, Mood::Warning)
            }
            Condition::Running { unhealthy, .. } => {
                let unfinished = unfinished(summary);
                let (word, mood) = if unhealthy > 0 && failed_deploy {
                    (NOT_READY.to_owned(), Mood::Failure)
                } else if unhealthy > 0 || unfinished.is_some() {
                    (condition.to_string(), Mood::Warning)
                } else {
                    (condition.to_string(), Mood::Fine)
                };
                Self {
                    not_ready: failed_deploy,
                    ..Self::new(word, wrong.or(unfinished), mood)
                }
            }
            Condition::Starting if wrong.is_none() && !failed_deploy => {
                Self::new("starting", None, Mood::Warning)
            }
            Condition::Stopped if !wanted => Self::idle("stopped", unfinished(summary)),
            Condition::Starting
            | Condition::Degraded { .. }
            | Condition::Stopped
            | Condition::Failed => {
                let not_ready = failed_deploy || condition == Condition::Starting;
                let word = if not_ready {
                    NOT_READY.to_owned()
                } else {
                    condition.to_string()
                };
                // Every service is stopped: their names add nothing.
                let detail = if condition == Condition::Stopped {
                    Some("should run".to_owned())
                } else {
                    wrong.or_else(|| undecided(runtime))
                };
                let mood = if wanted { Mood::Failure } else { Mood::Warning };
                Self {
                    to_start: wanted && !failed_deploy && condition != Condition::Starting,
                    not_ready: failed_deploy,
                    ..Self::new(word, detail, mood)
                }
            }
        }
    }

    /// The word alone, painted.
    pub(crate) fn painted(&self, color: bool) -> String {
        self.paint(&self.word, color)
    }

    pub(crate) fn paint(&self, text: &str, color: bool) -> String {
        match self.mood {
            Mood::Fine => text.to_owned(),
            Mood::Warning => paint::warning(text, color),
            Mood::Failure => paint::failure(text, color),
        }
    }

    /// "not ready: api keeps failing"
    pub(crate) fn line(&self, color: bool) -> String {
        let word = self.painted(color);
        match &self.detail {
            Some(detail) => format!("{word}: {detail}"),
            None => word,
        }
    }
}

/// What a deploy that runs or did not end well left to know.
fn unfinished(summary: &InstallationSummary) -> Option<String> {
    let attention = summary.attention.as_ref()?;
    Some(if attention.not_ready() {
        "its last deploy failed".to_owned()
    } else {
        attention.reason().to_string()
    })
}

/// Whether the backend starts a service again and again.
pub(super) fn keeps_failing(service: &ServiceView) -> bool {
    let facts = &service.facts;
    let restarted = facts.restarts.is_some_and(|count| count > 0);
    service.state == RunState::Starting && (restarted || facts.last_exit.is_some())
}

/// Which services, and the words for one and for several of them.
type Kind<'a> = (&'a dyn Fn(&ServiceView) -> bool, &'a str, &'a str);

/// The services of which nothing is known to be wrong and that do not run:
/// "api is starting, the state of db is unknown".
fn undecided(runtime: &RuntimeView) -> Option<String> {
    let RuntimeView::Observed { services, .. } = runtime else {
        return None;
    };
    let starting = named(services, |it| it.state == RunState::Starting);
    let unknown = named(services, |it| it.state == RunState::Unknown);
    let mut parts = Vec::new();
    if !starting.is_empty() {
        let verb = if starting.len() == 1 { "is" } else { "are" };
        parts.push(format!("{} {verb} starting", listed(&starting)));
    }
    if !unknown.is_empty() {
        parts.push(format!("the state of {} is unknown", listed(&unknown)));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The services that are not as they should be, by what is wrong with them:
/// "api keeps failing, worker stopped but should run".
fn wrong(runtime: &RuntimeView, wanted: bool) -> Option<String> {
    let RuntimeView::Observed { services, .. } = runtime else {
        return None;
    };
    let kinds: [Kind<'_>; 4] = [
        (&keeps_failing, "keeps failing", "keep failing"),
        (&|it| it.state == RunState::Failed, "failed", "failed"),
        (
            &|it| wanted && matches!(it.state, RunState::Stopped | RunState::Absent),
            "is stopped but should run",
            "are stopped but should run",
        ),
        (
            &|it| it.state == RunState::Running && it.facts.health == Some(Health::Unhealthy),
            "fails its health check",
            "fail their health checks",
        ),
    ];
    let parts: Vec<String> = kinds
        .into_iter()
        .filter_map(|(is, one, many)| {
            let names = named(services, is);
            let verb = if names.len() == 1 { one } else { many };
            (!names.is_empty()).then(|| format!("{} {verb}", listed(&names)))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn named(
    services: &BTreeMap<LogicalName, ServiceView>,
    is: impl Fn(&ServiceView) -> bool,
) -> Vec<&str> {
    services
        .iter()
        .filter(|(_, service)| is(service))
        .map(|(name, _)| name.as_str())
        .collect()
}
