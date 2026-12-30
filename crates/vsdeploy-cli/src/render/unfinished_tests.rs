//! Each place a chain can be cut off, and what the person is told there.
use super::*;
use vsdeploy_domain::{
    OperationId, PlanId, ProjectId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber,
    StoreId, Timestamp, Version,
    operation::{AccessClass, OperationResult, Scope},
};

const PROMOTE: &str =
    "vsd promote -t box/main -i web --plan a000003c-4c71-4d2e-8a10-55c3e0f1b2a7 --restart db";
const PROMOTE_BACK: &str = "vsd promote -t box/main -i web --plan a000003c-4c71-4d2e-8a10-55c3e0f1b2a7 --allow-downgrade --restart db";

fn target() -> Target {
    "box/main".parse().unwrap()
}

fn plan() -> PlanView {
    PlanView {
        plan: crate::render::fixed_id::<PlanId>(60),
        revision: crate::render::fixed_id::<RevisionId>(61),
        revision_number: RevisionNumber::new(4),
        release: crate::render::fixed_id::<ReleaseId>(62),
        release_sequence: ReleaseSequence::new(2),
        release_version: Version::new("1.0.0").unwrap(),
        source: vsdeploy_domain::release::SourceProvenance::Directory,
        baseline: None,
        other_code: None,
        configs: std::collections::BTreeSet::new(),
        volumes: std::collections::BTreeSet::new(),
        prepared_against: None,
        replaces: None,
        reasons: std::collections::BTreeMap::new(),
        copied_from: None,
        effects: std::collections::BTreeMap::new(),
        published: Vec::new(),
        closed: std::collections::BTreeMap::new(),
        networks: Vec::new(),
        manifest_changes: Vec::new(),
        network_changes: Vec::new(),
        neighbours: std::collections::BTreeMap::new(),
        restart: ["db".parse().unwrap()].into(),
        created: Vec::new(),
        displaced: None,
        rolled_back: false,
        created_at: Timestamp::from_unix_millis(0),
    }
}

fn id() -> OperationId {
    crate::render::fixed_id::<OperationId>(63)
}

/// An operation of a deploy: finished well, or still running.
fn step(kind: OperationKind, finished: bool) -> OperationAnswer {
    let detail = if !finished {
        None
    } else if kind == OperationKind::Prepare {
        Some(OperationDetail::Prepared(Box::new(plan())))
    } else if kind == OperationKind::InstallationConfigure {
        let revision = crate::render::fixed_id::<RevisionId>(61);
        let entry = crate::render::tests::created_revision(id(), revision);
        Some(OperationDetail::RevisionCreated(entry))
    } else {
        None
    };
    let state = if finished {
        OperationState::Succeeded {
            result: OperationResult::Done,
        }
    } else {
        OperationState::Accepted
    };
    OperationAnswer {
        operation: OperationView {
            operation: id(),
            kind,
            access: AccessClass::Mutation,
            scope: Scope::project(
                crate::render::fixed_id::<StoreId>(41),
                crate::render::fixed_id::<ProjectId>(42),
            ),
            state,
            cancel: None,
            notices: Vec::new(),
            server_version: Version::new("0.9.0").unwrap(),
            accepted_at: Timestamp::from_unix_millis(1),
            finished_at: finished.then(|| Timestamp::from_unix_millis(2)),
            installation_name: Some("web".parse().unwrap()),
            project_name: None,
            detail: detail.map(Box::new),
        },
    }
}

/// The steps of a chain that ran, then the one it was cut off at.
fn cut_off(chain: Chain, ran: &[OperationKind], at: OperationKind) -> Vec<Line> {
    let mut steps: Vec<_> = ran.iter().map(|kind| step(*kind, true)).collect();
    steps.push(step(at, false));
    let unfinished = Unfinished {
        target: &target(),
        chain: Some(chain),
        steps: &steps,
    };
    unfinished.accepted(&step(at, false).operation, false)
}

fn line<'a>(lines: &'a [Line], label: &str) -> &'a str {
    lines
        .iter()
        .find(|(found, _)| *found == label)
        .map_or("", |(_, text)| text)
}

