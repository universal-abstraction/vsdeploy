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

fn files(list: &[(&str, &str)]) -> BTreeMap<ConfigName, Vec<u8>> {
    list.iter()
        .map(|(file, text)| (name(file), text.as_bytes().to_vec()))
        .collect()
}

/// What the server has installed as Revision `number`.
fn installed(number: u64, list: &[(&str, &str)]) -> Installed {
    Installed {
        number: Some(RevisionNumber::new(number)),
        files: files(list),
    }
}

/// `config pull` of what is installed.
fn pull(copy: &LocalCopy, server: &Installed) -> Result<Vec<ConfigName>, CopyError> {
    take(copy, server, server, false)
}

fn take(
    copy: &LocalCopy,
    from: &Installed,
    server: &Installed,
    over_edits: bool,
) -> Result<Vec<ConfigName>, CopyError> {
    let taking = Taking {
        files: from.files.clone(),
        whole: true,
        over_edits,
    };
    copy.take(&taking, server)
}

/// The one file of [`pulled`] as Revision 2 has it.
const A1: &[(&str, &str)] = &[("app.env", "A=1\n")];

/// A copy with the file of Revision 2, which is installed.
fn pulled(root: &Path) -> LocalCopy {
    let copy = copy(root);
    pull(&copy, &installed(2, A1)).unwrap();
    copy
}

fn edits(copy: &LocalCopy, server: &Installed) -> Vec<ConfigName> {
    copy.look(server).unwrap().unwrap().edits()
}

fn state(copy: &LocalCopy) -> CopyState {
    copy.load().unwrap().unwrap()
}

#[test]
fn a_copy_keeps_private_files_and_its_state_under_the_installations_name() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    assert_eq!(copy.load().unwrap(), None);
    assert_eq!(copy.read().unwrap(), files(&[]));
    edit(&copy, "app.env", b"TOKEN=1\n");
    assert_eq!(
        copy.path(&name("app.env")),
        root.path().join(".vsd/config/box/main/web/app.env")
    );
    assert_eq!(mode(&copy.path(&name("app.env"))), 0o600);
    assert_eq!(mode(copy.directory()), 0o700);
    assert_eq!(mode(&root.path().join(".vsd/config")), 0o700);
    let state = CopyState {
        installed: digests(&copy.read().unwrap()),
        ..CopyState::new(copy.installation())
    };
    save(&copy, &state);
    let file = root.path().join(".vsd/config/box/main/web.toml");
    assert_eq!(mode(&file), 0o600);
    assert_eq!(copy.load().unwrap(), Some(state));
    fs::remove_file(copy.path(&name("app.env"))).unwrap();
    assert_eq!(copy.read().unwrap(), files(&[]));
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
    let state = CopyState::new(InstallationId::generate());
    // An Installation that had this name before left its copy here.
    save(&copy, &state);
    let foreign = copy.load().unwrap_err();
    assert!(matches!(foreign, CopyError::Foreign { found, .. } if found == state.installation));
    let text = foreign.to_string();
    assert!(text.contains("which had this name before"), "{text}");
    let file = root.path().join(".vsd/config/box/main/web.toml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("schema = 7"), "{text}");
    fs::write(&file, text.replace("schema = 7", "schema = 5")).unwrap();
    let refused = copy.load().unwrap_err().to_string();
    assert!(refused.contains("schema 5 is not supported"), "{refused}");
}

