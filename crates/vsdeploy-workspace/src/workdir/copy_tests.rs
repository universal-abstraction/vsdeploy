use super::*;
use std::os::unix::fs::PermissionsExt;

fn name(value: &str) -> ConfigName {
    ConfigName::new(value).unwrap()
}

fn copy(root: &Path) -> LocalCopy {
    let target: Target = "box/main".parse().unwrap();
    let web = InstallationName::new("web").unwrap();
    LocalCopy::in_root(root, &target, InstallationId::generate(), &web)
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Write a file of the copy as an editor does: without the copy's lock.
fn edit(copy: &LocalCopy, file: &str, bytes: &[u8]) {
    write(copy, &copy.path(&name(file)), bytes);
}

fn write(copy: &LocalCopy, path: &Path, bytes: &[u8]) {
    private_files::create_dir(&copy.files).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// Make `state` the copy's, as another command that has the lock.
fn save(copy: &LocalCopy, state: &CopyState) {
    copy.lock().unwrap().store(state).unwrap();
}

/// What `config init` does once it has the examples of the Release the
/// copy is settled on, here without examples.
fn settle(copy: &LocalCopy, initial: &CopyState, chosen: Option<ReleaseId>) -> CopyState {
    let release = chosen
        .or_else(|| copy.load().unwrap().map(|state| state.release))
        .unwrap_or(initial.release);
    match copy.start(initial, chosen, release, []).unwrap() {
        Started::Done { state, .. } => state,
        Started::OnRelease(other) => panic!("settled on {other}"),
    }
}

fn base(number: u64, release: ReleaseId) -> Base {
    Base {
        number: RevisionNumber::new(number),
        release,
    }
}

#[test]
fn a_copy_keeps_private_files_and_its_state_under_the_installations_name() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    assert_eq!(copy.load().unwrap(), None);
    assert!(matches!(copy.state().unwrap_err(), CopyError::Missing(_)));
    assert!(copy.read().unwrap().is_empty());
    edit(&copy, "app.env", b"TOKEN=1\n");
    assert_eq!(
        copy.path(&name("app.env")),
        root.path().join(".vsd/config/box/main/web/app.env")
    );
    assert_eq!(mode(&copy.path(&name("app.env"))), 0o600);
    assert_eq!(mode(copy.directory()), 0o700);
    assert_eq!(mode(&root.path().join(".vsd/config")), 0o700);
    let release = ReleaseId::generate();
    let state = CopyState {
        installation: copy.installation(),
        release,
        followed: None,
        choices: 2,
        base: Some(base(3, release)),
        pushed: digests(&copy.read().unwrap()),
        old_settings: None,
    };
    save(&copy, &state);
    let file = root.path().join(".vsd/config/box/main/web.toml");
    assert_eq!(mode(&file), 0o600);
    assert_eq!(copy.load().unwrap(), Some(state));
    fs::remove_file(copy.path(&name("app.env"))).unwrap();
    assert!(copy.read().unwrap().is_empty());
}

#[test]
fn only_regular_files_with_config_names_are_read() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    edit(&copy, "app.env", b"");
    std::os::unix::fs::symlink("/etc/passwd", copy.directory().join("link.env")).unwrap();
    assert!(
        copy.read()
            .unwrap_err()
            .to_string()
            .contains("not a regular file")
    );
    fs::remove_file(copy.directory().join("link.env")).unwrap();
    fs::create_dir(copy.directory().join("nested")).unwrap();
    assert!(copy.read().is_err());
}

#[test]
fn a_state_of_another_schema_or_installation_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    let state = CopyState {
        installation: InstallationId::generate(),
        release: ReleaseId::generate(),
        followed: None,
        choices: 0,
        base: None,
        pushed: BTreeMap::new(),
        old_settings: None,
    };
    // An Installation that had this name before left its copy here.
    save(&copy, &state);
    let foreign = copy.load().unwrap_err();
    assert!(matches!(foreign, CopyError::Foreign { found, .. } if found == state.installation));
    let text = foreign.to_string();
    assert!(text.contains("which had this name before"), "{text}");
    let file = root.path().join(".vsd/config/box/main/web.toml");
    let text = fs::read_to_string(&file).unwrap();
    // The format before `choices` (D1: no reader of an earlier format).
    assert!(text.contains("schema = 6"), "{text}");
    fs::write(&file, text.replace("schema = 6", "schema = 5")).unwrap();
    let refused = copy.load().unwrap_err().to_string();
    assert!(refused.contains("schema 5 is not supported"), "{refused}");
}

