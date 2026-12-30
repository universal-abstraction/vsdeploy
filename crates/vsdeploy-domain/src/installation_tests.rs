use super::*;
use crate::Remedy;
use crate::{
    check::{Check, CheckResult, DataTransition},
    draft::{Draft, tests::committed},
    effect::{Action, Cause, Difference, Effects, ServiceEffect},
    id::{CheckId, DraftId},
    operation::{Phase, PromotePhase},
    plan::{BackendPlan, DigestParts, NewPlan, ServicePlan, Strategy},
    release::ReleaseRecord,
    resource::ResourceState,
    testing::{MANIFEST, at, definition, installation, name, new_release, release},
    value::{Digest, InstanceIndex},
};

fn op() -> OperationId {
    OperationId::generate()
}

fn parts(text: &[u8]) -> DigestParts {
    DigestParts {
        image: Digest::of(text),
        configuration: Digest::of(b"configuration"),
        definition: Digest::of(b"definition"),
    }
}

fn keep() -> Strategy {
    Strategy::replace(std::collections::BTreeSet::new())
}

std::thread_local! {
    /// Every Plan a test made, so the helpers can find the active one.
    static PLANS: std::cell::RefCell<Vec<Plan>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A Plan against the Plan that is active in `installation`, with the image
/// of its database from `db`.
fn plan_with(
    installation: &Installation,
    revision: &Revision,
    release: &Release,
    (db, strategy): (&[u8], Strategy),
) -> Result<Plan, RuleError> {
    let declared = release.definition().sections().services();
    let services = [
        (
            name("app"),
            ServicePlan::new(&declared[&name("app")], parts(b"app")),
        ),
        (
            name("db"),
            ServicePlan::new(&declared[&name("db")], parts(db)),
        ),
    ];
    let new = NewPlan {
        id: PlanId::generate(),
        strategy,
        services: services.into(),
        networks: BTreeMap::new(),
        backend: BackendPlan::new("{}".into()).unwrap(),
        created_at: at(10),
        created_by: op(),
    };
    let active = active_plan(installation);
    let plan = Plan::new(new, revision, release, active.as_ref())?;
    PLANS.with(|plans| plans.borrow_mut().push(plan.clone()));
    Ok(plan)
}

fn plan(installation: &Installation, revision: &Revision, release: &Release) -> Plan {
    plan_with(installation, revision, release, (b"db", keep())).unwrap()
}

fn active_plan(installation: &Installation) -> Option<Plan> {
    let id = installation.active()?.plan();
    PLANS.with(|plans| plans.borrow().iter().find(|p| p.id() == id).cloned())
}

fn prepare(
    installation: &mut Installation,
    plan: &Plan,
    revision: &Revision,
) -> Result<(), RuleError> {
    installation.prepare(Preparation { plan, revision }, op())
}

/// The same Installation with the attention an earlier operation left.
fn with_attention(installation: &Installation) -> Installation {
    let phase = Phase::Promote(PromotePhase::StartingApplication);
    let reason = Reason::new("interrupted").unwrap();
    let mut record = installation.to_record();
    record.attention = Some(Attention::new(op(), phase, reason));
    Installation::restore(record).unwrap()
}

/// Every step of a Promote with one operation, as the handler runs it.
fn promote(installation: &mut Installation, promotion: Promotion<'_>) -> Result<(), RuleError> {
    let operation = op();
    installation.begin_promotion(promotion, operation)?;
    installation.switch_promotion(promotion.release, BTreeSet::new(), operation)?;
    installation.complete_promotion(promotion.release, promotion.allow_downgrade, operation)
}

fn create_resources(installation: &mut Installation) {
    let names: Vec<_> = installation
        .resources()
        .values()
        .filter(|r| !r.is_created())
        .map(|r| r.name().clone())
        .collect();
    for name in names {
        let operation = op();
        installation
            .begin_resource_creation(&name, operation)
            .unwrap();
        let native = NativeIdentity::new(format!("volume-{name}")).unwrap();
        installation
            .record_resource_created(&name, native, operation)
            .unwrap();
    }
}

fn check(installation: &Installation, plan: &Plan, result: CheckResult, millis: u64) -> Check {
    Check::new(
        CheckId::from_operation(op()),
        installation,
        plan,
        result,
        at(millis),
    )
    .unwrap()
}

fn passed() -> CheckResult {
    CheckResult::new(Vec::new(), Vec::new())
}

fn failed() -> CheckResult {
    let check = crate::check::CheckName::new("app").unwrap();
    CheckResult::new(
        vec![check],
        vec![crate::check::CheckRun {
            name: check,
            service: name("app"),
            command: vec!["check".into()],
            outcome: crate::check::CheckRunOutcome::Exited { code: 1 },
            duration_ms: 20,
            output: "config invalid\n".into(),
            output_cut: false,
        }],
    )
}

/// A Revision of `release` whose resources exist, prepared with a new Plan
/// that has a passed Check.
struct Prepared {
    revision: Revision,
    plan: Plan,
    checks: Vec<Check>,
}

fn prepared(installation: &mut Installation, release: &Release) -> Prepared {
    let revision = committed(installation, release);
    create_resources(installation);
    let plan = plan(installation, &revision, release);
    prepare(installation, &plan, &revision).unwrap();
    let checks = vec![check(installation, &plan, passed(), 11)];
    Prepared {
        revision,
        plan,
        checks,
    }
}

fn promotion<'a>(prepared: &'a Prepared, release: &'a Release) -> Promotion<'a> {
    Promotion {
        checks: &prepared.checks,
        plan: &prepared.plan,
        revision: &prepared.revision,
        release,
        allow_downgrade: false,
    }
}

#[test]
fn a_new_installation_is_empty_and_stopped() {
    let installation = installation();
    assert_eq!(installation.lifecycle(), &Lifecycle::Active);
    assert!(installation.resources().is_empty());
    assert_eq!(
        (installation.prepared(), installation.active()),
        (None, None)
    );
    assert_eq!(installation.run_intent(), RunIntent::Stopped);
    assert_eq!(installation.created_by(), installation.updated_by());
}

#[test]
fn resources_record_their_creation_intent_first() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    committed(&mut installation, &release);
    let data = name("data");
    let native = NativeIdentity::new("volume").unwrap();
    assert_eq!(
        installation
            .record_resource_created(&data, native.clone(), op())
            .unwrap_err(),
        RuleError::ResourceState(data.clone())
    );
    let interrupted = op();
    installation
        .begin_resource_creation(&data, interrupted)
        .unwrap();
    assert_eq!(
        installation.resources()[&data].state(),
        &ResourceState::Creating {
            operation: interrupted
        }
    );
    installation.begin_resource_creation(&data, op()).unwrap();
    installation
        .record_resource_created(&data, native.clone(), op())
        .unwrap();
    assert!(installation.resources()[&data].is_created());
    assert!(installation.begin_resource_creation(&data, op()).is_err());
    assert_eq!(
        installation
            .begin_resource_creation(&name("other"), op())
            .unwrap_err(),
        RuleError::UnknownResource(name("other"))
    );
}