/// The edits of a person who comes from vsd 0.9 are still edits, also those
/// that were pushed and never deployed: only what is installed counts (D67).
#[test]
fn the_state_of_vsd_0_9_is_read() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let write_state = |base: u64, text: &str| {
        let state = format!(
            "schema = 6\ninstallation = \"{}\"\nrelease = \"{}\"\nchoices = 1\nbase = {base}\n\n\
             [pushed]\n\"app.env\" = \"{}\"\n",
            copy.installation(),
            vsdeploy_domain::ReleaseId::generate(),
            Digest::of(text.as_bytes()),
        );
        fs::write(&copy.state, state).unwrap();
    };
    let server = installed(2, A1);
    write_state(2, "A=1\n");
    assert_eq!(edits(&copy, &server), []);
    edit(&copy, "app.env", b"A=2\n");
    assert_eq!(edits(&copy, &server), [name("app.env")]);
    // Pushed as Revision 3, which was never deployed.
    write_state(3, "A=2\n");
    assert_eq!(edits(&copy, &server), [name("app.env")]);
    copy.refresh(&server).unwrap();
    assert_eq!(copy.read().unwrap(), files(&[("app.env", "A=2\n")]));
    // It was deployed: nothing is left to send.
    write_state(3, "A=2\n");
    let deployed = installed(3, &[("app.env", "A=2\n")]);
    assert_eq!(edits(&copy, &deployed), []);
    copy.refresh(&deployed).unwrap();
    let text = fs::read_to_string(&copy.state).unwrap();
    assert!(text.contains("schema = 7"), "{text}");
}

/// Every way a file here and the installed one can stand to each other.
#[test]
fn each_file_is_compared_with_the_installed_one() {
    let then = [
        ("behind", "1"),
        ("both", "1"),
        ("edited", "1"),
        ("gone", "1"),
        ("removed", "1"),
        ("same", "1"),
        ("same-edit", "1"),
    ];
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    assert_eq!(copy.look(&installed(1, &then)).unwrap(), None, "no copy");
    pull(&copy, &installed(1, &then)).unwrap();
    for file in ["both", "edited", "same-edit"] {
        edit(&copy, file, b"2");
    }
    edit(&copy, "new", b"2");
    fs::remove_file(copy.path(&name("removed"))).unwrap();
    let now = installed(
        2,
        &[
            ("behind", "3"),
            ("both", "3"),
            ("edited", "1"),
            ("elsewhere", "3"),
            ("removed", "1"),
            ("same", "1"),
            ("same-edit", "2"),
        ],
    );
    let edited = [
        (name("edited"), Some(b"2".to_vec())),
        (name("new"), Some(b"2".to_vec())),
        (name("removed"), None),
    ];
    let standing = Standing {
        behind: vec![name("behind"), name("gone")],
        edited: edited.into(),
        conflicts: vec![name("both")],
    };
    assert_eq!(copy.look(&now).unwrap(), Some(standing.clone()));
    // A refresh takes only what has no edit, and a file that was never here
    // is not brought.
    assert_eq!(copy.refresh(&now).unwrap(), Some(standing.clone()));
    let here = [
        ("behind", "3"),
        ("both", "2"),
        ("edited", "2"),
        ("new", "2"),
        ("same", "1"),
        ("same-edit", "2"),
    ];
    assert_eq!(copy.read().unwrap(), files(&here));
    let left = Standing {
        behind: Vec::new(),
        ..standing.clone()
    };
    assert_eq!(copy.look(&now).unwrap(), Some(left));
    let refused = copy.no_conflicts(&standing).unwrap_err().to_string();
    let told = "both was edited here, and changed on web on box/main";
    assert!(refused.starts_with(told), "{refused}");
}

/// Ports of vsd 0.8 that were never sent stop every command that sends or
/// replaces files.
/// The first Revision can be removed before anything ran. Its files are only
/// here then, and nothing takes them away.
#[test]
fn files_of_a_server_without_revisions_stay_and_are_edits() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    pull(&copy, &installed(1, A1)).unwrap();
    let standing = copy.refresh(&Installed::default()).unwrap().unwrap();
    assert_eq!(standing.edits(), [name("app.env")]);
    assert_eq!(copy.read().unwrap(), files(A1));
}

#[test]
fn unsent_ports_of_vsd_0_8_are_named() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let server = installed(2, A1);
    write(&copy, &copy.old_settings, b"[ports.web]\nhttp = 1\n");
    let refused = copy.look(&server).unwrap_err().to_string();
    assert!(refused.contains("--port web.http=1"), "{refused}");
    copy.refresh(&server).unwrap_err();
    pull(&copy, &server).unwrap_err();
    take(&copy, &server, &server, true).unwrap();
    assert!(!copy.old_settings.exists());
}

