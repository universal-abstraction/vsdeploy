use super::*;
use std::os::unix::fs::PermissionsExt;

fn target(remote: &str) -> Target {
    format!("{remote}/main").parse().unwrap()
}

fn journal(directory: &Path) -> Journal {
    Journal::in_root(directory, ProjectId::generate())
}

/// A Target with an Installation and a Release, by fixed labels.
struct Place {
    context: Context,
}
impl Place {
    fn new(remote: &str) -> Self {
        Self {
            context: Context::of(target(remote), StoreId::generate()),
        }
    }
    fn with(&self, installation: Option<&InstallationAt>, release: u64, revision: u64) -> Context {
        // One fixed ID per number, in the form of D19.
        let id = |kind: char, number: u64| format!("00000000-0000-4000-8000-{kind}{number:011}");
        Context {
            installation: installation.cloned(),
            release: (release > 0).then(|| ReleaseAt {
                id: id('a', release).parse().unwrap(),
                number: ReleaseSequence::new(release),
                version: Version::new("1.0.0").unwrap(),
            }),
            revision: (revision > 0).then(|| RevisionAt {
                id: id('b', revision).parse().unwrap(),
                number: RevisionNumber::new(revision),
            }),
            ..self.context.clone()
        }
    }
}

fn installation(name: &str) -> InstallationAt {
    InstallationAt {
        id: InstallationId::generate(),
        name: InstallationName::new(name).unwrap(),
    }
}

fn used(context: Context) -> Change {
    Change::Use {
        context,
        operation: None,
    }
}

fn serials(entries: &Entries) -> Vec<u32> {
    entries.all().iter().map(|entry| entry.serial).collect()
}

#[test]
fn a_working_copy_without_a_journal_stays_without_one_until_it_is_created() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    assert_eq!(journal.read().unwrap(), None);
    let prod = Place::new("prod");
    let written = journal.apply(&[used(prod.context.clone())], false).unwrap();
    assert_eq!(written, None, "a CI checkout gets no journal");
    assert!(!journal.path().exists());
    journal.create().unwrap();
    let entries = journal.read().unwrap().unwrap();
    let left = entries.all();
    assert!(left.is_empty(), "{left:?}");
    let entries = journal
        .apply(&[used(prod.context.clone())], false)
        .unwrap()
        .unwrap();
    assert_eq!(serials(&entries), [1]);
    assert_eq!(journal.read().unwrap(), Some(entries));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&journal.path()), 0o600);
    assert_eq!(mode(&directory.path().join(".vsd")), 0o700);
}

#[test]
fn every_change_puts_a_new_top_and_an_equal_entry_is_raised_with_its_serial() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let changes = [
        used(prod.context.clone()),
        used(prod.with(Some(&web), 0, 0)),
        used(prod.with(Some(&web), 5, 0)),
        // The same context again: raised, not written twice.
        used(prod.context.clone()),
    ];
    let entries = journal.apply(&changes, true).unwrap().unwrap();
    assert_eq!(serials(&entries), [1, 3, 2]);
    assert_eq!(entries.top().unwrap().installation, None);
    assert_eq!(entries.previous().unwrap().serial, 3);
    // `@N` names an entry for good, wherever it is now.
    let raised = journal.apply(&[Change::Raise(2)], false).unwrap().unwrap();
    assert_eq!(serials(&raised), [2, 1, 3]);
    assert_eq!(raised.serial(2).unwrap().installation.as_ref(), Some(&web));
    let missing = journal.apply(&[Change::Raise(9)], false).unwrap_err();
    assert_eq!(
        missing.to_string(),
        "the context has no entry @9; see `vsd context list`"
    );
    assert_eq!(
        journal.read().unwrap(),
        Some(raised),
        "a refused change writes nothing"
    );
}