/// How a chain goes on that made Revision 3, or one whose number the answer
/// did not say.
const MADE: &str = "`vsd deploy --revision 3 -t box/main -i web` deploys it";
const MADE_UNSEEN: &str = "`vsd deploy --revision NUMBER -t box/main -i web` deploys it";
const COPIED: &str =
    "`vsd deploy --revision NUMBER -t box/main -i web --allow-downgrade` deploys it";

#[test]
fn a_lost_wait_says_whether_the_promote_was_started_and_how_to_go_on() {
    use OperationKind::{Check, InstallationConfigure, Prepare, Promote, RevisionCopy};
    let again = "this command again";
    let checked = format!("once it passed, `{PROMOTE}` runs it");
    let checked_back = format!("once it passed, `{PROMOTE_BACK}` runs it");
    for (chain, ran, at, then) in [
        (Chain::Deploy, &[][..], Prepare, again),
        (Chain::Deploy, &[Prepare], Check, &checked),
        (Chain::Deploy, &[Prepare, Check], Promote, ""),
        (Chain::Configure, &[], InstallationConfigure, MADE_UNSEEN),
        (Chain::Configure, &[InstallationConfigure], Prepare, MADE),
        (Chain::Rollback, &[], RevisionCopy, COPIED),
        (Chain::Rollback, &[RevisionCopy], Prepare, COPIED),
        (
            Chain::Rollback,
            &[RevisionCopy, Prepare],
            Check,
            &checked_back,
        ),
        (
            Chain::Rollback,
            &[RevisionCopy, Prepare, Check],
            Promote,
            "",
        ),
    ] {
        let lines = cut_off(chain, ran, at);
        let left = line(&lines, "left");
        assert!(left.contains("goes on at the server"), "{at:?}: {left}");
        let untouched = left.contains("the Promote was not started and nothing runs differently");
        assert_eq!(untouched, at != Promote, "{at:?}: {left}");
        assert_eq!(
            line(&lines, "try"),
            format!("vsd operation show {} --wait", id())
        );
        let shown = line(&lines, "then");
        assert!(
            shown.starts_with(then) && shown.is_empty() == then.is_empty(),
            "{at:?}: {shown}"
        );
    }
}

/// What the chain made stays until somebody decides.
#[test]
fn a_lost_wait_says_how_to_drop_what_the_chain_made() {
    use OperationKind::{Check, InstallationConfigure, Prepare};
    for (ran, at, drops) in [
        (
            &[InstallationConfigure][..],
            Prepare,
            "`vsd revision rm 3 -t box/main -i web` drops",
        ),
        (
            &[InstallationConfigure, Prepare],
            Check,
            "`vsd prepare --drop -t box/main -i web` drops",
        ),
    ] {
        let lines = cut_off(Chain::Configure, ran, at);
        let then = line(&lines, "then");
        assert!(then.contains(drops), "{at:?}: {then}");
    }
    // The removal after a "no" is cut off: nothing goes on from there.
    let ran = [InstallationConfigure, Prepare, Check];
    let removal = cut_off(Chain::Configure, &ran, OperationKind::RevisionRemove);
    assert_eq!(line(&removal, "then"), "");
    let prune = cut_off(Chain::Prune, &[], OperationKind::ReleaseRemove);
    assert_eq!(prune.len(), 1, "a prune has no Promote: {prune:?}");
}

#[test]
fn an_unknown_submission_says_how_to_find_out_and_what_to_do_if_it_never_started() {
    let steps = [
        step(OperationKind::Prepare, true),
        step(OperationKind::Check, true),
    ];
    let target = target();
    let chain = Unfinished {
        target: &target,
        chain: Some(Chain::Deploy),
        steps: &steps,
    };
    let sent = |kind| Sent {
        id: id(),
        kind,
        target: target.clone(),
    };
    let promoting = chain.unknown(&sent(OperationKind::Promote));
    assert!(line(&promoting, "left").contains("may have been started"));
    assert!(line(&promoting, "or").ends_with(&format!("it never started: `{PROMOTE}`")));
    let alone = Unfinished {
        chain: None,
        steps: &[],
        ..chain
    };
    let starting = alone.unknown(&sent(OperationKind::Start));
    assert_eq!(line(&starting, "left"), "");
    assert!(line(&starting, "or").ends_with("run this command again"));
    assert_eq!(alone.not_sent(), [("try", "this command again".to_owned())]);
    assert_eq!(
        line(&chain.not_sent(), "left"),
        not_promoted(
            &plan(),
            &InstallationOn {
                project: None,
                target,
                name: "web".parse().unwrap()
            }
        )
    );
}