#[test]
fn a_pull_replaces_the_files_and_removes_those_the_revision_does_not_have() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let newer = installed(3, &[("other.env", "B=1\n")]);
    pull(&copy, &newer).unwrap();
    assert_eq!(copy.read().unwrap(), newer.files);
    assert_eq!(edits(&copy, &newer), []);
}

/// Edits are replaced only when a person says so, and then they are kept
/// beside the files.
#[test]
fn a_pull_over_edits_keeps_what_they_were() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let server = installed(2, A1);
    edit(&copy, "app.env", b"A=mine\n");
    let refused = pull(&copy, &server).unwrap_err();
    assert!(
        matches!(&refused, CopyError::Edited { files, .. } if *files == [name("app.env")]),
        "{refused}"
    );
    assert_eq!(copy.read().unwrap(), files(&[("app.env", "A=mine\n")]));
    assert_eq!(
        take(&copy, &server, &server, true).unwrap(),
        [name("app.env")]
    );
    assert_eq!(copy.read().unwrap(), server.files);
    let kept = copy.before(&name("app.env"));
    assert_eq!(fs::read(&kept).unwrap(), b"A=mine\n");
    assert_eq!(mode(&kept), 0o600);
    // One file alone, whatever the others are.
    edit(&copy, "other.env", b"B=mine\n");
    let one = Taking {
        files: files(&[("app.env", "A=0\n")]),
        whole: false,
        over_edits: false,
    };
    assert_eq!(copy.take(&one, &server).unwrap(), []);
    assert_eq!(edits(&copy, &server), [name("app.env"), name("other.env")]);
}

/// The files of an earlier Revision, or examples, are edits of what is
/// installed: the next command does not take them back.
#[test]
fn what_is_taken_and_not_installed_is_an_edit() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let (server, earlier) = (installed(2, A1), installed(1, &[("app.env", "A=0\n")]));
    take(&copy, &earlier, &server, false).unwrap();
    copy.refresh(&server).unwrap();
    assert_eq!(copy.read().unwrap(), earlier.files);
    assert_eq!(edits(&copy, &server), [name("app.env")]);
}

/// The text an editor saves over a file another command replaced meanwhile
/// was made from the old one: it must not pass for an edit of the new one.
#[test]
fn a_file_replaced_while_it_was_open_is_a_conflict() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let app = name("app.env");
    let opened = copy.opened(&app).unwrap();
    let newer = installed(3, &[("app.env", "A=2\n")]);
    copy.refresh(&newer).unwrap();
    edit(&copy, "app.env", b"A=1\nMINE=1\n");
    let refused = copy.closed(&opened).unwrap_err();
    assert!(
        matches!(&refused, CopyError::ReplacedWhileEdited { file, .. } if *file == app),
        "{refused}"
    );
    assert_eq!(
        copy.look(&newer).unwrap().unwrap().conflicts,
        std::slice::from_ref(&app)
    );
    // Closed without a change, or with nothing replaced, there is none.
    take(&copy, &newer, &newer, true).unwrap();
    let opened = copy.opened(&app).unwrap();
    edit(&copy, "app.env", b"A=3\n");
    copy.closed(&opened).unwrap();
    assert_eq!(edits(&copy, &newer), [app]);
}

/// The same before anything was installed: the file came to the server while
/// the editor was open.
#[test]
fn a_first_version_installed_while_a_file_was_open_is_a_conflict() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    let (app, nothing) = (name("app.env"), Installed::default());
    copy.start(&app, b"A=example\n", &nothing).unwrap();
    let opened = copy.opened(&app).unwrap();
    let first = installed(1, A1);
    take(&copy, &first, &first, true).unwrap();
    edit(&copy, "app.env", b"A=mine\n");
    let refused = copy.closed(&opened).unwrap_err();
    assert!(
        matches!(&refused, CopyError::ReplacedWhileEdited { .. }),
        "{refused}"
    );
    assert_eq!(copy.look(&first).unwrap().unwrap().conflicts, [app]);
}