#[test]
fn an_operation_is_recorded_with_its_entry_and_its_outcome_advances_it() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let before = prod.with(Some(&web), 5, 0);
    let operation = OperationId::generate();
    let accepted = Change::Use {
        context: before.clone(),
        operation: Some(operation),
    };
    let after = prod.with(Some(&web), 5, 7);
    let finished = Change::Advance {
        from: before.clone(),
        to: after.clone(),
        operation,
    };
    let entries = journal
        .apply(&[accepted.clone(), finished.clone()], true)
        .unwrap()
        .unwrap();
    assert_eq!(serials(&entries), [2, 1]);
    let top = entries.top().unwrap();
    assert_eq!(top.revision, after.revision);
    assert_eq!(top.operation, Some(operation), "the operation that made it");
    // An outcome that changes nothing of the context leaves the journal.
    let same = Change::Advance {
        from: after.clone(),
        to: after.clone(),
        operation,
    };
    assert_eq!(journal.apply(&[same], false).unwrap(), Some(entries));

    // Another terminal chose meanwhile: the outcome goes below the top.
    let staging = Place::new("staging");
    let later = prod.with(Some(&web), 5, 8);
    let next = OperationId::generate();
    let entries = journal
        .apply(
            &[
                Change::Use {
                    context: after.clone(),
                    operation: Some(next),
                },
                used(staging.context.clone()),
                Change::Advance {
                    from: after,
                    to: later.clone(),
                    operation: next,
                },
            ],
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(entries.top().unwrap().target, target("staging"));
    assert_eq!(entries.previous().unwrap().revision, later.revision);
}

/// An `Advance` names the operation whose outcome it is: the entry it makes
/// records that operation, whatever was sent with the entry it began in
/// since, and an entry that already names where it ended keeps its own.
#[test]
fn an_advance_records_the_operation_that_caused_it() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let (before, after) = (prod.with(Some(&web), 5, 3), prod.with(Some(&web), 5, 4));
    let (first, second, third) = (
        OperationId::generate(),
        OperationId::generate(),
        OperationId::generate(),
    );
    let advance = Change::Advance {
        from: before.clone(),
        to: after.clone(),
        operation: first,
    };
    let changes = [
        Change::Use {
            context: before.clone(),
            operation: Some(first),
        },
        // Another command sent an operation with the same entry meanwhile.
        Change::Sent {
            context: before.clone(),
            operation: second,
        },
        advance.clone(),
    ];
    let entries = journal.apply(&changes, true).unwrap().unwrap();
    assert_eq!(serials(&entries), [2, 1]);
    assert_eq!(entries.serial(2).unwrap().operation, Some(first));
    assert_eq!(entries.serial(1).unwrap().operation, Some(second));
    // An operation sent with the entry it ended in stays that entry's.
    let sent = Change::Sent {
        context: after,
        operation: third,
    };
    let entries = journal.apply(&[sent, advance], false).unwrap().unwrap();
    assert_eq!(entries.serial(2).unwrap().operation, Some(third));
}

/// The entry an outcome belongs to is found and changed under one lock. A
/// learner that waits while another command records a later operation with
/// the same entry must not take that operation for its own, nor move the
/// entry by what it read before the lock.
#[test]
fn an_outcome_is_matched_with_its_entry_under_the_journal_lock() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let (before, after) = (prod.with(Some(&web), 5, 3), prod.with(Some(&web), 6, 4));
    let (result, detail) = pushed(&after);
    let done = OperationState::Succeeded { result };
    let view = finished(before.store, &web, done, Some(detail));
    let accepted = Change::Use {
        context: before.clone(),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], true).unwrap();
    let later = OperationId::generate();

    let path = journal.path().with_extension("lock");
    let lock = private_files::lock(&path).unwrap();
    let learner = {
        let (journal, view) = (journal.clone(), view.clone());
        std::thread::spawn(move || journal.learned(&view))
    };
    // The learner is at the lock now; one that read first has read.
    crate::testing::wait_for_a_waiter(&path);
    let mut entries = journal.read().unwrap().unwrap();
    let sent = Change::Sent {
        context: before.clone(),
        operation: later,
    };
    entries.apply(&sent).unwrap();
    let staging = staging(&journal.root).unwrap();
    journal.write(&staging, &entries).unwrap();
    drop(lock);

    // The entry's last operation is the later one: nothing is attributed.
    assert_eq!(learner.join().unwrap().unwrap(), None);
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(serials(&entries), [1]);
    let top = entries.top().unwrap();
    assert_eq!(
        (top.operation, &top.revision),
        (Some(later), &before.revision)
    );
    // The later operation's outcome still finds its entry.
    let (result, detail) = pushed(&after);
    let done = OperationState::Succeeded { result };
    let view = OperationView {
        operation: later,
        ..finished(before.store, &web, done, Some(detail))
    };
    assert_eq!(journal.learned(&view).unwrap(), Some(after));
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(entries.top().unwrap().operation, Some(later));
}

