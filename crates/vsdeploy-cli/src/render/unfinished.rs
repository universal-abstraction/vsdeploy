//! What a command leaves that ended before its work did: the connection was
//! lost, or Ctrl-C came (D56). It says what is known of the operation at the
//! server, whether a chain's Promote was started, and the commands that find
//! out and go on.
use super::advice::scope;
use std::collections::BTreeSet;
use vsdeploy_domain::{
    LogicalName,
    operation::{OperationKind, OperationState},
};
use vsdeploy_protocol::{OperationDetail, OperationView, PlanView};
use vsdeploy_workspace::{
    deploy::Chain,
    error::Sent,
    operations::{OperationAnswer, command_name, negative_check},
    target::{InstallationOn, Target},
};

type Line = (&'static str, String);

/// The command that ended early.
#[derive(Clone, Copy)]
pub(super) struct Unfinished<'a> {
    pub(super) target: &'a Target,
    pub(super) chain: Option<Chain>,
    pub(super) steps: &'a [OperationAnswer],
}

impl Unfinished<'_> {
    /// The server has the operation, and it goes on there, unless the wait
    /// ended with an `answer` of the server: that is what it could not say.
    pub(super) fn accepted(self, view: &OperationView, answer: bool) -> Vec<Line> {
        let mut lines = Vec::new();
        if self.deploys() {
            let left = if answer {
                promote_of_an_untold(view.kind)
            } else {
                promote_of_a_running(view.kind)
            };
            lines.push(("left", left));
        }
        lines.push(("try", follow(view.operation)));
        lines.extend(self.next(view.kind).map(|next| ("then", next)));
        lines
    }

    /// Nobody answered whether the server has the operation.
    pub(super) fn unknown(self, sent: &Sent) -> Vec<Line> {
        let mut lines = Vec::new();
        if self.deploys() {
            lines.push(("left", promote_of_an_unknown(sent.kind)));
        }
        lines.push(("try", follow(sent.id)));
        lines.extend(self.next(sent.kind).map(|next| ("then", next)));
        let again = match (sent.kind, self.plan()) {
            (OperationKind::Promote, Some((plan, on))) => {
                format!("`{}`", promote(plan, &on, self.made()))
            }
            (OperationKind::RevisionRemove, Some((_, on))) if self.deploys() => {
                format!("`{}`", drops(&on))
            }
            _ => "run this command again".to_owned(),
        };
        lines.push((
            "or",
            format!("if the server still has no such operation after a minute, it never started: {again}"),
        ));
        lines
    }

    /// The server does not have the operation.
    pub(super) fn not_sent(self) -> Vec<Line> {
        let left = self.left();
        if left.is_empty() {
            return vec![("try", "this command again".to_owned())];
        }
        left
    }

    /// The server refused or ended a step before anything stopped: the version
    /// waits as the prepared one, and goes on from there without another
    /// build.
    pub(super) fn waits(self) -> Vec<Line> {
        let Some((plan, on)) = self.plan().filter(|_| self.deploys()) else {
            return Vec::new();
        };
        let promote = promote(plan, &on, self.made());
        let go_on = if self.checked() {
            format!("{promote}, once the cause is gone")
        } else {
            format!(
                "vsd check {} --plan {}, once the cause is gone, then {promote}",
                scope(&on),
                plan.plan
            )
        };
        let left = format!(
            "Revision {} stays prepared, and nothing runs differently; the next deploy replaces it",
            plan.revision_number
        );
        let mut lines = vec![("left", left), ("go on", go_on)];
        // The installed version prepared again is nothing to drop.
        let replaces = plan.replaces.as_ref();
        if replaces.is_none_or(|old| old.revision_number != plan.revision_number) {
            lines.push(("drop it", drops(&on)));
        }
        lines
    }

    /// What the finished steps of a chain leave when nothing else was sent.
    pub(super) fn left(self) -> Vec<Line> {
        if !self.deploys() {
            return Vec::new();
        }
        let made = self.made();
        let left = match self.plan() {
            Some((plan, on)) if self.checked() => match made {
                Some(made) => made_not_promoted(plan, &on, made),
                None => not_promoted(plan, &on),
            },
            Some((plan, on)) if made.is_some() => format!(
                "{NOT_RUN}; Revision {}, which this command made, is prepared but not checked: `vsd deploy --revision {} {}{}{}` goes on",
                plan.revision_number,
                plan.revision_number.get(),
                scope(&on),
                downgrade(made),
                restarts(&plan.restart)
            ),
            Some((plan, _)) => format!(
                "{NOT_RUN}; the Plan of Revision {} is prepared but not checked: run this \
                 command again",
                plan.revision_number
            ),
            None => match made {
                Some(made) => format!(
                    "{NOT_RUN}; the Revision this command made is now the newest: {}",
                    self.to_the_made(made)
                ),
                None => return Vec::new(),
            },
        };
        vec![("left", left)]
    }

    /// Whether the command would have ended with a Promote.
    fn deploys(self) -> bool {
        matches!(
            self.chain,
            Some(Chain::Deploy | Chain::Rollback | Chain::Configure | Chain::Apply)
        )
    }

    /// How a chain goes on once its operation of this kind succeeded.
    fn next(self, kind: OperationKind) -> Option<String> {
        if !self.deploys() {
            return None;
        }
        Some(match (kind, self.plan()) {
            // Nothing follows a Promote, or the removal of a Revision that
            // was not agreed to.
            (OperationKind::Promote | OperationKind::RevisionRemove, _) => return None,
            (OperationKind::Check, Some((plan, on))) => {
                let promote = promote(plan, &on, self.made());
                let drops = self.made().map_or_else(String::new, |_| {
                    format!("; `{}` drops the Revision", drops(&on))
                });
                format!("once it passed, `{promote}` runs it{drops}")
            }
            (OperationKind::RevisionCopy, _) => self.to_the_made(Made::Copy),
            (OperationKind::InstallationConfigure | OperationKind::RevisionCreate, _) => {
                self.to_the_made(Made::Next)
            }
            _ if let Some(made) = self.made() => self.to_the_made(made),
            _ => "this command again".to_owned(),
        })
    }

    /// How a chain goes on that made its Revision: running it again would
    /// make another one.
    fn to_the_made(self, made: Made) -> String {
        let on = self
            .steps
            .iter()
            .find_map(|step| InstallationOn::of(&step.operation, self.target))
            .map_or_else(
                || format!("-t {} -i INSTALLATION", self.target),
                |on| scope(&on),
            );
        let number = self
            .steps
            .iter()
            .find_map(|step| match step.operation.detail.as_deref() {
                Some(OperationDetail::RevisionCreated(entry)) => Some(entry.revision.number),
                _ => None,
            })
            .map_or_else(|| "NUMBER".to_owned(), |number| number.get().to_string());
        format!(
            "`vsd deploy --revision {number} {on}{}` deploys it, with the --restart options of this command; \
             `vsd revision rm {number} {on}` drops it",
            downgrade(Some(made))
        )
    }

    /// The Plan the chain prepared, and where.
    fn plan(&self) -> Option<(&PlanView, InstallationOn)> {
        self.steps.iter().find_map(|step| {
            let view = &step.operation;
            let Some(OperationDetail::Prepared(plan)) = view.detail.as_deref() else {
                return None;
            };
            Some((&**plan, InstallationOn::of(view, self.target)?))
        })
    }

    /// Whether the Check of the chain succeeded; the step the chain ended at
    /// is among its steps.
    fn checked(self) -> bool {
        self.steps.iter().any(|step| {
            step.operation.kind == OperationKind::Check
                && matches!(step.operation.state, OperationState::Succeeded { .. })
                && !negative_check(&step.operation.state)
        })
    }

    /// The Revision the chain made to deploy it, if it made one.
    fn made(self) -> Option<Made> {
        self.steps.iter().find_map(|step| {
            let view = &step.operation;
            let created = matches!(
                view.detail.as_deref(),
                Some(OperationDetail::RevisionCreated(_))
            );
            if view.kind == OperationKind::RevisionCopy {
                Some(Made::Copy)
            } else if created
                && matches!(
                    view.kind,
                    OperationKind::InstallationConfigure | OperationKind::RevisionCreate
                )
            {
                Some(Made::Next)
            } else {
                None
            }
        })
    }
}