#[test]
fn prepare_requires_created_resources_and_replaces_the_prepared_plan() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let revision = committed(&mut installation, &release);
    let first = plan(&installation, &revision, &release);
    assert_eq!(first.instance(), InstanceIndex::FIRST);
    assert_eq!(
        prepare(&mut installation, &first, &revision).unwrap_err(),
        RuleError::ResourceState(name("data"))
    );
    create_resources(&mut installation);
    prepare(&mut installation, &first, &revision).unwrap();
    let second = plan(&installation, &revision, &release);
    prepare(&mut installation, &second, &revision).unwrap();
    assert_eq!(installation.prepared().unwrap().plan(), second.id());
    let stale = Check::new(
        CheckId::from_operation(op()),
        &installation,
        &first,
        passed(),
        at(1),
    );
    assert_eq!(stale.unwrap_err(), RuleError::NotPrepared(first.id()));
}

#[test]
fn plans_list_exactly_the_release_services_with_their_policies() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let revision = committed(&mut installation, &release);
    let declared = release.definition().sections().services();
    let mut new = NewPlan {
        id: PlanId::generate(),
        strategy: keep(),
        services: [(
            name("app"),
            ServicePlan::new(&declared[&name("app")], parts(b"a")),
        )]
        .into(),
        networks: BTreeMap::new(),
        backend: BackendPlan::new("{}".into()).unwrap(),
        created_at: at(1),
        created_by: op(),
    };
    assert_eq!(
        Plan::new(new.clone(), &revision, &release, None).unwrap_err(),
        RuleError::PlanServices
    );
    new.services.insert(
        name("db"),
        ServicePlan::new(&declared[&name("app")], parts(b"d")),
    );
    assert_eq!(
        Plan::new(new, &revision, &release, None).unwrap_err(),
        RuleError::PlanServices
    );
}