/// A file deleted here is an edit: a pull does not bring it back unasked.
#[test]
fn a_pull_does_not_undo_a_deletion_without_a_word() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let server = installed(2, A1);
    fs::remove_file(copy.path(&name("app.env"))).unwrap();
    let refused = pull(&copy, &server).unwrap_err();
    assert!(
        matches!(&refused, CopyError::Edited { files, .. } if *files == [name("app.env")]),
        "{refused}"
    );
    assert_eq!(copy.read().unwrap(), files(&[]));
    // There is no text of it to keep.
    assert_eq!(take(&copy, &server, &server, true).unwrap(), []);
    assert_eq!(copy.read().unwrap(), server.files);
    assert!(!copy.before(&name("app.env")).exists());
}

/// Only the file edited since keeps what it was compared with before.
#[test]
fn a_finished_pull_records_the_files_it_replaced() {
    let root = tempfile::tempdir().unwrap();
    let copy = copy(root.path());
    let both = |a, b| files(&[("a", a), ("b", b)]);
    let of = |number, files| Installed {
        number: Some(RevisionNumber::new(number)),
        files,
    };
    pull(&copy, &of(2, both("1", "1"))).unwrap();
    let newer = of(3, both("2", "2"));
    let becomes = CopyState {
        installed: digests(&newer.files),
        ..state(&copy)
    };
    let (older, before) = (copy.read().unwrap(), copy.state_bytes().unwrap());
    let text = copy.text(&becomes).unwrap();
    let left = Replacement::new(&older, before.as_deref(), &newer.files, text).unwrap();
    write(&copy, &copy.replacement, &left.encode().unwrap());
    edit(&copy, "a", b"mine");
    let standing = copy.look(&of(4, both("2", "3"))).unwrap().unwrap();
    assert_eq!(standing.conflicts, [name("a")]);
    assert_eq!(standing.behind, [name("b")]);
}

/// A pull changes nothing before it has the copy's lock, and looks for edits
/// again under it: two pulls never leave the files of one Revision with the
/// state of another, and an edit made while a pull downloaded is never
/// replaced.
#[test]
fn a_pull_replaces_the_copy_only_under_its_lock() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let before = copy.read().unwrap();
    let newer = installed(4, &[("other.env", "B=1\n")]);
    let pull = |copy: &LocalCopy, over_edits: bool| {
        let (copy, newer) = (copy.clone(), newer.clone());
        std::thread::spawn(move || take(&copy, &newer, &newer, over_edits))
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
    assert!(matches!(refused, CopyError::Edited { .. }), "{refused}");
    assert_eq!(copy.read().unwrap(), files(&[("app.env", "A=edited\n")]));
    assert_eq!(state(&copy).installed, digests(&before));

    // `--discard-local` replaces the copy as a whole, once it has the lock.
    let lock = copy.lock().unwrap();
    let waiting = pull(&copy, true);
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    assert!(copy.read().unwrap().contains_key(&name("app.env")));
    drop(lock);
    waiting.join().unwrap().unwrap();
    assert_eq!(copy.read().unwrap(), newer.files);
    assert_eq!(edits(&copy, &newer), []);
}

#[test]
fn the_copy_of_another_installation_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    assert!(copy.of(copy.installation()).is_ok());
    let refused = copy.of(InstallationId::generate()).unwrap_err();
    assert!(
        matches!(refused, CopyError::OtherInstallation { .. }),
        "{refused}"
    );
}