#[test]
fn unpushed_changes_name_every_changed_added_or_removed_file() {
    let pushed: BTreeMap<_, _> = [
        (name("a.env"), Digest::of(b"1")),
        (name("b.env"), Digest::of(b"2")),
    ]
    .into();
    let present: BTreeMap<_, _> = [
        (name("a.env"), b"1".to_vec()),
        (name("c.env"), b"3".to_vec()),
    ]
    .into();
    assert_eq!(unpushed(&present, &pushed), [name("b.env"), name("c.env")]);
    let same: BTreeMap<_, _> = [
        (name("a.env"), b"1".to_vec()),
        (name("b.env"), b"2".to_vec()),
    ]
    .into();
    let left = unpushed(&same, &pushed);
    assert!(left.is_empty(), "{left:?}");
}

/// A deploy of the newest Revision must not leave local edits behind (D30):
/// a changed, added or removed file, and a copy moved to
/// another Release than its base's (D31) all count.
#[test]
fn local_changes_cover_files_and_the_release() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    assert!(copy.unpushed().unwrap().is_empty(), "no copy, no changes");
    let (old, new) = (ReleaseId::generate(), ReleaseId::generate());
    let files: BTreeMap<_, _> = [(name("app.env"), b"A=1\n".to_vec())].into();
    copy.replace(&files, base(2, old), false).unwrap();
    assert!(copy.unpushed().unwrap().is_empty());
    edit(&copy, "app.env", b"A=2\n");
    assert_eq!(copy.unpushed().unwrap().files, [name("app.env")]);
    edit(&copy, "app.env", b"A=1\n");
    // Ports of vsd 0.8 that were never sent stop a deploy too.
    write(
        &copy,
        &copy.old_settings,
        "[ports.web]\nhttp = 1\n".as_bytes(),
    );
    let refused = copy.unpushed().unwrap_err().to_string();
    assert!(refused.contains("--port web.http=1"), "{refused}");
    copy.replace(&files, base(2, old), false).unwrap_err();
    copy.replace(&files, base(2, old), true).unwrap();
    assert!(!copy.old_settings.exists());
    // A publish moved the copy to the new Release: that is a change to push.
    let mut state = copy.state().unwrap();
    state.release = new;
    save(&copy, &state);
    let moved = copy.unpushed().unwrap();
    assert!(moved.release && moved.files.is_empty());
    assert_eq!(moved.to_string(), "the Release");
}

/// What a push sent from the copy as it is now, for `release`.
fn sent(copy: &LocalCopy, release: ReleaseId) -> Sent {
    let state = copy.state().unwrap();
    Sent {
        base: state.base.map(|base| base.number),
        release,
        copy: Placement::of(&state),
        files: digests(&copy.read().unwrap()),
    }
}

/// Where the copy is now: what a publish sent now records.
fn at(copy: &LocalCopy) -> Placement {
    Placement::of(&copy.state().unwrap())
}

/// A copy pulled from Revision 2 of `release`, with one file.
fn pulled(root: &Path, release: ReleaseId) -> LocalCopy {
    let copy = copy(root);
    let files: BTreeMap<_, _> = [(name("app.env"), b"A=1\n".to_vec())].into();
    copy.replace(&files, base(2, release), false).unwrap();
    copy
}

/// D33: a push's effect applies only while the copy still stands on the
/// base the push named, and learning it again changes nothing.
#[test]
fn a_copy_stands_on_a_pushed_revision_only_from_the_base_the_push_named() {
    let root = tempfile::tempdir().unwrap();
    let (old, new) = (ReleaseId::generate(), ReleaseId::generate());
    let copy = pulled(root.path(), old);
    edit(&copy, "app.env", b"A=2\n");
    // `config push --release NEW`: the copy moves to it with the outcome.
    let sent = sent(&copy, new);
    let third = RevisionNumber::new(3);
    assert_eq!(copy.pushed(&sent, third).unwrap(), Took::Now);
    let state = copy.state().unwrap();
    assert_eq!(state.base, Some(base(3, new)));
    assert_eq!(state.release, new);
    assert!(copy.unpushed().unwrap().is_empty());
    assert_eq!(copy.pushed(&sent, third).unwrap(), Took::Before);
    assert_eq!(copy.state().unwrap(), state);
    // After a pull the copy stands elsewhere: an earlier push says nothing.
    let files = copy.read().unwrap();
    copy.replace(&files, base(7, new), false).unwrap();
    assert_eq!(copy.pushed(&sent, third).unwrap(), Took::MovedOn);
    assert_eq!(copy.state().unwrap().base, Some(base(7, new)));
    let gone = self::copy(tempfile::tempdir().unwrap().path());
    assert_eq!(gone.pushed(&sent, third).unwrap(), Took::NoCopy);
}

