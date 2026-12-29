//! What a deploy does to each service, and why (D37). How a service differs
//! from what runs is the same for every strategy ([`Difference`], D15); what
//! is done about it is the strategy's ([`Action`], [`Cause`],
//! [`crate::plan::Strategy`]). The effects are computed once, when a Plan is
//! made, and recorded with the Plan and with the result of its Promote, so
//! an answer never changes when the Plan it was compared with is removed.
use crate::value::LogicalName;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a service of a Plan differs from the Plan it is prepared against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Difference {
    /// Not in the running Plan, or nothing runs.
    New,
    /// In the running Plan only.
    Dropped,
    /// Its service definition digest changed in the parts marked (D15).
    Changed {
        image: bool,
        configuration: bool,
        definition: bool,
    },
    /// The same image, configuration and definition (D22).
    Unchanged,
}

/// What happens to a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// It starts: nothing of it ran.
    Start,
    /// It stops and does not start again.
    Stop,
    /// It stops, then starts in its new form.
    Replace,
    /// It stops, then starts again as it was.
    Restart,
    /// It keeps running, untouched.
    Keep,
}
impl Action {
    /// Whether the running service stops.
    pub fn stops(self) -> bool {
        match self {
            Self::Stop | Self::Replace | Self::Restart => true,
            Self::Start | Self::Keep => false,
        }
    }
    /// The action as a refusal words it: "would replace db".
    pub(crate) fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Replace => "replace",
            Self::Restart => "restart",
            Self::Keep => "keep",
        }
    }
}

/// Why it happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cause {
    /// How the service differs from what runs.
    Difference(Difference),
    /// A service it waits for (`depends_on`) starts, stops or is replaced
    /// (D23); the service itself is unchanged.
    Dependency,
    /// The command asks it of every service: `start`, `restart`, `stop`.
    Requested,
}

/// What a deploy or a control command does to one service, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceEffect {
    pub action: Action,
    pub cause: Cause,
}
impl ServiceEffect {
    /// What a command does to every service because it was asked to.
    pub fn requested(action: Action) -> Self {
        Self {
            action,
            cause: Cause::Requested,
        }
    }
}

/// Why a service changes, as a refusal words it: "its image and configuration
/// changed".
impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Difference(Difference::New) => "it is new",
            Self::Difference(Difference::Dropped) => "the new Release does not have it",
            Self::Difference(Difference::Changed {
                image,
                configuration,
                definition,
            }) => {
                let parts: Vec<&str> = [
                    ("image", *image),
                    ("configuration", *configuration),
                    ("definition", *definition),
                ]
                .into_iter()
                .filter_map(|(part, changed)| changed.then_some(part))
                .collect();
                return write!(f, "its {} changed", crate::symptom::listed(&parts));
            }
            Self::Difference(Difference::Unchanged) => "it is unchanged",
            Self::Dependency => "a service it depends on changes",
            Self::Requested => "the command asks for it",
        })
    }
}

/// The effect on each service by its name: the services of the new Plan and
/// the ones only the running Plan has.
pub type Effects = BTreeMap<LogicalName, ServiceEffect>;