/// "Checked" is said only of a Plan whose Check ran.
#[test]
fn a_chain_ended_between_prepare_and_check_does_not_call_its_plan_checked() {
    let target = target();
    for (chain, ran, goes_on) in [
        (
            Chain::Deploy,
            &[OperationKind::Prepare][..],
            "run this command again",
        ),
        (
            Chain::Rollback,
            &[OperationKind::RevisionCopy, OperationKind::Prepare],
            "`vsd deploy --revision 4 -t box/main -i web --allow-downgrade --restart db` goes on",
        ),
    ] {
        let steps: Vec<_> = ran.iter().map(|kind| step(*kind, true)).collect();
        let left = Unfinished {
            target: &target,
            chain: Some(chain),
            steps: &steps,
        }
        .left();
        let left = line(&left, "left");
        assert!(left.contains("prepared but not checked"), "{left}");
        assert!(left.ends_with(goes_on), "{left}");
    }
}

/// A Promote that a person declines leaves what the chain did before the
/// question; the message must say so instead of "nothing was changed", and
/// its command must do what the chain would have done.
#[test]
fn a_declined_promote_says_what_the_chain_left() {
    let on = InstallationOn {
        target: target(),
        project: None,
        name: "web".parse().unwrap(),
    };
    let declined = not_promoted(&plan(), &on);
    assert_eq!(
        declined,
        format!(
            "the Promote was not run and nothing runs differently; the Plan of Revision #4 stays \
             prepared and checked: `{PROMOTE}` runs it"
        )
    );
}

/// A chain whose connection is lost at its question leaves the Revision it
/// made prepared: the message says how to run it and how to drop it.
#[test]
fn a_chain_that_ends_at_its_question_says_what_becomes_of_the_revision_it_made() {
    let target = target();
    for (chain, made, promote) in [
        (
            Chain::Configure,
            OperationKind::InstallationConfigure,
            PROMOTE,
        ),
        (Chain::Rollback, OperationKind::RevisionCopy, PROMOTE_BACK),
    ] {
        let ran = [made, OperationKind::Prepare, OperationKind::Check];
        let steps = ran.map(|kind| step(kind, true));
        let ended = Unfinished {
            target: &target,
            chain: Some(chain),
            steps: &steps,
        };
        let left = ended.not_sent();
        let left = line(&left, "left");
        for part in [
            "Revision #4, which this command made, stays prepared and checked",
            &format!("`{promote}` runs it"),
            "`vsd prepare --drop -t box/main -i web` drops it",
        ] {
            assert!(left.contains(part), "{left}");
        }
    }
}

/// What the server refuses before anything stopped waits as the prepared
/// version: the same Plan is checked and promoted once the cause is gone.
#[test]
fn a_refused_step_leaves_the_version_and_says_how_to_go_on() {
    use OperationKind::{Check, InstallationConfigure, Prepare};
    let target = target();
    let waits = |chain, ran: &[OperationKind]| {
        let steps: Vec<_> = ran.iter().map(|kind| step(*kind, true)).collect();
        let ended = Unfinished {
            target: &target,
            chain,
            steps: &steps,
        };
        ended.waits()
    };
    let deploy = Some(Chain::Deploy);
    let unchecked = waits(deploy, &[InstallationConfigure, Prepare]);
    assert_eq!(
        line(&unchecked, "left"),
        "Revision #4 stays prepared, and nothing runs differently; the next deploy replaces it"
    );
    let check = format!("vsd check -t box/main -i web --plan {}", plan().plan);
    assert_eq!(
        line(&unchecked, "go on"),
        format!("{check}, once the cause is gone, then {PROMOTE}")
    );
    assert_eq!(
        line(&unchecked, "drop it"),
        "vsd prepare --drop -t box/main -i web"
    );
    let checked = waits(deploy, &[InstallationConfigure, Prepare, Check]);
    assert_eq!(
        line(&checked, "go on"),
        format!("{PROMOTE}, once the cause is gone")
    );
    assert_eq!(waits(deploy, &[InstallationConfigure]), []);
    assert_eq!(waits(None, &[Prepare]), []);
}