/// A Revision that is removed again takes its base along, not a Release
/// chosen while the command waited for its answer.
#[test]
fn a_removed_revision_leaves_the_release_chosen_since() {
    let (old, new) = (ReleaseId::generate(), ReleaseId::generate());
    let third = RevisionNumber::new(3);
    for chosen in [None, Some(ReleaseId::generate())] {
        let root = tempfile::tempdir().unwrap();
        let copy = pulled(root.path(), old);
        let before = copy.state().unwrap();
        copy.pushed(&sent(&copy, new), third).unwrap();
        if let Some(chosen) = chosen {
            let mut state = copy.state().unwrap();
            state.release = chosen;
            state.choices += 1;
            save(&copy, &state);
        }
        copy.unmade(&before, third).unwrap();
        let state = copy.state().unwrap();
        assert_eq!(state.base, before.base);
        assert_eq!(state.release, chosen.unwrap_or(old));
    }
}

/// The outcome of a push learned late must not undo the Release the copy
/// was put on since: by a publish (the update path) or by a person.
#[test]
fn a_push_learned_late_keeps_the_release_chosen_since() {
    let root = tempfile::tempdir().unwrap();
    let (tenth, eleventh) = (ReleaseId::generate(), ReleaseId::generate());
    let copy = pulled(root.path(), tenth);
    // A push for the copy's own Release is sent and not waited for.
    let waiting = sent(&copy, tenth);
    // A publish moves the copy on; its base is still Revision 2.
    let number = ReleaseSequence::new(11);
    assert_eq!(
        copy.follow(&at(&copy), eleventh, number).unwrap(),
        Took::Now
    );
    assert_eq!(
        copy.pushed(&waiting, RevisionNumber::new(3)).unwrap(),
        Took::Now
    );
    let state = copy.state().unwrap();
    assert_eq!(state.base, Some(base(3, tenth)), "it stands on the push");
    assert_eq!(state.release, eleventh, "the newer Release stays chosen");
    let changes = copy.unpushed().unwrap();
    assert!(
        changes.release && changes.files.is_empty(),
        "and is still to push"
    );
    // The same with a push that named another Release than the copy's.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), tenth);
    let named = sent(&copy, ReleaseId::generate());
    let mut state = copy.state().unwrap();
    state.release = eleventh;
    save(&copy, &state);
    assert_eq!(
        copy.pushed(&named, RevisionNumber::new(3)).unwrap(),
        Took::Now
    );
    assert_eq!(copy.state().unwrap().release, eleventh);
}

/// D31: a publish moves the copy forward only, whatever the order in which
/// outcomes are learned, and never against a person's choice.
#[test]
fn a_publish_moves_a_copy_forward_only_and_never_against_a_choice() {
    let (first, second, third) = (
        ReleaseId::generate(),
        ReleaseId::generate(),
        ReleaseId::generate(),
    );
    let (two, three) = (ReleaseSequence::new(2), ReleaseSequence::new(3));
    // Two publishes sent from Release 1; the later one is learned first.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let from = at(&copy);
    assert_eq!(copy.follow(&from, third, three).unwrap(), Took::Now);
    assert_eq!(copy.follow(&from, second, two).unwrap(), Took::MovedOn);
    assert_eq!(copy.state().unwrap().release, third);
    assert_eq!(copy.follow(&from, third, three).unwrap(), Took::Before);
    // The earlier one learned first: the later one still moves the copy.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let from = at(&copy);
    assert_eq!(copy.follow(&from, second, two).unwrap(), Took::Now);
    assert_eq!(copy.follow(&from, third, three).unwrap(), Took::Now);
    assert_eq!(copy.state().unwrap().release, third);
    // A person put the copy elsewhere after the publish was sent.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let from = at(&copy);
    let chosen = ReleaseId::generate();
    settle(&copy, &copy.state().unwrap(), Some(chosen));
    assert_eq!(copy.follow(&from, third, three).unwrap(), Took::MovedOn);
    assert_eq!(copy.state().unwrap().release, chosen);
    // A pull after a followed publish is a choice too: a publish sent
    // before it leaves the copy, one sent after it moves the copy.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let before = at(&copy);
    assert_eq!(copy.follow(&before, second, two).unwrap(), Took::Now);
    let files = copy.read().unwrap();
    copy.replace(&files, base(4, first), true).unwrap();
    assert_eq!(copy.follow(&before, third, three).unwrap(), Took::MovedOn);
    assert_eq!(copy.follow(&at(&copy), third, three).unwrap(), Took::Now);
    assert_eq!(copy.follow(&before, second, two).unwrap(), Took::MovedOn);
    let gone = self::copy(tempfile::tempdir().unwrap().path());
    assert_eq!(gone.follow(&before, third, three).unwrap(), Took::NoCopy);
    // A publish sent before a choice and numbered after one sent since:
    // the copy stays on what the later publish, sent after the choice,
    // put it on.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let sent_before = at(&copy);
    settle(&copy, &copy.state().unwrap(), Some(ReleaseId::generate()));
    let sent_after = at(&copy);
    assert_eq!(copy.follow(&sent_after, second, two).unwrap(), Took::Now);
    assert_eq!(
        copy.follow(&sent_before, third, three).unwrap(),
        Took::MovedOn
    );
    assert_eq!(copy.state().unwrap().release, second);
}

