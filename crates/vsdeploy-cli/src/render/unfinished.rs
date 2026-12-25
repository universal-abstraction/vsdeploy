//! What a command leaves that ended before its work did: the connection was
//! lost, or Ctrl-C came (D56). It says what is known of the operation at the
//! server, whether a chain's Promote was started, and the commands that find
//! out and go on.
use super::advice::scope;
use vsdeploy_domain::operation::{OperationKind, OperationState};
use vsdeploy_protocol::{OperationDetail, OperationView, PlanView};
use vsdeploy_workspace::{
    deploy::Chain,
    error::Sent,
    operations::{OperationAnswer, command_name},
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
    /// The server has the operation, and it goes on there.
    pub(super) fn accepted(self, view: &OperationView) -> Vec<Line> {
        let mut lines = Vec::new();
        if self.deploys() {
            lines.push(("left", promote_of_a_running(view.kind)));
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
                format!("`{}`", promote(plan, &on, self.copied()))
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

    /// What the finished steps of a chain leave when nothing else was sent.
    pub(super) fn left(self) -> Vec<Line> {
        if !self.deploys() {
            return Vec::new();
        }
        let copied = self.copied();
        let left = match self.plan() {
            Some((plan, on)) if self.checked() => not_promoted(plan, &on, copied),
            Some((plan, on)) if copied => format!(
                "{NOT_RUN}; Revision {}, the copy, is now the newest Revision and its Plan is \
                 prepared but not checked: `{}` goes on",
                plan.revision_number,
                deploy_the_copy(&on, plan)
            ),
            Some((plan, _)) => format!(
                "{NOT_RUN}; the Plan of Revision {} is prepared but not checked: run this \
                 command again",
                plan.revision_number
            ),
            None if copied => format!(
                "{NOT_RUN}; the copy is now the newest Revision: {}",
                self.to_the_copy()
            ),
            None => return Vec::new(),
        };
        vec![("left", left)]
    }

    /// Whether the command would have ended with a Promote.
    fn deploys(self) -> bool {
        matches!(self.chain, Some(Chain::Deploy | Chain::Rollback))
    }

    /// How a chain goes on once its operation of this kind succeeded.
    fn next(self, kind: OperationKind) -> Option<String> {
        if !self.deploys() {
            return None;
        }
        Some(match (kind, self.plan()) {
            (OperationKind::Promote, _) => return None,
            (OperationKind::Check, Some((plan, on))) => format!(
                "once it passed, `{}` runs it",
                promote(plan, &on, self.copied())
            ),
            _ if self.chain == Some(Chain::Rollback) => self.to_the_copy(),
            _ => "this command again".to_owned(),
        })
    }

    /// How a rollback goes on that made its copy: running it again would
    /// make another one.
    fn to_the_copy(self) -> String {
        let name = self
            .steps
            .iter()
            .find_map(|step| step.operation.installation_name.as_ref())
            .map_or_else(|| "INSTALLATION".to_owned(), ToString::to_string);
        format!(
            "`vsd deploy -t {} -i {name} --allow-downgrade` deploys the copy; add the --restart \
             options of this command",
            self.target
        )
    }

    /// The Plan the chain prepared, and where.
    fn plan(&self) -> Option<(&PlanView, InstallationOn)> {
        self.steps.iter().find_map(|step| {
            let view = &step.operation;
            let Some(OperationDetail::Prepared(plan)) = view.detail.as_deref() else {
                return None;
            };
            let on = InstallationOn {
                target: self.target.clone(),
                name: view.installation_name.clone()?,
            };
            Some((plan, on))
        })
    }

    /// Whether the Check of the chain succeeded; the step the chain ended at
    /// is among its steps.
    fn checked(self) -> bool {
        self.steps.iter().any(|step| {
            step.operation.kind == OperationKind::Check
                && matches!(step.operation.state, OperationState::Succeeded { .. })
        })
    }

    /// Whether the chain made the Revision it deploys, as a rollback does.
    fn copied(self) -> bool {
        self.steps
            .iter()
            .any(|step| step.operation.kind == OperationKind::RevisionCopy)
    }
}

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
/// have: with the services it may restart and, after a rollback, back to an
/// older Release.
fn promote(plan: &PlanView, on: &InstallationOn, copied: bool) -> String {
    let downgrade = if copied { " --allow-downgrade" } else { "" };
    format!("vsd promote {}{downgrade}{}", scope(on), restarts(plan))
}

fn deploy_the_copy(on: &InstallationOn, plan: &PlanView) -> String {
    format!(
        "vsd deploy {} --allow-downgrade{}",
        scope(on),
        restarts(plan)
    )
}

fn restarts(plan: &PlanView) -> String {
    plan.restart.iter().fold(String::new(), |words, service| {
        format!("{words} --restart {service}")
    })
}

/// What a chain leaves that ends before its Promote, once its Check passed.
/// What runs is as it was, but the steps before are done: a Plan is prepared
/// and checked, and a rollback has made its copy (`copied`) the newest
/// Revision, which a plain `vsd deploy` would take. The prepared Revision
/// cannot be removed, so the copy goes only once a Prepare of another
/// Revision replaced its Plan.
pub(crate) fn not_promoted(plan: &PlanView, on: &InstallationOn, copied: bool) -> String {
    let number = plan.revision_number;
    let promote = promote(plan, on, copied);
    if copied {
        let on = scope(on);
        format!(
            "{NOT_RUN}; Revision {number}, the copy, is now the newest Revision and its Plan stays \
             prepared and checked: `{promote}` runs it. To drop the copy instead, prepare \
             another Revision (`vsd prepare {on} --revision N`), then `vsd revision rm {} {on}`",
            number.get()
        )
    } else {
        format!(
            "{NOT_RUN}; the Plan of Revision {number} stays prepared and checked: `{promote}` \
             runs it"
        )
    }
}

#[cfg(test)]
#[path = "unfinished_tests.rs"]
mod tests;