#[test]
fn promote_activates_the_prepared_plan_and_clears_prepared_and_attention() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let check = &deploy.checks[0];
    assert_eq!(check.data_transition(), DataTransition::ApplicationManaged);
    assert_eq!(check.active_at_check(), None);
    let prepared = installation.prepared();
    installation = with_attention(&installation);
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    assert_eq!(installation.active(), prepared);
    assert_eq!(installation.prepared(), None);
    assert_eq!(installation.baseline(), Some(release.sequence()));
    assert_eq!(installation.run_intent(), RunIntent::Started);
    assert!(installation.attention().is_none());
    assert_eq!(
        promote(&mut installation, promotion(&deploy, &release)).unwrap_err(),
        RuleError::NothingPrepared
    );
}

#[test]
fn the_latest_check_of_the_plan_decides() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let mut deploy = prepared(&mut installation, &release);
    let plan = deploy.plan.id();
    deploy
        .checks
        .push(check(&installation, &deploy.plan, failed(), 12));
    assert_eq!(
        promote(&mut installation, promotion(&deploy, &release)).unwrap_err(),
        RuleError::NotChecked(plan),
        "a failed re-check blocks Promote although an earlier Check passed"
    );
    deploy
        .checks
        .push(check(&installation, &deploy.plan, passed(), 13));
    // The host's clock was set back before the next one.
    deploy
        .checks
        .push(check(&installation, &deploy.plan, failed(), 5));
    assert!(
        Check::deciding(plan, &deploy.checks).is_err(),
        "the last one recorded decides, whatever its time"
    );
    deploy.checks.pop();
    assert_eq!(
        Check::deciding(plan, &deploy.checks).unwrap().checked_at(),
        at(13)
    );
    let unknown = PlanId::generate();
    assert_eq!(
        Check::deciding(unknown, &deploy.checks).unwrap_err(),
        RuleError::NotChecked(unknown)
    );
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
}

#[test]
fn a_new_prepare_makes_earlier_checks_inapplicable() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let newer_plan = plan(&installation, &deploy.revision, &release);
    prepare(&mut installation, &newer_plan, &deploy.revision).unwrap();
    assert_eq!(
        promote(&mut installation, promotion(&deploy, &release)).unwrap_err(),
        RuleError::NotPrepared(deploy.plan.id()),
        "the earlier Plan is no longer prepared"
    );
    let unchecked = Promotion {
        plan: &newer_plan,
        ..promotion(&deploy, &release)
    };
    assert_eq!(
        promote(&mut installation, unchecked).unwrap_err(),
        RuleError::NotChecked(newer_plan.id())
    );
}

#[test]
fn a_plan_checked_before_the_running_version_changed_is_not_promoted() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    // Checked while nothing runs, then another Plan is promoted.
    let checked_early = prepared(&mut installation, &release);
    let promoted = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&promoted, &release)).unwrap();
    // The early Plan and its Check are about nothing running: it is neither
    // promoted nor prepared again.
    assert_eq!(
        promote(&mut installation, promotion(&checked_early, &release)).unwrap_err(),
        RuleError::NothingPrepared
    );
    let again = prepare(
        &mut installation,
        &checked_early.plan,
        &checked_early.revision,
    );
    assert_eq!(again.unwrap_err(), RuleError::ActiveChanged);
}