/// A Revision a chain made before it deploys it.
#[derive(Clone, Copy)]
enum Made {
    /// `rollback`: a copy of an earlier one.
    Copy,
    /// Another Release, other files or other settings.
    Next,
}

fn downgrade(made: Option<Made>) -> &'static str {
    match made {
        Some(Made::Copy) => " --allow-downgrade",
        Some(Made::Next) | None => "",
    }
}

/// What a chain leaves that made its Revision and got no agreement to it.
pub(crate) const REMOVED: &str =
    "nothing runs differently, and the Revision this command made is removed again";

const NOT_RUN: &str = "the Promote was not run and nothing runs differently";

fn promote_of_a_running(kind: OperationKind) -> String {
    if kind == OperationKind::Promote {
        return "the Promote was started and goes on at the server".to_owned();
    }
    format!(
        "the {} goes on at the server; the Promote was not started and nothing runs differently",
        command_name(kind)
    )
}

fn promote_of_an_untold(kind: OperationKind) -> String {
    if kind == OperationKind::Promote {
        return "the Promote was started, and the server cannot say whether it goes on".to_owned();
    }
    format!(
        "the server cannot say whether the {} goes on; the Promote was not started and nothing \
         runs differently",
        command_name(kind)
    )
}

fn promote_of_an_unknown(kind: OperationKind) -> String {
    if kind == OperationKind::Promote {
        return "the Promote may have been started; if it was, it goes on at the server".to_owned();
    }
    format!(
        "the {} may go on at the server; the Promote was not started and nothing runs differently",
        command_name(kind)
    )
}