/// A pull in another terminal is one step for whoever looks at the copy:
/// half of it never shows as edits, and what a killed command
/// left unfinished is no config of the copy.
#[test]
fn an_unfinished_change_never_shows_as_a_local_one() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let (_, left) = copy.staging().unwrap().file(b"x").unwrap().keep().unwrap();
    assert!(left.starts_with(root.path().join(".vsd/tmp")));
    assert_eq!(edits(&copy, &installed(2, A1)), []);
    assert!(!left.exists(), "swept by the next command");

    let lock = copy.lock().unwrap();
    let newer = installed(3, &[("app.env", "A=2\n")]);
    lock.write_files(&newer.files).unwrap();
    let looking = {
        let (copy, newer) = (copy.clone(), newer.clone());
        std::thread::spawn(move || copy.look(&newer))
    };
    crate::testing::wait_for_a_waiter(&copy.state.with_extension("lock"));
    let mut state = copy.recorded().unwrap().unwrap();
    state.installed = digests(&newer.files);
    lock.store(&state).unwrap();
    drop(lock);
    let seen = looking.join().unwrap().unwrap();
    assert_eq!(seen, Some(Standing::default()));
}

/// What a failed pull wrote is put back: files it added go, files it
/// replaced or removed come back, so the
/// copy shows no change of its own and a retry is not refused.
#[test]
fn a_failed_pull_puts_the_copy_back() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    edit(&copy, "old.env", b"O=1\n");
    let mut state = state(&copy);
    state.installed = digests(&copy.read().unwrap());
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
    assert_eq!(copy.load().unwrap(), Some(state));
}

/// A pull whose state write fails after its new state file replaced the
/// old one (the directory could not be synced) puts the state back with the
/// files: reopened, the copy is the clean copy it was, and a
/// pull without `--discard-local` works; without a state before, none is
/// left.
#[test]
fn a_pull_that_fails_after_its_state_was_replaced_puts_the_state_back() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let (files, state) = (copy.read().unwrap(), state(&copy));
    let newer = installed(4, &[("other.env", "B=1\n")]);
    private_files::faults::fail_after_rename(&copy.state);
    let error = pull(&copy, &newer).unwrap_err();
    assert!(error.to_string().contains("injected"), "{error}");
    let target: Target = "box/main".parse().unwrap();
    let reopened = LocalCopy::in_root(root.path(), &target, copy.installation(), copy.name());
    assert_eq!(reopened.read().unwrap(), files);
    assert_eq!(reopened.load().unwrap(), Some(state), "as it was");
    pull(&reopened, &newer).unwrap();
    assert_eq!(reopened.read().unwrap(), newer.files);
    assert_eq!(edits(&reopened, &newer), []);

    // A first pull into a copy without a state file leaves none.
    let root = tempfile::tempdir().unwrap();
    let fresh = self::copy(root.path());
    private_files::faults::fail_after_rename(&fresh.state);
    pull(&fresh, &newer).unwrap_err();
    assert_eq!(fresh.load().unwrap(), None);
    assert_eq!(fresh.read().unwrap(), BTreeMap::new());
}

/// A pull stopped at any point (a killed process, a lost power supply) is
/// finished by the next command, whichever it is, and never shows as a
/// change nobody made. What a person edited meanwhile stays.
#[test]
fn a_pull_stopped_at_any_point_is_finished_by_the_next_command() {
    let newer = installed(4, &[("app.env", "A=2\n"), ("new.env", "N=1\n")]);
    // How many of the steps were done: two files, a removal, the state.
    for done in 0..=4 {
        let root = tempfile::tempdir().unwrap();
        let copy = copy(root.path());
        let older = installed(2, &[("app.env", "A=1\n"), ("old.env", "O=1\n")]);
        pull(&copy, &older).unwrap();
        let older = older.files;
        let state = CopyState {
            installed: digests(&newer.files),
            ..state(&copy)
        };
        let locked = copy.lock().unwrap();
        let text = copy.text(&state).unwrap();
        let before = copy.state_bytes().unwrap();
        let replacement = Replacement::new(&older, before.as_deref(), &newer.files, text).unwrap();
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
            assert_eq!(copy.load().unwrap(), Some(state), "{done}");
        }
        assert!(edits(&copy, &newer).is_empty(), "{done}");
        assert_eq!(copy.read().unwrap(), newer.files);
        assert!(!copy.replacement.exists());
    }
}