/// D36: a Release older than the baseline needs the override, and an allowed
/// downgrade is the new baseline, so what follows it is compared with it.
#[test]
fn a_release_older_than_the_baseline_needs_the_override_which_moves_the_baseline() {
    let mut installation = installation();
    let releases = [1, 2, 3].map(|sequence| release(sequence, MANIFEST));
    let [first, second, third] = &releases;
    let deploy = prepared(&mut installation, third);
    promote(&mut installation, promotion(&deploy, third)).unwrap();
    assert_eq!(installation.baseline(), Some(third.sequence()));
    let deploy = prepared(&mut installation, first);
    let refused = promote(&mut installation, promotion(&deploy, first)).unwrap_err();
    assert_eq!(
        refused,
        RuleError::Downgrade {
            baseline: ReleaseSequence::new(3),
            requested: ReleaseSequence::new(1)
        }
    );
    assert_eq!(
        refused.to_string(),
        "Release 1 is older than Release 3, the Installation's baseline"
    );
    assert_eq!(refused.remedy(), Some(Remedy::AllowDowngrade));
    let allowed = Promotion {
        allow_downgrade: true,
        ..promotion(&deploy, first)
    };
    promote(&mut installation, allowed).unwrap();
    assert_eq!(installation.baseline(), Some(first.sequence()));
    // Forward from the rolled-back Release needs no override, although a
    // newer Release has run.
    let deploy = prepared(&mut installation, second);
    promote(&mut installation, promotion(&deploy, second)).unwrap();
    assert_eq!(installation.baseline(), Some(second.sequence()));
    // The override on a Release that is not older changes nothing else.
    let deploy = prepared(&mut installation, third);
    let allowed = Promotion {
        allow_downgrade: true,
        ..promotion(&deploy, third)
    };
    promote(&mut installation, allowed).unwrap();
    assert_eq!(installation.baseline(), Some(third.sequence()));
}

/// D36: code of a newer Release that was started may have changed the data,
/// so the baseline rises to it even when the Promote allowed a downgrade and
/// it never became ready.
#[test]
fn a_newer_release_raises_the_baseline_even_when_a_downgrade_was_allowed() {
    let mut installation = installation();
    let [first, second, third] = [1, 2, 3].map(|sequence| release(sequence, MANIFEST));
    let deploy = prepared(&mut installation, &first);
    promote(&mut installation, promotion(&deploy, &first)).unwrap();
    let deploy = prepared(&mut installation, &third);
    let allowed = Promotion {
        allow_downgrade: true,
        ..promotion(&deploy, &third)
    };
    let operation = op();
    installation.begin_promotion(allowed, operation).unwrap();
    installation
        .switch_promotion(&third, BTreeSet::new(), operation)
        .unwrap();
    assert_eq!(installation.baseline(), Some(third.sequence()));
    let deploy = prepared(&mut installation, &second);
    assert!(matches!(
        promote(&mut installation, promotion(&deploy, &second)),
        Err(RuleError::Downgrade { .. })
    ));
}

#[test]
fn promote_checks_that_revision_and_release_belong_to_the_prepared_selection() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let other = crate::testing::release(1, MANIFEST);
    assert!(matches!(
        promote(&mut installation, promotion(&deploy, &other)),
        Err(RuleError::WrongRelease(_))
    ));
}

#[test]
fn start_needs_an_active_selection_and_start_or_stop_clears_attention() {
    let mut installation = installation();
    assert_eq!(
        installation.record_started(op()).unwrap_err(),
        RuleError::NothingActive
    );
    installation = with_attention(&installation);
    installation.record_stopped(op()).unwrap();
    assert!(installation.attention().is_none());
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    installation.record_stopped(op()).unwrap();
    assert_eq!(installation.run_intent(), RunIntent::Stopped);
    installation.record_started(op()).unwrap();
    assert_eq!(installation.run_intent(), RunIntent::Started);
}

#[test]
fn deleting_blocks_everything_except_the_removal_itself() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let revision = committed(&mut installation, &release);
    let removal = op();
    installation.begin_removal(removal).unwrap();
    assert_eq!(
        installation.lifecycle(),
        &Lifecycle::Deleting { operation: removal }
    );
    let id = installation.id();
    assert_eq!(
        installation.record_stopped(op()).unwrap_err(),
        RuleError::InstallationNotActive(id)
    );
    assert!(
        installation
            .begin_resource_creation(&name("data"), op())
            .is_err()
    );
    let plan = plan(&installation, &revision, &release);
    assert!(prepare(&mut installation, &plan, &revision).is_err());
    let draft = Draft::create(DraftId::generate(), &installation, &release);
    assert_eq!(draft.unwrap_err(), RuleError::InstallationNotActive(id));
    let repeated = op();
    installation.begin_removal(repeated).unwrap();
    installation.complete_removal(at(20), repeated).unwrap();
    assert_eq!(installation.lifecycle(), &Lifecycle::Removed { at: at(20) });
    assert!(installation.resources().is_empty());
    assert_eq!(installation.latest_revision(), None, "its Revisions go too");
    assert!(installation.begin_removal(op()).is_err());
    assert_eq!(
        installation.complete_removal(at(21), op()).unwrap_err(),
        RuleError::InstallationNotDeleting(id)
    );
}