/// A person who leaves the Release an operation was sent from and comes
/// back to it has chosen it again: an outcome learned after that does not
/// move the copy, neither a publish's nor that of a push for another
/// Release.
#[test]
fn a_release_left_and_chosen_again_is_a_choice_made_since() {
    let (first, other, published) = (
        ReleaseId::generate(),
        ReleaseId::generate(),
        ReleaseId::generate(),
    );
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let from = at(&copy);
    let named = sent(&copy, published);
    settle(&copy, &copy.state().unwrap(), Some(other));
    settle(&copy, &copy.state().unwrap(), Some(first));
    let number = ReleaseSequence::new(2);
    assert_eq!(
        copy.follow(&from, published, number).unwrap(),
        Took::MovedOn
    );
    assert_eq!(copy.state().unwrap().release, first);
    let third = RevisionNumber::new(3);
    assert_eq!(copy.pushed(&named, third).unwrap(), Took::Now);
    let state = copy.state().unwrap();
    assert_eq!(
        state.base,
        Some(base(3, published)),
        "it stands on the push"
    );
    assert_eq!(state.release, first, "the Release chosen again stays");
    // Without a choice since, the push moves the copy to its Release.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), first);
    let named = sent(&copy, published);
    assert_eq!(copy.pushed(&named, third).unwrap(), Took::Now);
    assert_eq!(copy.state().unwrap().release, published);
}

/// An outcome is applied to the copy as it is under the copy's lock: one
/// that waits while another command changes the copy must decide on the
/// changed copy, not on what it would have read before the lock.
#[test]
fn an_outcome_is_applied_to_the_copy_as_it_is_under_its_lock() {
    let root = tempfile::tempdir().unwrap();
    let (first, published, chosen) = (
        ReleaseId::generate(),
        ReleaseId::generate(),
        ReleaseId::generate(),
    );
    let copy = pulled(root.path(), first);
    let lock = copy.lock().unwrap();
    let learner = {
        let copy = copy.clone();
        let from = at(&copy);
        std::thread::spawn(move || copy.follow(&from, published, ReleaseSequence::new(2)))
    };
    // The learner is at the lock now; one that read first has read.
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    let mut state = copy.load().unwrap().unwrap();
    state.release = chosen;
    lock.store(&state).unwrap();
    drop(lock);
    assert_eq!(learner.join().unwrap().unwrap(), Took::MovedOn);
    assert_eq!(copy.state().unwrap().release, chosen, "the choice stays");
    // `config init` ends on the state as it is then, too: it changes the
    // Release it was asked for and keeps what was recorded meanwhile.
    let early = copy.state().unwrap();
    let third = RevisionNumber::new(3);
    assert_eq!(copy.pushed(&sent(&copy, chosen), third).unwrap(), Took::Now);
    let settled = settle(&copy, &early, None);
    assert_eq!(settled.base, Some(base(3, chosen)), "the push's base stays");
    let settled = settle(&copy, &early, Some(first));
    assert_eq!(
        (settled.release, settled.base),
        (first, Some(base(3, chosen)))
    );
}

#[test]
fn a_pull_replaces_the_files_and_removes_those_the_revision_does_not_have() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    edit(&copy, "old.env", b"x");
    let release = ReleaseId::generate();
    let files: BTreeMap<_, _> = [(name("app.env"), b"A=1\n".to_vec())].into();
    copy.replace(&files, base(5, release), false).unwrap();
    assert_eq!(copy.read().unwrap(), files);
}