#[test]
fn an_edit_made_after_a_pull_was_stopped_is_kept() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let newer = installed(4, &[("app.env", "A=2\n")]);
    let stop = |copy: &LocalCopy| {
        let state = CopyState {
            installed: digests(&newer.files),
            ..state(copy)
        };
        let (older, before) = (copy.read().unwrap(), copy.state_bytes().unwrap());
        let text = copy.text(&state).unwrap();
        let left = Replacement::new(&older, before.as_deref(), &newer.files, text).unwrap();
        write(copy, &copy.replacement, &left.encode().unwrap());
    };
    stop(&copy);
    edit(&copy, "app.env", b"A=edited\n");
    // It was made on the older file: both ends have a change now.
    let standing = copy.look(&newer).unwrap().unwrap();
    assert_eq!(standing.conflicts, [name("app.env")]);
    assert_eq!(copy.read().unwrap()[&name("app.env")], b"A=edited\n");
    assert!(!copy.replacement.exists());

    // An edit of a file the pull does not change is made on the new files.
    edit(&copy, "app.env", b"A=1\n");
    stop(&copy);
    edit(&copy, "other.env", b"O=1\n");
    let standing = copy.look(&newer).unwrap().unwrap();
    assert_eq!(standing.edits(), [name("other.env")]);
    assert_eq!(state(&copy).installed, digests(&newer.files));
    fs::remove_file(copy.path(&name("other.env"))).unwrap();

    // The files were replaced and the state too: what a person writes then
    // is an edit of the new files, also when it is the old text again.
    let older = copy.read().unwrap();
    stop(&copy);
    let done = fs::read(&copy.replacement).unwrap();
    assert_eq!(edits(&copy, &newer), []);
    write(&copy, &copy.replacement, &done);
    for (file, bytes) in &older {
        fs::write(copy.path(file), bytes).unwrap();
    }
    assert_eq!(state(&copy).installed, digests(&newer.files));
    assert_eq!(copy.read().unwrap(), older);

    // The copy was moved away since: the pull is of no copy any more.
    stop(&copy);
    fs::remove_file(&copy.state).unwrap();
    fs::remove_dir_all(&copy.files).unwrap();
    assert_eq!(copy.load().unwrap(), None);
    assert_eq!(copy.read().unwrap(), files(&[]));
    assert!(!copy.replacement.exists());

    // Damaged, it says what to do and changes nothing.
    write(&copy, &copy.replacement, b"{}\n");
    let refused = copy.load().unwrap_err().to_string();
    assert!(refused.contains("delete this file"), "{refused}");
}

/// An example never replaces a file that is there, also one created after
/// the copy was looked at.
#[test]
fn examples_never_replace_a_file() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let server = installed(2, A1);
    let file = name("editor.env");
    fs::write(copy.path(&file), b"MINE=1\n").unwrap();
    assert!(!copy.start(&file, b"EXAMPLE=1\n", &server).unwrap());
    assert_eq!(fs::read(copy.path(&file)).unwrap(), b"MINE=1\n");
    let new = name("new.env");
    assert!(copy.start(&new, b"EXAMPLE=1\n", &server).unwrap());
    assert_eq!(edits(&copy, &server), [file, new]);
    assert_eq!(mode(&copy.path(&name("new.env"))), 0o600);
}

/// What another account left inside `.vsd/` before it was made private is
/// not followed: a copy directory that is a symbolic link is refused for
/// reading, loading and comparing.
#[test]
fn a_copy_reached_through_a_link_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("app.env"), b"PLANTED=1\n").unwrap();
    fs::remove_dir_all(&copy.files).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), &copy.files).unwrap();
    let refused = copy.read().unwrap_err();
    assert!(refused.to_string().contains("real directory"), "{refused}");
    assert!(copy.look(&installed(2, A1)).is_err());
    // A link higher up, in place of the Store's directory, too.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
    let store = copy.state.parent().unwrap().to_path_buf();
    let moved = root.path().join("moved");
    fs::rename(&store, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &store).unwrap();
    assert!(copy.load().is_err());
    // A directory or a file of the copy others can write: someone who
    // opened it before `.vsd/` was made private could still replace entries.
    let root = tempfile::tempdir().unwrap();
    let copy = pulled(root.path());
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