#[test]
fn a_stored_installation_round_trips_and_impossible_records_are_refused() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    let record = installation.to_record();
    assert_eq!(Installation::restore(record.clone()).unwrap(), installation);
    let invalid = |change: fn(&mut InstallationRecord)| {
        let mut record = record.clone();
        change(&mut record);
        Installation::restore(record).unwrap_err()
    };
    let expected = RuleError::InvalidRecord("Installation");
    assert_eq!(
        invalid(|r| r.resources.push(r.resources[0].clone())),
        expected
    );
    assert_eq!(
        invalid(|r| {
            let mut other = r.resources[0].clone();
            other.name = LogicalName::new("other").unwrap();
            r.resources.push(other);
        }),
        expected,
        "two resources cannot share an ID"
    );
    assert_eq!(
        invalid(|r| r.active = None),
        expected,
        "started without an active selection"
    );
    assert_eq!(
        invalid(|r| r.lifecycle = Lifecycle::Removed { at: at(1) }),
        expected,
        "a removed Installation keeps no resources or selections"
    );
    let mut removed = installation;
    removed.begin_removal(op()).unwrap();
    removed.complete_removal(at(30), op()).unwrap();
    let mut record = removed.to_record();
    assert!(Installation::restore(record.clone()).is_ok());
    record.latest_revision = Some(RevisionId::generate());
    assert_eq!(
        Installation::restore(record).unwrap_err(),
        expected,
        "a removed Installation keeps no Revisions"
    );
}

#[test]
fn plans_restore_only_the_first_instance() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let record = deploy.plan.to_record();
    assert_eq!(Plan::restore(record.clone()).unwrap(), deploy.plan);
    let mut services = record.clone();
    services.services.clear();
    assert_eq!(
        Plan::restore(services).unwrap_err(),
        RuleError::InvalidRecord("Plan")
    );
    let check = &deploy.checks[0];
    assert_eq!(&Check::restore(check.to_record()), check);
}

#[test]
fn a_promote_records_attention_before_it_stops_and_switches_before_new_code_starts() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let operation = op();
    installation
        .begin_promotion(promotion(&deploy, &release), operation)
        .unwrap();
    assert_eq!(installation.attention().unwrap().operation(), operation);
    assert_eq!(installation.active(), None, "nothing switched yet");
    let stranger = op();
    assert_eq!(
        installation
            .switch_promotion(&release, BTreeSet::new(), stranger)
            .unwrap_err(),
        RuleError::Transition(stranger)
    );
    installation
        .switch_promotion(&release, BTreeSet::new(), operation)
        .unwrap();
    assert_eq!(installation.active().unwrap().plan(), deploy.plan.id());
    assert_eq!(installation.prepared(), None);
    assert_eq!(installation.run_intent(), RunIntent::Started);
    assert_eq!(installation.baseline(), Some(release.sequence()));
    // Readiness failed: the attention stays and names the reason.
    let phase = Phase::Promote(PromotePhase::WaitingForReadiness);
    let reason = || Reason::new("readiness failed").unwrap();
    assert!(!installation.explain_attention(Attention::new(op(), phase, reason())));
    assert!(installation.explain_attention(Attention::new(operation, phase, reason())));
    let attention = installation.attention().unwrap();
    assert_eq!(
        (attention.phase(), attention.reason().as_str()),
        (phase, "readiness failed")
    );
    assert!(attention.not_ready());
    // What fails after the version became ready is something else.
    let after = Phase::Promote(PromotePhase::EnablingAutostart);
    assert!(!Attention::new(operation, after, reason()).not_ready());
    // A later start clears it; so would a complete Promote.
    installation.record_started(op()).unwrap();
    assert!(installation.attention().is_none());
}

fn effect(action: Action, cause: Cause) -> ServiceEffect {
    ServiceEffect { action, cause }
}

const IMAGE_CHANGED: Cause = Cause::Difference(Difference::Changed {
    image: true,
    configuration: false,
    definition: false,
});