#[test]
fn a_removed_object_is_forgotten_by_every_entry_and_equal_entries_merge() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let (web, api) = (installation("web"), installation("api"));
    let changes = [
        used(prod.with(Some(&web), 5, 3)),
        used(prod.with(Some(&web), 5, 4)),
        used(prod.with(Some(&api), 5, 0)),
        Change::Forget(Forgotten::Installation(web.id)),
    ];
    let entries = journal.apply(&changes, true).unwrap().unwrap();
    // Both entries of web lost it and its Revision, and became one.
    assert_eq!(serials(&entries), [3, 2]);
    let merged = entries.serial(2).unwrap();
    assert_eq!((&merged.installation, &merged.revision), (&None, &None));
    assert!(merged.release.is_some(), "the Release belongs to the Store");
    let release = merged.release.as_ref().unwrap().id;
    let entries = journal
        .apply(&[Change::Forget(Forgotten::Release(release))], false)
        .unwrap()
        .unwrap();
    assert!(entries.all().iter().all(|entry| entry.release.is_none()));
    assert_eq!(
        serials(&entries),
        [3, 2],
        "api and the bare Target stay apart"
    );
}

#[test]
fn eviction_never_drops_the_newest_entry_of_a_target() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let (prod, staging) = (Place::new("prod"), Place::new("staging"));
    let web = installation("web");
    let mut changes = vec![used(staging.context.clone())];
    for revision in 1..=40 {
        changes.push(used(prod.with(Some(&web), 1, revision)));
    }
    let entries = journal.apply(&changes, true).unwrap().unwrap();
    assert_eq!(entries.all().len(), CAPACITY);
    let oldest = entries.all().last().unwrap();
    assert_eq!(
        oldest.target,
        target("staging"),
        "a week on prod keeps staging"
    );
    assert_eq!(oldest.serial, 1);
    assert_eq!(entries.top().unwrap().serial, 41);
    let found = entries.newest(|entry| entry.store == staging.context.store);
    assert_eq!(found.map(|entry| entry.serial), Some(1));
}

#[test]
fn a_journal_of_another_project_schema_or_owner_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    journal.create().unwrap();
    let text = std::fs::read_to_string(journal.path()).unwrap();
    let other = Journal::in_root(directory.path(), ProjectId::generate());
    assert!(matches!(
        other.read().unwrap_err(),
        ContextError::ProjectMismatch { .. }
    ));
    std::fs::write(journal.path(), text.replace("schema = 1", "schema = 2")).unwrap();
    let refused = journal.read().unwrap_err().to_string();
    assert!(refused.contains("schema 2 is not supported"), "{refused}");
    std::fs::write(journal.path(), &text).unwrap();
    std::fs::set_permissions(journal.path(), std::fs::Permissions::from_mode(0o666)).unwrap();
    let refused = journal.read().unwrap_err().to_string();
    assert!(refused.contains("others can write it"), "{refused}");
}

#[test]
fn two_writers_lose_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    journal.create().unwrap();
    let places: Vec<Place> = (0..8)
        .map(|index| Place::new(&format!("r{index}")))
        .collect();
    std::thread::scope(|scope| {
        for place in &places {
            let journal = journal.clone();
            scope.spawn(move || {
                journal
                    .apply(&[used(place.context.clone())], false)
                    .unwrap();
            });
        }
    });
    let entries = journal.read().unwrap().unwrap();
    let mut found = serials(&entries);
    found.sort_unstable();
    assert_eq!(found, (1..=8).collect::<Vec<u32>>());
}

/// A finished operation of `installation`, with what it made.
fn finished(
    store: StoreId,
    installation: &InstallationAt,
    state: OperationState,
    detail: Option<OperationDetail>,
) -> OperationView {
    use vsdeploy_domain::{
        Timestamp,
        operation::{AccessClass, OperationKind, Scope},
    };
    OperationView {
        operation: OperationId::generate(),
        kind: OperationKind::RevisionCreate,
        access: AccessClass::Mutation,
        scope: Scope::installation(store, ProjectId::generate(), installation.id),
        state,
        cancel: None,
        notices: Vec::new(),
        server_version: Version::new("0.8.0").unwrap(),
        accepted_at: Timestamp::from_unix_millis(1),
        finished_at: Some(Timestamp::from_unix_millis(2)),
        installation_name: Some(installation.name.clone()),
        project_name: None,
        detail: detail.map(Box::new),
    }
}

