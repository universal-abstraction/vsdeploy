//! What to run after an error: the one place that turns what an error knows
//! into commands. They are written out in full, with `-t` and `-i`: a bare
//! command would take its Target and Installation from the context or the
//! environment, which may name others.
use crate::error::CliError;
use vsdeploy_domain::operation::OperationKind;
use vsdeploy_protocol::{ErrorCode, OperationDetail, PlanView};
use vsdeploy_workspace::{
    WorkspaceError,
    operations::OperationAnswer,
    remote::RemoteError,
    target::{InstallationOn, Target},
    workdir::copy::CopyError,
};

/// "-t box/main -i web".
pub(crate) fn scope(on: &InstallationOn) -> String {
    format!("-t {} -i {}", on.target, on.name)
}

/// The `try` and `or` lines of an error, and what an interrupted chain
/// leaves.
pub(super) fn of(error: &CliError) -> Vec<(&'static str, String)> {
    if let CliError::Project(vsdeploy_project::ProjectError::Configuration(_)) = error {
        let remedy = "complete deploy/project.toml, then vsd project check";
        return vec![("try", remedy.to_owned())];
    }
    error
        .cause()
        .map_or_else(Vec::new, |(cause, steps)| after(cause, steps))
}

fn after(cause: &WorkspaceError, steps: &[OperationAnswer]) -> Vec<(&'static str, String)> {
    let follow = |operation: &dyn std::fmt::Display| {
        vec![("try", format!("vsd operation show {operation} --wait"))]
    };
    match cause {
        WorkspaceError::Server { code, .. } | WorkspaceError::NotAccepted { code, .. } => {
            refused(*code)
        }
        WorkspaceError::Remote(RemoteError::UnknownStore(_)) => vec![(
            "try",
            "vsd store show -t REMOTE/STORE for a Store that exists, vsd store init REMOTE/STORE for a new one".to_owned(),
        )],
        WorkspaceError::UnpushedChanges { copy, .. } => vec![
            ("try", format!("vsd config push {}", scope(copy))),
            (
                "or",
                "--allow-unpushed, which takes the newest Revision without them".to_owned(),
            ),
        ],
        WorkspaceError::CopyAwaits { operation, .. } => vec![(
            "try",
            format!(
                "vsd operation show {} --wait, then this command again",
                operation.operation
            ),
        )],
        WorkspaceError::CopyBehind { operation, .. } => {
            vec![("try", format!("vsd operation show {operation}"))]
        }
        WorkspaceError::Copy(copy) => about_copy(copy),
        WorkspaceError::WaitLost { operation, .. } => follow(&operation.operation),
        WorkspaceError::SubmissionUnknown { id, .. }
        | WorkspaceError::SubmissionInterrupted { id }
        | WorkspaceError::Detached { id, .. } => follow(id),
        WorkspaceError::Interrupted { target } => left(target, steps),
        // What failed says it all, or `operation_facts` does.
        WorkspaceError::Home(_)
        | WorkspaceError::Target(_)
        | WorkspaceError::RemoteName(_)
        | WorkspaceError::Profile(_)
        | WorkspaceError::Remote(_)
        | WorkspaceError::UserConfig(_)
        | WorkspaceError::Private(_)
        | WorkspaceError::Context(_)
        | WorkspaceError::Ticket { .. }
        | WorkspaceError::TicketElsewhere { .. }
        | WorkspaceError::AmbiguousTicket { .. }
        | WorkspaceError::Io(_)
        | WorkspaceError::LocalIo { .. }
        | WorkspaceError::ServerBinary(_)
        | WorkspaceError::InvalidId(_)
        | WorkspaceError::InvalidValue(_)
        | WorkspaceError::Input(_)
        | WorkspaceError::Transport(_)
        | WorkspaceError::OperationFailed { .. }
        | WorkspaceError::UploadInterrupted
        | WorkspaceError::ChainStopped { .. }
        | WorkspaceError::ForeignSubmission { .. }
        | WorkspaceError::NotConfirmed(_) => Vec::new(),
    }
}

fn refused(code: ErrorCode) -> Vec<(&'static str, String)> {
    let remedy = match code {
        ErrorCode::VersionMismatch => {
            "vsd version, then upgrade the older side: vsd on this machine, or vsd server upgrade REMOTE"
        }
        ErrorCode::Busy => "vsd operation list, then wait or cancel it",
        ErrorCode::StoreMismatch
        | ErrorCode::InvalidRequest
        | ErrorCode::NotFound
        | ErrorCode::AmbiguousPrefix
        | ErrorCode::ProjectMismatch
        | ErrorCode::Refused
        | ErrorCode::RequestMismatch
        | ErrorCode::AccessDenied
        | ErrorCode::Internal => return Vec::new(),
    };
    vec![("try", remedy.to_owned())]
}

fn about_copy(error: &CopyError) -> Vec<(&'static str, String)> {
    match error {
        CopyError::Missing(copy) => start(copy),
        CopyError::Foreign { wanted, .. } => start(wanted),
        CopyError::Unpushed { copy, .. } => vec![
            ("try", format!("vsd config push {}", scope(copy))),
            ("or", "--discard-local, which replaces them".to_owned()),
        ],
        CopyError::ChangedWhileEdited(copy) => vec![(
            "try",
            format!(
                "look at what the copy holds now, then vsd config push {}",
                scope(copy)
            ),
        )],
        CopyError::Private(_)
        | CopyError::Invalid { .. }
        | CopyError::OtherInstallation { .. }
        | CopyError::Undeclared { .. }
        | CopyError::Io { .. } => Vec::new(),
    }
}