fn follow(operation: impl std::fmt::Display) -> String {
    format!("vsd operation show {operation} --wait")
}

/// The command that runs a prepared and checked Plan as the chain would
/// have: this one, whatever somebody else prepared since, with the services it may restart and, after a rollback, back to an
/// older Release.
fn promote(plan: &PlanView, on: &InstallationOn, made: Option<Made>) -> String {
    format!(
        "vsd promote {} --plan {}{}{}",
        scope(on),
        plan.plan,
        downgrade(made),
        restarts(&plan.restart)
    )
}

pub(super) fn restarts(services: &BTreeSet<LogicalName>) -> String {
    services.iter().fold(String::new(), |words, service| {
        format!("{words} --restart {service}")
    })
}

/// What a chain leaves that ends before its Promote, once its Check passed.
/// What runs is as it was, but a Plan is prepared and checked.
pub(crate) fn not_promoted(plan: &PlanView, on: &InstallationOn) -> String {
    format!(
        "{NOT_RUN}; the Plan of Revision {} stays prepared and checked: `{}` runs it",
        plan.revision_number,
        promote(plan, on, None)
    )
}

/// [`not_promoted`] of a chain that made its Revision.
fn made_not_promoted(plan: &PlanView, on: &InstallationOn, made: Made) -> String {
    let number = plan.revision_number;
    let promote = promote(plan, on, Some(made));
    let drops = drops(on);
    format!(
        "{NOT_RUN}; Revision {number}, which this command made, stays prepared and checked: \
         `{promote}` runs it, `{drops}` drops it"
    )
}

/// The command that removes the prepared version.
pub(crate) fn drops(on: &InstallationOn) -> String {
    format!("vsd prepare --drop {}", scope(on))
}

#[cfg(test)]
#[path = "unfinished_tests.rs"]
mod tests;