/// The detail of a push that created `revision` for `release`.
fn pushed(context: &Context) -> (OperationResult, OperationDetail) {
    use vsdeploy_domain::Timestamp;
    use vsdeploy_protocol::{RevisionEntry, RevisionSummary};
    let (release, revision) = (
        context.release.clone().unwrap(),
        context.revision.clone().unwrap(),
    );
    let summary = RevisionSummary {
        id: revision.id,
        number: revision.number,
        release: release.id,
        configs: Vec::new(),
        bindings: std::collections::BTreeMap::new(),
        settings: vsdeploy_domain::settings::InstallationSettings::default(),
        derived_from: None,
        copied_from: None,
        created_at: Timestamp::from_unix_millis(2),
        created_by: OperationId::generate(),
    };
    let entry = RevisionEntry {
        revision: summary,
        release_sequence: release.number,
        release_version: release.version,
        active: false,
        prepared: false,
        latest: true,
        has_run: false,
        switched: false,
        trouble: None,
        changes: None,
    };
    (
        OperationResult::Revision(revision.id),
        OperationDetail::RevisionCreated(entry),
    )
}

#[test]
fn whichever_command_learns_an_outcome_records_it_in_the_entry_it_was_sent_with() {
    use vsdeploy_domain::value::Reason;
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let (before, after) = (prod.with(Some(&web), 5, 3), prod.with(Some(&web), 6, 4));
    let (result, detail) = pushed(&after);
    let done = OperationState::Succeeded { result };
    let view = finished(before.store, &web, done.clone(), Some(detail));
    // An operation no entry was sent with moves nothing.
    journal.create().unwrap();
    assert_eq!(journal.learned(&view).unwrap(), None);
    let accepted = Change::Use {
        context: before.clone(),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], false).unwrap();
    // A row of a list has no detail: it says too little to move by.
    let row = OperationView {
        detail: None,
        ..view.clone()
    };
    assert_eq!(journal.learned(&row).unwrap(), Some(before.clone()));
    assert_eq!(serials(&journal.read().unwrap().unwrap()), [1]);
    // The whole view advances the entry, once.
    for _ in 0..2 {
        assert_eq!(journal.learned(&view).unwrap(), Some(after.clone()));
        let entries = journal.read().unwrap().unwrap();
        assert_eq!(serials(&entries), [2, 1]);
        let top = entries.top().unwrap();
        assert_eq!(
            (&top.release, &top.revision),
            (&after.release, &after.revision)
        );
    }
    // A further operation of the same command stays with its entry, also
    // when another terminal chose meanwhile.
    let staging = Place::new("staging");
    let next = OperationId::generate();
    let sent = Change::Sent {
        context: after.clone(),
        operation: next,
    };
    let entries = journal
        .apply(&[used(staging.context.clone()), sent], false)
        .unwrap()
        .unwrap();
    assert_eq!(serials(&entries), [3, 2, 1]);
    assert_eq!(entries.serial(2).unwrap().operation, Some(next));
    // One that failed after it was accepted moves nothing; its outcome is
    // known, so nobody asks for it again.
    let failed = OperationState::Failed {
        phase: None,
        error: Reason::new("no space left").unwrap(),
        remedy: None,
        symptoms: Vec::new(),
    };
    let view = OperationView {
        operation: next,
        ..finished(after.store, &web, failed, None)
    };
    assert_eq!(entries.awaited().collect::<Vec<_>>(), [next]);
    assert_eq!(journal.learned(&view).unwrap(), Some(after.clone()));
    let known = journal.read().unwrap().unwrap();
    assert_eq!(serials(&known), serials(&entries));
    assert_eq!(known.awaited().count(), 0);
}

/// A Prepare removes the version that waited (D66), so the journal must not
/// offer it any more.
#[test]
fn a_prepare_clears_the_version_it_displaced() {
    use vsdeploy_domain::operation::{Prepared, RemovedRevision};
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let context = prod.with(Some(&web), 5, 3);
    let release = context.release.clone().unwrap();
    journal.apply(&[used(context.clone())], true).unwrap();
    let result = OperationResult::Prepared(Prepared {
        plan: vsdeploy_domain::PlanId::generate(),
        created: Vec::new(),
        displaced: Some(RemovedRevision {
            revision: context.revision.clone().unwrap().id,
            number: None,
            release: release.id,
            release_sequence: release.number,
            release_version: release.version.clone(),
            configs: 0,
        }),
    });
    let state = OperationState::Succeeded { result };
    let view = finished(context.store, &web, state, None);
    let accepted = Change::Use {
        context: prod.with(Some(&web), 5, 0),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], true).unwrap();
    journal.learned(&view).unwrap();
    let entries = journal.read().unwrap().unwrap();
    let written = format!("{entries:?}");
    let gone = context.revision.unwrap().id.to_string();
    assert!(!written.contains(&gone), "{written}");
}