/// A pull changes nothing before it has the copy's lock, and looks for
/// unpushed changes again under it: two pulls never leave the files of one
/// Revision with the state of another, and an edit made while a pull
/// downloaded is never replaced.
#[test]
fn a_pull_replaces_the_copy_only_under_its_lock() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let before = copy.read().unwrap();
    let newer: BTreeMap<_, _> = [(name("other.env"), b"B=1\n".to_vec())].into();
    let pull = |copy: &LocalCopy, discard_local: bool| {
        let (copy, newer) = (copy.clone(), newer.clone());
        std::thread::spawn(move || copy.replace(&newer, base(4, release), discard_local))
    };

    let lock = copy.lock().unwrap();
    let waiting = pull(&copy, false);
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    assert_eq!(
        copy.read().unwrap(),
        before,
        "nothing written before the lock"
    );
    // An edit made after the pull's first look and before its replace.
    edit(&copy, "app.env", b"A=edited\n");
    drop(lock);
    let refused = waiting.join().unwrap().unwrap_err();
    assert!(matches!(refused, CopyError::Unpushed { .. }), "{refused}");
    assert_eq!(
        fs::read(copy.path(&name("app.env"))).unwrap(),
        b"A=edited\n"
    );
    assert_eq!(copy.state().unwrap().base, Some(base(2, release)));

    // `--discard-local` replaces the copy as a whole, once it has the lock.
    let lock = copy.lock().unwrap();
    let waiting = pull(&copy, true);
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    assert!(copy.read().unwrap().contains_key(&name("app.env")));
    drop(lock);
    waiting.join().unwrap().unwrap();
    assert_eq!(copy.read().unwrap(), newer);
    assert!(copy.unpushed().unwrap().is_empty());
    assert_eq!(copy.state().unwrap().base, Some(base(4, release)));
}

/// A push reads the copy as one version: the snapshot waits for a pull
/// that holds the lock and reads what it left, base and files together.
/// The copy of another Installation is refused.
#[test]
fn a_push_reads_the_copy_under_its_lock_and_only_its_own() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let lock = copy.lock().unwrap();
    let reader = {
        let copy = copy.clone();
        std::thread::spawn(move || copy.snapshot())
    };
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    // What a pull does under the lock: other files and another base.
    let newer: BTreeMap<_, _> = [(name("app.env"), b"A=4\n".to_vec())].into();
    for (file, bytes) in &newer {
        lock.replace_file(&copy.path(file), bytes).unwrap();
    }
    let mut state = copy.state().unwrap();
    state.base = Some(base(4, release));
    state.pushed = digests(&newer);
    lock.store(&state).unwrap();
    drop(lock);
    let snapshot = reader.join().unwrap().unwrap();
    assert_eq!(snapshot.files, newer);
    assert_eq!(snapshot.state.base, Some(base(4, release)));
    assert!(copy.of(copy.installation()).is_ok());
    let other = InstallationId::generate();
    let refused = copy.of(other).unwrap_err();
    assert!(
        matches!(refused, CopyError::OtherInstallation { .. }),
        "{refused}"
    );
    let missing = self::copy(tempfile::tempdir().unwrap().path());
    assert!(matches!(missing.snapshot(), Err(CopyError::Missing(_))));
}

/// A pull in another terminal is one step for whoever looks at the copy:
/// half of it never shows as unpushed changes, and what a killed command
/// left unfinished is no config of the copy.
#[test]
fn an_unfinished_change_never_shows_as_a_local_one() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), ReleaseId::generate());
    let (_, left) = copy.staging().unwrap().file(b"x").unwrap().keep().unwrap();
    assert!(left.starts_with(root.path().join(".vsd/tmp")));
    assert!(copy.unpushed().unwrap().is_empty());
    assert!(!left.exists(), "swept by the next command");

    let lock = copy.lock().unwrap();
    let newer: BTreeMap<_, _> = [(name("app.env"), b"A=2\n".to_vec())].into();
    lock.write_files(&newer).unwrap();
    let looking = {
        let copy = copy.clone();
        std::thread::spawn(move || copy.unpushed())
    };
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    let mut state = copy.state().unwrap();
    state.pushed = digests(&newer);
    lock.store(&state).unwrap();
    drop(lock);
    assert!(looking.join().unwrap().unwrap().is_empty());
}