/// How a copy starts.
fn start(copy: &InstallationOn) -> Vec<(&'static str, String)> {
    let on = scope(copy);
    vec![
        (
            "try",
            format!("vsd config pull {on}, for its newest Revision"),
        ),
        ("or", format!("vsd config init {on}, if it has none yet")),
    ]
}

/// What the finished steps of a chain leave when it was interrupted at its
/// question.
fn left(target: &Target, steps: &[OperationAnswer]) -> Vec<(&'static str, String)> {
    let prepared = steps.iter().find_map(|step| {
        let view = &step.operation;
        let Some(OperationDetail::Prepared(plan)) = view.detail.as_deref() else {
            return None;
        };
        let on = InstallationOn {
            target: target.clone(),
            name: view.installation_name.clone()?,
        };
        Some((plan, on))
    });
    let copied = steps
        .iter()
        .any(|step| step.operation.kind == OperationKind::RevisionCopy);
    prepared
        .map(|(plan, on)| ("left", not_promoted(plan, &on, copied)))
        .into_iter()
        .collect()
}

/// What a chain leaves that ends before its Promote. What runs is as it
/// was, but the steps before are done: a Plan is prepared and checked, and
/// a rollback has made its copy (`copied`) the newest Revision, which a
/// plain `vsd deploy` would take. The prepared Revision cannot be removed,
/// so the copy goes only once a Prepare of another Revision replaced its
/// Plan.
pub(crate) fn not_promoted(plan: &PlanView, on: &InstallationOn, copied: bool) -> String {
    let (number, on) = (plan.revision_number, scope(on));
    let head = "the Promote was not run and nothing runs differently";
    if copied {
        format!(
            "{head}; Revision {number}, the copy, is now the newest Revision and its Plan stays \
             prepared and checked: `vsd promote {on}` runs it. To drop the copy instead, prepare \
             another Revision (`vsd prepare {on} --revision N`), then `vsd revision rm {} {on}`",
            number.get()
        )
    } else {
        format!(
            "{head}; the Plan of Revision {number} stays prepared and checked: \
             `vsd promote {on}` runs it"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> InstallationOn {
        InstallationOn {
            target: "box/main".parse().unwrap(),
            name: "web".parse().unwrap(),
        }
    }

    /// Advice names Target and Installation: run as printed, it acts on
    /// what the error is about and not on the context's.
    #[test]
    fn advice_names_where_it_acts() {
        let id = crate::render::fixed_id::<vsdeploy_domain::OperationId>(63);
        let unpushed = WorkspaceError::UnpushedChanges {
            copy: Box::new(on()),
            changed: vsdeploy_workspace::workdir::copy::LocalChanges::default(),
        };
        let missing = WorkspaceError::Copy(CopyError::Missing(on()));
        for (error, wanted) in [
            (unpushed, "vsd config push -t box/main -i web".to_owned()),
            (
                missing,
                "vsd config pull -t box/main -i web, for its newest Revision".to_owned(),
            ),
            (
                WorkspaceError::SubmissionInterrupted { id },
                format!("vsd operation show {id} --wait"),
            ),
        ] {
            assert_eq!(of(&error.into())[0], ("try", wanted));
        }
    }

    /// A Promote that a person declines leaves what the chain did before
    /// the question; the message must say so instead of "nothing was
    /// changed".
    #[test]
    fn a_declined_promote_says_what_the_chain_left() {
        use vsdeploy_domain::{PlanId, ReleaseId, ReleaseSequence, RevisionId, Timestamp, Version};
        let plan = PlanView {
            plan: crate::render::fixed_id::<PlanId>(60),
            revision: crate::render::fixed_id::<RevisionId>(61),
            revision_number: vsdeploy_domain::RevisionNumber::new(4),
            release: crate::render::fixed_id::<ReleaseId>(62),
            release_sequence: ReleaseSequence::new(2),
            release_version: Version::new("1.0.0").unwrap(),
            prepared_against: None,
            effects: std::collections::BTreeMap::new(),
            published: Vec::new(),
            restart: std::collections::BTreeSet::new(),
            created: Vec::new(),
            created_at: Timestamp::from_unix_millis(0),
        };
        let on = on();
        let deploy = not_promoted(&plan, &on, false);
        assert_eq!(
            deploy,
            "the Promote was not run and nothing runs differently; the Plan of Revision #4 stays \
             prepared and checked: `vsd promote -t box/main -i web` runs it"
        );
        let rollback = not_promoted(&plan, &on, true);
        assert!(
            rollback.contains("Revision #4, the copy, is now the newest Revision"),
            "{rollback}"
        );
        assert!(
            rollback.contains(
                "prepare another Revision (`vsd prepare -t box/main -i web --revision N`), then \
                 `vsd revision rm 4 -t box/main -i web`"
            ),
            "{rollback}"
        );
        for text in [deploy, rollback] {
            assert!(!text.contains(crate::confirm::UNCHANGED), "{text}");
        }
    }
}