#[test]
fn a_removal_never_makes_its_object_current_and_clears_it_everywhere() {
    use vsdeploy_domain::operation::{RemovedInstallation, RemovedRevision};
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let context = prod.with(Some(&web), 5, 3);
    let (release, revision) = (
        context.release.clone().unwrap(),
        context.revision.clone().unwrap(),
    );
    let removed = OperationResult::RevisionRemoved(RemovedRevision {
        revision: revision.id,
        number: None,
        release: release.id,
        release_sequence: release.number,
        release_version: release.version.clone(),
        configs: 0,
    });
    let view = finished(
        context.store,
        &web,
        OperationState::Succeeded { result: removed },
        None,
    );
    let accepted = Change::Use {
        context: context.clone(),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], true).unwrap();
    let ended = journal.learned(&view).unwrap().unwrap();
    assert_eq!(ended, prod.with(Some(&web), 5, 0));
    assert_eq!(
        journal.read().unwrap().unwrap().top().unwrap().revision,
        None
    );
    // The Installation takes what belonged to it.
    let gone = OperationResult::InstallationRemoved(RemovedInstallation {
        installation: web.id,
        name: web.name.clone(),
        revisions: 1,
        resources: 0,
    });
    let from = prod.with(Some(&web), 5, 3);
    let state = OperationState::Succeeded { result: gone };
    let changes = outcome(&from, &finished(from.store, &web, state, None)).unwrap();
    assert_eq!(changes, [Change::Forget(Forgotten::Installation(web.id))]);
    assert_eq!(after(&from, &changes), prod.with(None, 5, 0));
}

/// Learning an outcome again changes nothing: a person who chose the entry
/// the operation was sent from again since keeps it on top, and the answer
/// is still the context the operation ended in.
#[test]
fn an_outcome_learned_again_keeps_a_choice_made_since() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let (before, after) = (prod.with(Some(&web), 5, 3), prod.with(Some(&web), 6, 4));
    let (result, detail) = pushed(&after);
    let done = OperationState::Succeeded { result };
    let view = finished(before.store, &web, done, Some(detail));
    let accepted = Change::Use {
        context: before.clone(),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], true).unwrap();
    assert_eq!(journal.learned(&view).unwrap(), Some(after.clone()));
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(serials(&entries), [2, 1]);
    // The person goes back to the entry the push was sent from.
    let entries = journal.apply(&[Change::Raise(1)], false).unwrap().unwrap();
    assert_eq!(serials(&entries), [1, 2]);
    assert_eq!(journal.learned(&view).unwrap(), Some(after));
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(serials(&entries), [1, 2], "the choice stays on top");
    assert_eq!(entries.top().unwrap().operation, Some(view.operation));
    // An operation sent with the entry again is learned anew.
    let again = Change::Sent {
        context: before,
        operation: OperationId::generate(),
    };
    let entries = journal.apply(&[again], false).unwrap().unwrap();
    assert!(!entries.top().unwrap().learned);
}

/// A removal learned twice changes the journal once: a context another
/// command resolved before the removal and recorded after the first time
/// keeps what it chose; an outcome without its detail stays to be learned.
#[test]
fn a_removal_learned_again_leaves_later_choices_alone() {
    use vsdeploy_domain::operation::RemovedRelease;
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let (web, api) = (installation("web"), installation("api"));
    let sent = prod.with(Some(&web), 5, 3);
    let release = sent.release.clone().unwrap();
    let removed = OperationResult::ReleaseRemoved(RemovedRelease {
        release: release.id,
        sequence: release.number,
        version: release.version.clone(),
        images: 0,
    });
    let view = finished(
        sent.store,
        &web,
        OperationState::Succeeded { result: removed },
        None,
    );
    let accepted = Change::Use {
        context: sent.clone(),
        operation: Some(view.operation),
    };
    journal.apply(&[accepted], true).unwrap();
    assert_eq!(
        journal.learned(&view).unwrap(),
        Some(prod.with(Some(&web), 0, 3))
    );
    let entries = journal.read().unwrap().unwrap();
    assert!(
        entries.all()[0].learned,
        "the removal's entry has it recorded"
    );
    // Another command resolved Release 5 before the removal and records it.
    let later = prod.with(Some(&api), 5, 0);
    journal.apply(&[used(later.clone())], false).unwrap();
    journal.learned(&view).unwrap();
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(
        entries.top().unwrap().context(),
        later,
        "the later choice stays"
    );
}