/// What a failed pull wrote is put back: files it added go, files it
/// replaced or removed come back, so the
/// copy shows no change of its own and a retry is not refused.
#[test]
fn a_failed_pull_puts_the_copy_back() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    edit(&copy, "old.env", b"O=1\n");
    let mut state = copy.state().unwrap();
    state.pushed = digests(&copy.read().unwrap());
    copy.lock().unwrap().store(&state).unwrap();
    let before = copy.read().unwrap();
    let recorded = copy.state_bytes().unwrap();
    // A pull that got as far as some of its files.
    fs::remove_file(copy.path(&name("old.env"))).unwrap();
    edit(&copy, "app.env", b"A=9\n");
    edit(&copy, "new.env", b"N=1\n");
    copy.lock()
        .unwrap()
        .restore(&before, recorded.as_deref())
        .unwrap();
    assert_eq!(copy.read().unwrap(), before);
    assert!(copy.unpushed().unwrap().is_empty());
}

/// A pull whose state write fails after its new state file replaced the
/// old one (the directory could not be synced) puts the state back with the
/// files: reopened, the copy is the clean copy it was, and a
/// pull without `--discard-local` works; without a state before, none is
/// left.
#[test]
fn a_pull_that_fails_after_its_state_was_replaced_puts_the_state_back() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let files = copy.read().unwrap();
    let state = copy.state().unwrap();
    assert!(copy.unpushed().unwrap().is_empty());
    let newer: BTreeMap<_, _> = [(name("other.env"), b"B=1\n".to_vec())].into();
    let pull = |copy: &LocalCopy| copy.replace(&newer, base(4, ReleaseId::generate()), false);
    private_files::faults::fail_after_rename(&copy.state);
    let error = pull(&copy).unwrap_err();
    assert!(error.to_string().contains("injected"), "{error}");
    let target: Target = "box/main".parse().unwrap();
    let reopened = LocalCopy::in_root(root.path(), &target, copy.installation(), copy.name());
    assert_eq!(reopened.read().unwrap(), files);
    let restored = reopened.state().unwrap();
    assert_eq!(restored, state, "base, Release and digests as they were");
    assert!(reopened.unpushed().unwrap().is_empty());
    pull(&reopened).unwrap();
    assert_eq!(reopened.read().unwrap(), newer);
    assert!(reopened.unpushed().unwrap().is_empty());

    // A first pull into a copy without a state file leaves none.
    let root = tempfile::tempdir().unwrap();
    let fresh = self::copy(root.path());
    private_files::faults::fail_after_rename(&fresh.state);
    pull(&fresh).unwrap_err();
    assert_eq!(fresh.load().unwrap(), None);
    assert!(fresh.read().unwrap().is_empty());
}

/// A pull stopped at any point (a killed process, a lost power supply) is
/// finished by the next command, whichever it is, and never shows as a
/// change nobody made. What a person edited meanwhile stays.
#[test]
fn a_pull_stopped_at_any_point_is_finished_by_the_next_command() {
    let release = ReleaseId::generate();
    let newer: BTreeMap<_, _> = [
        (name("app.env"), b"A=2\n".to_vec()),
        (name("new.env"), b"N=1\n".to_vec()),
    ]
    .into();
    // How many of the steps were done: two files, a removal, the state.
    for done in 0..=4 {
        let root = tempfile::tempdir().unwrap();
        let copy = copy(root.path());
        let older: BTreeMap<_, _> = [
            (name("app.env"), b"A=1\n".to_vec()),
            (name("old.env"), b"O=1\n".to_vec()),
        ]
        .into();
        copy.replace(&older, base(2, release), false).unwrap();
        let state = CopyState {
            base: Some(base(4, release)),
            pushed: digests(&newer),
            ..copy.state().unwrap()
        };
        let locked = copy.lock().unwrap();
        let text = copy.text(&state).unwrap();
        let before = copy.state_bytes().unwrap();
        let replacement = Replacement::new(&older, before.as_deref(), &newer, text).unwrap();
        locked
            .replace_file(&copy.replacement, &replacement.encode().unwrap())
            .unwrap();
        let steps = replacement.steps(&older);
        assert_eq!(steps.len(), 3);
        for (file, bytes) in steps.into_iter().take(done) {
            locked.put_back(&copy.path(file), bytes).unwrap();
        }
        if done == 4 {
            locked.store(&state).unwrap();
        }
        drop(locked);

        if done % 2 == 0 {
            assert_eq!(copy.state().unwrap(), state, "{done}");
        }
        assert!(copy.unpushed().unwrap().is_empty(), "{done}");
        assert_eq!(copy.read().unwrap(), newer);
        assert!(!copy.replacement.exists());
    }
}