/// D23: db has `on_change = "confirm"` and app waits for it. An unchanged
/// db stops nothing; a changed db is refused until named, and then app
/// restarts with it.
#[test]
fn a_changed_confirm_service_must_be_named_and_takes_its_dependents_along() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    let revision = &deploy.revision;
    let same = plan(&installation, revision, &release);
    prepare(&mut installation, &same, revision).unwrap();
    assert!(same.stopped().is_empty());
    let refused = plan_with(&installation, revision, &release, (b"db 2", keep())).unwrap_err();
    assert_eq!(
        refused,
        RuleError::ConfirmationNeeded {
            service: name("db"),
            effect: effect(Action::Replace, IMAGE_CHANGED),
        }
    );
    assert_eq!(
        refused.to_string(),
        "this deploy would replace db, which project.toml protects (on_change = \"confirm\"): \
         its image changed"
    );
    assert_eq!(refused.remedy(), Some(Remedy::AllowRestart(name("db"))));
    let named = Strategy::replace([name("db")].into());
    let restarting = plan_with(&installation, revision, &release, (b"db 2", named)).unwrap();
    prepare(&mut installation, &restarting, revision).unwrap();
    assert_eq!(restarting.stopped(), [name("app"), name("db")].into());
    let unknown = Strategy::replace([name("cache")].into());
    assert_eq!(
        plan_with(&installation, revision, &release, (b"db", unknown)).unwrap_err(),
        RuleError::UnknownService(name("cache"))
    );
}

/// D37: a Plan's effects are about the Plan that was active when it was
/// made, so it can be prepared and promoted only while that Plan is active.
#[test]
fn a_plan_is_prepared_only_against_the_plan_it_was_made_for() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let revision = &deploy.revision;
    let early = plan(&installation, revision, &release);
    assert_eq!(early.prepared_against(), None);
    assert!(
        early
            .effects()
            .values()
            .all(|effect| *effect == effect_of(Action::Start, Difference::New)),
        "a first deploy starts everything"
    );
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    assert_eq!(
        prepare(&mut installation, &early, revision).unwrap_err(),
        RuleError::ActiveChanged,
        "its effects are about nothing running"
    );
    let now = plan(&installation, revision, &release);
    assert_eq!(now.prepared_against(), Some(deploy.plan.id()));
    prepare(&mut installation, &now, revision).unwrap();
}

fn effect_of(action: Action, difference: Difference) -> ServiceEffect {
    effect(action, Cause::Difference(difference))
}

#[test]
fn a_revision_that_is_neither_active_nor_prepared_can_be_removed() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let ready = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&ready, &release)).unwrap();
    let next = prepared(&mut installation, &release);
    let active = ready.revision.id();
    let refused = |installation: &mut Installation, revision| {
        installation
            .remove_revision(revision, None, false, op())
            .unwrap_err()
    };
    assert_eq!(
        refused(&mut installation, &ready.revision),
        RuleError::RevisionInUse {
            revision: active,
            how: "active"
        }
    );
    let pending = next.revision.id();
    assert_eq!(
        refused(&mut installation, &next.revision),
        RuleError::RevisionInUse {
            revision: pending,
            how: "prepared"
        }
    );
    // The newest, unprepared push may go; the newest of the others replaces it.
    let newest = committed(&mut installation, &release);
    assert_eq!(installation.latest_revision(), Some(newest.id()));
    installation
        .remove_revision(&newest, Some(pending), false, op())
        .unwrap();
    assert_eq!(installation.latest_revision(), Some(pending));
    // A declined deploy takes its prepared Revision along.
    installation
        .remove_revision(&next.revision, Some(active), true, op())
        .unwrap();
    assert_eq!(installation.prepared(), None);
    assert_eq!(installation.latest_revision(), Some(active));
}