/// An outcome learned from a row without its detail moves nothing and
/// stays to be learned from the detail later.
#[test]
fn an_outcome_without_its_detail_stays_to_be_learned() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let api = installation("api");
    journal.create().unwrap();
    let before = prod.with(Some(&api), 5, 0);
    let (result, detail) = pushed(&prod.with(Some(&api), 6, 4));
    let mut row = finished(
        before.store,
        &api,
        OperationState::Succeeded { result },
        None,
    );
    let sent = Change::Use {
        context: before.clone(),
        operation: Some(row.operation),
    };
    journal.apply(&[sent], false).unwrap();
    journal.learned(&row).unwrap();
    assert!(!journal.read().unwrap().unwrap().top().unwrap().learned);
    row.detail = Some(Box::new(detail));
    assert_eq!(
        journal.learned(&row).unwrap(),
        Some(prod.with(Some(&api), 6, 4))
    );
}

/// Entries that a removal makes equal merge into the newest, which keeps
/// an operation still to be learned from the one dropped: its outcome
/// is recorded when it is learned.
#[test]
fn a_merge_keeps_an_operation_still_to_be_learned() {
    use vsdeploy_domain::operation::RemovedRevision;
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    let prod = Place::new("prod");
    let web = installation("web");
    let sent = prod.with(Some(&web), 5, 3);
    let (result, detail) = pushed(&prod.with(Some(&web), 5, 4));
    let push = finished(
        sent.store,
        &web,
        OperationState::Succeeded { result },
        Some(detail),
    );
    let accepted = Change::Use {
        context: sent.clone(),
        operation: Some(push.operation),
    };
    // A newer entry without the Revision, then the Revision is removed.
    let newer = prod.with(Some(&web), 5, 0);
    journal.apply(&[accepted, used(newer)], true).unwrap();
    let revision = sent.revision.clone().unwrap();
    let release = sent.release.clone().unwrap();
    let removed = OperationResult::RevisionRemoved(RemovedRevision {
        revision: revision.id,
        number: None,
        release: release.id,
        release_sequence: release.number,
        release_version: release.version.clone(),
        configs: 0,
    });
    let removal = finished(
        sent.store,
        &web,
        OperationState::Succeeded { result: removed },
        None,
    );
    journal
        .apply(
            &[Change::Use {
                context: prod.with(Some(&web), 0, 0),
                operation: Some(removal.operation),
            }],
            false,
        )
        .unwrap();
    journal.learned(&removal).unwrap();
    let entries = journal.read().unwrap().unwrap();
    assert_eq!(
        entries
            .all()
            .iter()
            .filter(|entry| entry.context().same(&prod.with(Some(&web), 5, 0)))
            .count(),
        1,
        "merged"
    );
    assert_eq!(
        journal.learned(&push).unwrap(),
        Some(prod.with(Some(&web), 5, 4)),
        "the push is still learned"
    );
}

/// A command that changed nothing gives the top back, unless somebody chose
/// another context while it ran.
#[test]
fn the_top_goes_back_when_a_command_changed_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let journal = journal(directory.path());
    journal.create().unwrap();
    let prod = Place::new("prod");
    let web = prod.with(Some(&installation("web")), 5, 3);
    let staging = prod.with(Some(&installation("staging")), 5, 1);
    let back = Change::Back {
        from: staging.clone(),
        to: 1,
    };
    journal.apply(&[used(web)], false).unwrap();
    journal.apply(&[used(staging)], false).unwrap();
    let entries = journal
        .apply(std::slice::from_ref(&back), false)
        .unwrap()
        .unwrap();
    assert_eq!(serials(&entries), [1, 2]);
    // The top is somebody else's choice now.
    let other = Place::new("staging").context;
    let entries = journal.apply(&[used(other), back], false);
    assert_eq!(serials(&entries.unwrap().unwrap()), [3, 1, 2]);
}