#[test]
fn an_edit_made_after_a_pull_was_stopped_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let newer: BTreeMap<_, _> = [(name("app.env"), b"A=2\n".to_vec())].into();
    let stop = |copy: &LocalCopy| {
        let state = CopyState {
            base: Some(base(4, release)),
            pushed: digests(&newer),
            ..copy.state().unwrap()
        };
        let (older, before) = (copy.read().unwrap(), copy.state_bytes().unwrap());
        let text = copy.text(&state).unwrap();
        let left = Replacement::new(&older, before.as_deref(), &newer, text).unwrap();
        write(copy, &copy.replacement, &left.encode().unwrap());
    };
    stop(&copy);
    edit(&copy, "app.env", b"A=edited\n");
    assert_eq!(copy.unpushed().unwrap().files, [name("app.env")]);
    // It was made on the older file: a push of it is refused as stale.
    assert_eq!(copy.state().unwrap().base, Some(base(2, release)));
    assert_eq!(copy.read().unwrap()[&name("app.env")], b"A=edited\n");
    assert!(!copy.replacement.exists());

    // An edit of a file the pull does not change is made on the new base.
    stop(&copy);
    edit(&copy, "other.env", b"O=1\n");
    assert_eq!(copy.unpushed().unwrap().files, [name("other.env")]);
    assert_eq!(copy.state().unwrap().base, Some(base(4, release)));
    fs::remove_file(copy.path(&name("other.env"))).unwrap();

    // The files were replaced and the state too: what a person writes then
    // is an edit of the new files, also when it is the old text again.
    let older = copy.read().unwrap();
    stop(&copy);
    let done = fs::read(&copy.replacement).unwrap();
    assert!(copy.unpushed().unwrap().is_empty());
    write(&copy, &copy.replacement, &done);
    for (file, bytes) in &older {
        fs::write(copy.path(file), bytes).unwrap();
    }
    assert_eq!(copy.state().unwrap().base, Some(base(4, release)));
    assert_eq!(copy.read().unwrap(), older);

    // The copy was moved away since: the pull is of no copy any more.
    stop(&copy);
    fs::remove_file(&copy.state).unwrap();
    fs::remove_dir_all(&copy.files).unwrap();
    assert_eq!(copy.load().unwrap(), None);
    assert!(copy.read().unwrap().is_empty());
    assert!(!copy.replacement.exists());

    // Damaged, it says what to do and changes nothing.
    write(&copy, &copy.replacement, b"{}\n");
    let refused = copy.load().unwrap_err().to_string();
    assert!(refused.contains("delete this file"), "{refused}");
}

/// A copy without a state yet, the state `config init` starts it with for
/// Release A, and the examples of A and of B.
struct Init {
    _root: tempfile::TempDir,
    copy: LocalCopy,
    initial: CopyState,
    of_a: Vec<(ConfigName, Vec<u8>)>,
    of_b: Vec<(ConfigName, Vec<u8>)>,
}
impl Init {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let copy = copy(root.path());
        let initial = CopyState {
            installation: copy.installation(),
            release: ReleaseId::generate(),
            followed: None,
            choices: 0,
            base: None,
            pushed: BTreeMap::new(),
            old_settings: None,
        };
        let example = |file: &str, bytes: &[u8]| (name(file), bytes.to_vec());
        Self {
            _root: root,
            copy,
            initial,
            of_a: vec![
                example("app.env", b"A=example\n"),
                example("only-a.env", b"X=1\n"),
            ],
            of_b: vec![
                example("app.env", b"A=example\n"),
                example("only-b.env", b"Y=1\n"),
            ],
        }
    }

    fn start(
        &self,
        chosen: Option<ReleaseId>,
        release: ReleaseId,
        examples: &[(ConfigName, Vec<u8>)],
    ) -> std::thread::JoinHandle<Result<Started, CopyError>> {
        let (copy, initial, files) = (self.copy.clone(), self.initial.clone(), examples.to_vec());
        std::thread::spawn(move || {
            copy.start(
                &initial,
                chosen,
                release,
                files.iter().map(|(n, b)| (n, b.as_slice())),
            )
        })
    }
}