/// The code a rollback left needs a decision, under whatever Release number
/// it comes back; one that was taken again is code like any other.
#[test]
fn code_a_rollback_left_comes_back_only_on_purpose() {
    let mut installation = installation();
    let good = release(1, MANIFEST);
    let mut bad = new_release(&definition());
    bad.sequence = ReleaseSequence::new(2);
    bad.package = Digest::of(b"bad");
    let again = Release::restore(ReleaseRecord {
        id: crate::ReleaseId::generate(),
        sequence: ReleaseSequence::new(3),
        ..bad.clone()
    })
    .unwrap();
    let bad = Release::restore(bad).unwrap();
    let copy = prepared(&mut installation, &good);
    let operation = op();
    installation
        .begin_promotion(promotion(&copy, &good), operation)
        .unwrap();
    installation
        .switch_promotion(&good, [bad.package()].into(), operation)
        .unwrap();
    installation.admit(&good, false).unwrap();
    for release in [&bad, &again] {
        assert_eq!(
            installation.admit(release, false),
            Err(RuleError::RolledBack(release.sequence()))
        );
    }
    // Allowing it is not enough to forget it: the change may be declined.
    installation.admit(&again, true).unwrap();
    assert!(installation.admit(&bad, false).is_err());
    let copy = prepared(&mut installation, &again);
    let operation = op();
    installation
        .begin_promotion(promotion(&copy, &again), operation)
        .unwrap();
    installation
        .switch_promotion(&again, BTreeSet::new(), operation)
        .unwrap();
    installation.admit(&bad, false).unwrap();
    assert!(!installation.went_back());
}

/// D23, D37: a changed service is replaced, one that waits for it restarts,
/// a dropped one stops and the rest keeps running; the effects are recorded
/// with the Plan and name every service, also one only the old Plan has.
#[test]
fn a_plan_records_what_happens_to_each_service_and_why() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    promote(&mut installation, promotion(&deploy, &release)).unwrap();
    let revision = &deploy.revision;
    let named = Strategy::replace([name("db")].into());
    let new_db = plan_with(&installation, revision, &release, (b"db 2", named)).unwrap();
    let expected: Effects = [
        (name("app"), effect(Action::Restart, Cause::Dependency)),
        (name("db"), effect(Action::Replace, IMAGE_CHANGED)),
    ]
    .into();
    assert_eq!(new_db.effects(), &expected, "app waits for db");
    let waits_for = |service: &str| new_db.waits_for(&name(service), Some(&deploy.plan));
    assert_eq!(waits_for("app"), [name("db")].into());
    assert!(waits_for("db").is_empty());
    assert_eq!(Plan::restore(new_db.to_record()).unwrap(), new_db);
    let same = plan(&installation, revision, &release);
    assert!(same.waits_for(&name("app"), Some(&deploy.plan)).is_empty());
    let kept = effect_of(Action::Keep, Difference::Unchanged);
    assert!(same.effects().values().all(|effect| *effect == kept));

    // The running Plan has a cache the new Release drops.
    let mut record = deploy.plan.to_record();
    let cache = record.services[&name("app")].clone();
    record.services.insert(name("cache"), cache);
    let started = effect_of(Action::Start, Difference::New);
    record.effects.insert(name("cache"), started);
    let with_cache = Plan::restore(record).unwrap();
    let new = NewPlan {
        id: PlanId::generate(),
        strategy: keep(),
        services: same.services().clone(),
        networks: BTreeMap::new(),
        backend: BackendPlan::new("{}".into()).unwrap(),
        created_at: at(10),
        created_by: op(),
    };
    let without = Plan::new(new, revision, &release, Some(&with_cache)).unwrap();
    let dropped = effect_of(Action::Stop, Difference::Dropped);
    assert_eq!(without.effects()[&name("cache")], dropped);
    assert_eq!(without.stopped(), [name("cache")].into());
    assert_eq!(
        dropped.cause.to_string(),
        "the new Release does not have it"
    );

    // A record whose effects miss a service, or keep one it does not have,
    // is refused.
    let mut missing = without.to_record();
    missing.effects.remove(&name("app"));
    assert!(Plan::restore(missing).is_err());
    let mut foreign = same.to_record();
    foreign.effects.insert(name("cache"), kept);
    assert!(Plan::restore(foreign).is_err());
}

/// D37: a start, restart or stop does the same to every service of the
/// active Plan because it was asked to.
#[test]
fn control_commands_do_what_was_requested_to_every_service() {
    use crate::operation::OperationKind;
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let deploy = prepared(&mut installation, &release);
    let action = OperationKind::Restart.requested().unwrap();
    let effects = deploy.plan.requested(action);
    let asked = effect(Action::Restart, Cause::Requested);
    assert_eq!(effects.len(), 2);
    assert!(effects.values().all(|effect| *effect == asked));
    assert_eq!(OperationKind::Start.requested(), Some(Action::Start));
    assert_eq!(OperationKind::Stop.requested(), Some(Action::Stop));
    assert_eq!(OperationKind::Promote.requested(), None);
}