/// `config init` writes examples only into a copy of their Release: when a
/// pull put the copy on Release B while A's examples were fetched, nothing
/// is written and B is named; with B's examples the copy is completed, its
/// files and the pull's base kept.
#[test]
fn init_writes_examples_only_into_a_copy_of_their_release() {
    let init = Init::new();
    let (copy, a, b) = (&init.copy, init.initial.release, ReleaseId::generate());
    // At init's lock, a pull of a Revision of B holds the lock and writes
    // the copy; an edit follows it.
    let lock = copy.lock().unwrap();
    let waiting = init.start(None, a, &init.of_a);
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    let revision: BTreeMap<_, _> = [(name("app.env"), b"A=pulled\n".to_vec())].into();
    for (file, bytes) in &revision {
        lock.replace_file(&copy.path(file), bytes).unwrap();
    }
    lock.store(&CopyState {
        release: b,
        base: Some(base(2, b)),
        pushed: digests(&revision),
        ..init.initial.clone()
    })
    .unwrap();
    edit(copy, "app.env", b"A=edited\n");
    drop(lock);
    assert_eq!(waiting.join().unwrap().unwrap(), Started::OnRelease(b));
    assert!(!copy.path(&name("only-a.env")).exists(), "no example of A");

    let done = init.start(None, b, &init.of_b).join().unwrap().unwrap();
    let Started::Done { state, written } = done else {
        panic!("{done:?}");
    };
    assert_eq!(written, vec![name("only-b.env")]);
    assert_eq!((state.release, state.base), (b, Some(base(2, b))));
    assert_eq!(
        fs::read(copy.path(&name("app.env"))).unwrap(),
        b"A=edited\n"
    );
    assert!(!copy.path(&name("only-a.env")).exists());
}

/// A person's choice of a Release moves an existing copy and completes it
/// with that Release's examples; files the copy has stay.
#[test]
fn init_with_a_chosen_release_moves_the_copy() {
    let init = Init::new();
    let (copy, a, b) = (&init.copy, init.initial.release, ReleaseId::generate());
    edit(copy, "app.env", b"A=edited\n");
    copy.lock()
        .unwrap()
        .store(&CopyState {
            release: b,
            ..init.initial.clone()
        })
        .unwrap();
    let chosen = init.start(Some(a), a, &init.of_a).join().unwrap().unwrap();
    let Started::Done { state, written } = chosen else {
        panic!("{chosen:?}");
    };
    assert_eq!((state.release, state.choices), (a, 1));
    assert_eq!(written, vec![name("only-a.env")]);
    assert_eq!(
        fs::read(copy.path(&name("app.env"))).unwrap(),
        b"A=edited\n"
    );
}

/// An example never replaces a file that is there, also one created after
/// the copy was looked at.
#[test]
fn examples_never_replace_a_file() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let file = name("editor.env");
    fs::write(copy.path(&file), b"MINE=1\n").unwrap();
    assert!(
        !copy
            .lock()
            .unwrap()
            .create_file(&copy.path(&file), b"EXAMPLE=1\n")
            .unwrap()
    );
    assert_eq!(fs::read(copy.path(&file)).unwrap(), b"MINE=1\n");
    assert!(
        copy.lock()
            .unwrap()
            .create_file(&copy.path(&name("new.env")), b"EXAMPLE=1\n")
            .unwrap()
    );
    assert_eq!(mode(&copy.path(&name("new.env"))), 0o600);
}

/// What another account left inside `.vsd/` before it was made private is
/// not followed: a copy directory that is a symbolic link is refused for
/// reading, loading and pushing.
#[test]
fn a_copy_reached_through_a_link_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let release = ReleaseId::generate();
    let copy = pulled(root.path(), release);
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("app.env"), b"PLANTED=1\n").unwrap();
    fs::remove_dir_all(&copy.files).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), &copy.files).unwrap();
    let refused = copy.read().unwrap_err();
    assert!(refused.to_string().contains("real directory"), "{refused}");
    assert!(copy.snapshot().is_err());
    // A link higher up, in place of the Store's directory, too.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), release);
    let store = copy.state.parent().unwrap().to_path_buf();
    let moved = root.path().join("moved");
    fs::rename(&store, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &store).unwrap();
    assert!(copy.load().is_err());
    // A directory or a file of the copy others can write: someone who
    // opened it before `.vsd/` was made private could still replace entries.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path(), release);
    let set =
        |path: &Path, bits| fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    set(&copy.files, 0o770);
    let refused = copy.read().unwrap_err();
    assert!(
        refused.to_string().contains("others can write"),
        "{refused}"
    );
    set(&copy.files, 0o700);
    let file = copy.path(&name("app.env"));
    set(&file, 0o620);
    assert!(copy.read().is_err());
    set(&file, 0o600);
    copy.read().unwrap();
}
