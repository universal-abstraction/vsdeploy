use super::{schema::STARTED, testing::*, *};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};
use vsdeploy_domain::{
    ProjectId, Reason, ReleaseId, ReleaseSequence, RevisionId,
    change::ChangedObject,
    installation::Selection,
    operation::{Operation, OperationKind, OperationResult, OperationState, Promoted},
    payload::Payload,
    release::Release,
};

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn commit_new(store: &mut Store, operation: &Operation) {
    let mut tx = store.write().unwrap();
    operations::insert(&mut tx, operation).unwrap();
    tx.commit().unwrap();
}

#[test]
fn init_creates_a_private_store_and_open_reads_its_identity() {
    let fixture = Fixture::new();
    let root = fixture.store.root().path().to_path_buf();
    assert_eq!(
        root,
        fixture
            .home
            .path()
            .join(".local/share/vsdeploy/stores/main")
    );
    for dir in [
        "",
        "payloads",
        "payloads/sources",
        "payloads/configs",
        "logs",
        "tmp",
    ] {
        assert_eq!(mode(&root.join(dir)), 0o700, "{dir}");
    }
    assert_eq!(mode(&root.join("store.sqlite3")), 0o600);
    assert_eq!(fixture.info().backend, BackendKind::PodmanQuadlet);
    assert_eq!(fixture.info().created_at, at(1));
    let again = Store::open(&fixture.stores(), &name()).unwrap();
    assert_eq!(again.info(), fixture.info());
    // The text Stores since 0.8.0 hold: another spelling would not open them.
    let recorded: String = again
        .read()
        .unwrap()
        .query_row("SELECT backend FROM store", (), |row| row.get(0))
        .unwrap();
    assert_eq!(recorded, "PodmanQuadlet");
    assert_eq!(fixture.stores().names().unwrap(), [name()]);
}

#[test]
fn init_refuses_an_existing_name_and_open_an_unknown_one() {
    let fixture = Fixture::new();
    let stores = fixture.stores();
    let error = Store::init(&stores, &name(), BackendKind::PodmanQuadlet, at(2)).unwrap_err();
    assert!(matches!(error, StoreError::Exists(_)), "{error}");
    let other = StoreName::new("other").unwrap();
    assert!(matches!(
        Store::open(&stores, &other),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn a_store_is_listed_only_under_a_valid_name() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.stores().path().join(".init-x-1")).unwrap();
    std::fs::create_dir(fixture.stores().path().join("Not-A-Name")).unwrap();
    assert_eq!(fixture.stores().names().unwrap(), [name()]);
    let empty = tempfile::tempdir().unwrap();
    let left = StoresDir::of_home(empty.path()).names().unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn open_refuses_a_store_directory_others_can_read() {
    let fixture = Fixture::new();
    let root = fixture.store.root().path();
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o750)).unwrap();
    let error = Store::open(&fixture.stores(), &name()).err().unwrap();
    assert!(matches!(error, StoreError::Unsafe { .. }), "{error}");
}

#[test]
fn open_refuses_another_schema_with_both_numbers() {
    let fixture = Fixture::new();
    for (found, after) in [
        (10, "Store schema 10, this server needs 17"),
        (
            18,
            "Store schema 18, this server needs 17: a newer vsd-server updated it, \
             install that version or a later one",
        ),
    ] {
        fixture
            .store
            .db
            .pragma_update(None, "user_version", found)
            .unwrap();
        let error = Store::open(&fixture.stores(), &name()).err().unwrap();
        assert_eq!(error.to_string(), after);
    }
}

/// A Store of a build between two releases gets what came after it: each
/// change has a number of its own.
#[test]
fn a_store_of_an_unreleased_schema_gets_the_later_changes() {
    let fixture = Fixture::new();
    fixture
        .store
        .db
        .execute_batch(
            "DROP TABLE execs;
             DROP INDEX operations_chain;
             DROP INDEX operations_failed_promote;
             DROP INDEX operations_prepared;
             DROP INDEX operations_removed;
             ALTER TABLE operations DROP COLUMN chain;
             ALTER TABLE operations DROP COLUMN chain_first;
             ALTER TABLE operations DROP COLUMN notices;
             PRAGMA user_version = 15",
        )
        .unwrap();
    let store = Store::open(&fixture.stores(), &name()).unwrap();
    store.db.prepare("SELECT id FROM execs").unwrap();
    let columns = "SELECT chain, chain_first, notices FROM operations";
    store.db.prepare(columns).unwrap();
}

/// A process of this server that still runs when a newer one migrates the
/// Store must not write into a schema it does not know.
#[test]
fn a_write_after_a_newer_server_migrated_the_store_is_refused() {
    let mut fixture = Fixture::new();
    let operation = publish(&fixture.info());
    let newer = Connection::open(fixture.store.root().database()).unwrap();
    newer
        .pragma_update(None, "user_version", SCHEMA + 1)
        .unwrap();
    let error = fixture.store.write().err().unwrap();
    assert!(
        matches!(
            error,
            StoreError::Schema {
                found: 18,
                needed: 17
            }
        ),
        "{error}"
    );
    newer.pragma_update(None, "user_version", SCHEMA).unwrap();
    commit_new(&mut fixture.store, &operation);
}

#[test]
fn connections_use_wal_full_sync_and_foreign_keys() {
    let fixture = Fixture::new();
    let db = &fixture.store.db;
    let text = |pragma: &str| -> String {
        db.pragma_query_value(None, pragma, |row| row.get::<_, rusqlite::types::Value>(0))
            .map(|value| format!("{value:?}"))
            .unwrap()
    };
    assert_eq!(text("journal_mode"), r#"Text("wal")"#);
    assert_eq!(text("synchronous"), "Integer(2)");
    assert_eq!(text("foreign_keys"), "Integer(1)");
}

#[test]
fn an_operation_round_trips_through_its_record() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let mut operation = publish(&info);
    commit_new(&mut fixture.store, &operation);
    let loaded = operations::get(&fixture.store.read().unwrap(), info.id, operation.id()).unwrap();
    assert_eq!(loaded.as_ref(), Some(&operation));

    operation
        .fail(
            Reason::new("build failed").unwrap(),
            None,
            Vec::new(),
            at(30),
        )
        .unwrap();
    let mut tx = fixture.store.write().unwrap();
    operations::save_state(&mut tx, &operation).unwrap();
    tx.commit().unwrap();
    let snapshot = fixture.store.read().unwrap();
    let loaded = operations::get(&snapshot, info.id, operation.id()).unwrap();
    assert_eq!(loaded.as_ref(), Some(&operation));
    let left = operations::unfinished(&snapshot, info.id).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn an_operation_id_is_stored_once() {
    let mut fixture = Fixture::new();
    let operation = publish(&fixture.info());
    commit_new(&mut fixture.store, &operation);
    let mut tx = fixture.store.write().unwrap();
    let error = operations::insert(&mut tx, &operation).unwrap_err();
    assert!(matches!(error, StoreError::OperationExists(id) if id == operation.id()));
}

#[test]
fn one_unfinished_operation_per_installation_but_cancel_reaches_it() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let installation = installed(&mut fixture, "main");
    let other = installed(&mut fixture, "other");
    let mut running = start(&info, installation);
    commit_new(&mut fixture.store, &running);

    let mut tx = fixture.store.write().unwrap();
    let error = operations::insert(&mut tx, &start(&info, installation)).unwrap_err();
    assert!(
        matches!(error, StoreError::Busy(id) if id == installation),
        "{error}"
    );
    operations::insert(&mut tx, &cancel(&info, &running)).unwrap();
    operations::insert(&mut tx, &start(&info, other)).unwrap();
    tx.commit().unwrap();

    running.interrupt(at(40)).unwrap();
    let mut tx = fixture.store.write().unwrap();
    operations::save_state(&mut tx, &running).unwrap();
    operations::insert(&mut tx, &start(&info, installation)).unwrap();
    tx.commit().unwrap();
}

#[test]
fn a_finished_outcome_is_never_overwritten() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let mut operation = publish(&info);
    commit_new(&mut fixture.store, &operation);
    let mut first = operation.clone();
    first.interrupt(at(30)).unwrap();
    let mut tx = fixture.store.write().unwrap();
    operations::save_state(&mut tx, &first).unwrap();
    tx.commit().unwrap();

    operation.mark_unknown(at(31)).unwrap();
    let mut tx = fixture.store.write().unwrap();
    let error = operations::save_state(&mut tx, &operation).unwrap_err();
    assert!(matches!(error, StoreError::Finished(_)));
}

#[test]
fn a_record_that_does_not_restore_is_refused_on_load() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let operation = publish(&info);
    commit_new(&mut fixture.store, &operation);
    // Damage that the foreign keys would refuse, as a corrupted file has it.
    let db = &fixture.store.db;
    db.pragma_update(None, "foreign_keys", false).unwrap();
    for (column, value) in [
        ("kind", "Cancel"),
        (
            "state",
            r#"{"Running":{"phase":{"Removal":"RemovingData"}}}"#,
        ),
        ("installation_id", "123e4567-e89b-42d3-a456-426614174000"),
        ("access", "Unknown"),
    ] {
        let db = &fixture.store.db;
        let original: String = db
            .query_row(
                &format!("SELECT ifnull({column}, '') FROM operations"),
                (),
                |row| row.get(0),
            )
            .unwrap();
        db.execute(&format!("UPDATE operations SET {column} = ?1"), [value])
            .unwrap();
        let error = operations::get(&fixture.store.read().unwrap(), info.id, operation.id());
        assert!(matches!(error, Err(StoreError::Record { .. })), "{column}");
        let original = (!original.is_empty()).then_some(original);
        db.execute(&format!("UPDATE operations SET {column} = ?1"), [original])
            .unwrap();
    }
    assert!(operations::get(&fixture.store.read().unwrap(), info.id, operation.id()).is_ok());
}

fn published(fixture: &mut Fixture, sequence: u64) -> Release {
    let info = fixture.info();
    let operation = publish(&info);
    let release = release(sequence, &operation);
    let mut tx = fixture.store.write().unwrap();
    operations::insert(&mut tx, &operation).unwrap();
    if projects::get(&tx, PROJECT).unwrap().is_none() {
        projects::insert(&mut tx, &registration()).unwrap();
    }
    testing::insert_release(&mut tx, &release).unwrap();
    tx.commit().unwrap();
    release
}

#[test]
fn a_release_round_trips_with_its_exact_manifest() {
    let mut fixture = Fixture::new();
    let release = published(&mut fixture, 1);
    let snapshot = fixture.store.read().unwrap();
    let loaded = releases::get(&snapshot, release.id()).unwrap().unwrap();
    assert_eq!(loaded.definition(), release.definition());
    assert_eq!(loaded.definition().manifest_bytes(), MANIFEST.as_bytes());
    assert_eq!(loaded.artifacts(), release.artifacts());
    assert_eq!(loaded.source(), release.source());
    assert_eq!(loaded.package(), release.package());
    assert_eq!(loaded.created_by(), release.created_by());
    assert_eq!(
        projects::get(&snapshot, PROJECT).unwrap(),
        Some(registration())
    );
}

/// D35: the newest Release number a Project gave is stored with it, and two
/// Projects of one Store number their Releases independently.
#[test]
fn a_project_keeps_its_own_release_numbering() {
    let mut fixture = Fixture::new();
    published(&mut fixture, 1);
    let mut tx = fixture.store.write().unwrap();
    let mut registered = projects::get(&tx, PROJECT).unwrap().unwrap();
    assert_eq!(registered.newest_sequence(), ReleaseSequence::FIRST);
    assert_eq!(registered.number_next().unwrap(), ReleaseSequence::new(2));
    projects::save_numbering(&mut tx, &registered).unwrap();
    let other = vsdeploy_domain::release::ProjectRegistration::new(
        ProjectId::generate(),
        "other".parse().unwrap(),
        at(6),
    );
    projects::insert(&mut tx, &other).unwrap();
    tx.commit().unwrap();
    let snapshot = fixture.store.read().unwrap();
    let again = projects::get(&snapshot, PROJECT).unwrap().unwrap();
    assert_eq!(again.newest_sequence(), ReleaseSequence::new(2));
    let second = projects::get(&snapshot, other.project_id())
        .unwrap()
        .unwrap();
    assert_eq!(second.newest_sequence(), ReleaseSequence::FIRST);
}

#[test]
fn a_stored_manifest_is_checked_again_on_load() {
    let mut fixture = Fixture::new();
    let release = published(&mut fixture, 1);
    let broken = MANIFEST.replace("[services.app]\n", "");
    fixture
        .store
        .db
        .execute("UPDATE releases SET manifest = ?1", [broken.as_bytes()])
        .unwrap();
    let error = releases::get(&fixture.store.read().unwrap(), release.id()).unwrap_err();
    assert!(matches!(error, StoreError::Record { .. }), "{error}");
}

#[test]
fn releases_page_newest_first_and_delete_with_their_artifacts() {
    let mut fixture = Fixture::new();
    let ids: Vec<_> = (1..=3).map(|n| published(&mut fixture, n).id()).collect();
    let snapshot = fixture.store.read().unwrap();
    let page = |before, limit| -> Vec<ReleaseId> {
        releases::page(&snapshot, PROJECT, before, limit)
            .unwrap()
            .iter()
            .map(Release::id)
            .collect()
    };
    assert_eq!(page(None, 2), [ids[2], ids[1]]);
    assert_eq!(page(Some(ReleaseSequence::new(2)), 10), [ids[0]]);
    assert!(
        releases::page(&snapshot, ProjectId::generate(), None, 10)
            .unwrap()
            .is_empty()
    );
    drop(snapshot);

    let release = releases::get(&fixture.store.read().unwrap(), ids[1])
        .unwrap()
        .unwrap();
    let mut tx = fixture.store.write().unwrap();
    releases::delete(&mut tx, &release, release.created_by()).unwrap();
    tx.commit().unwrap();
    let snapshot = fixture.store.read().unwrap();
    assert!(releases::get(&snapshot, ids[1]).unwrap().is_none());
    let artifacts: i64 = snapshot
        .query_row("SELECT count(*) FROM release_artifacts", (), |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(artifacts, 2);
    drop(snapshot);
    // The content stays recorded while a Release references it (D22).
    let mut tx = fixture.store.write().unwrap();
    assert_eq!(images::delete_unreferenced(&mut tx).unwrap(), 0);
    for id in [ids[0], ids[2]] {
        let release = releases::get(&tx, id).unwrap().unwrap();
        releases::delete(&mut tx, &release, release.created_by()).unwrap();
    }
    assert_eq!(images::delete_unreferenced(&mut tx).unwrap(), 1);
    assert!(images::all(&tx).unwrap().is_empty());
    tx.commit().unwrap();
}

#[test]
fn a_release_needs_its_project_and_creating_operation() {
    let mut fixture = Fixture::new();
    let operation = publish(&fixture.info());
    let mut tx = fixture.store.write().unwrap();
    let error = releases::insert(&mut tx, &release(1, &operation)).unwrap_err();
    assert!(matches!(error, StoreError::Database(_)), "{error}");
}

#[test]
fn a_transaction_appends_object_changes_before_its_operation_once() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let mut operation = publish(&info);
    commit_new(&mut fixture.store, &operation);
    let release = release(1, &operation);
    operation
        .fail(Reason::new("x").unwrap(), None, Vec::new(), at(30))
        .unwrap();

    let mut tx = fixture.store.write().unwrap();
    operations::save_state(&mut tx, &operation).unwrap();
    projects::insert(&mut tx, &registration()).unwrap();
    testing::insert_release(&mut tx, &release).unwrap();
    tx.changed(
        PROJECT,
        ChangedObject::Release(release.id()),
        operation.id(),
    );
    tx.commit().unwrap();

    let page = changes::page(&fixture.store.read().unwrap(), PROJECT, 0, 500).unwrap();
    let objects: Vec<_> = page.iter().map(|record| record.object).collect();
    assert_eq!(
        objects,
        [
            ChangedObject::Operation(operation.id()),
            ChangedObject::Release(release.id()),
            ChangedObject::Operation(operation.id()),
        ]
    );
    assert!(page.iter().all(|record| record.operation == operation.id()));
    assert!(page.is_sorted_by_key(|record| record.position));
}

#[test]
fn changes_page_by_project_and_cursor_and_vanish_with_a_rollback() {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    for _ in 0..3 {
        commit_new(&mut fixture.store, &publish(&info));
    }
    let mut tx = fixture.store.write().unwrap();
    operations::insert(&mut tx, &publish(&info)).unwrap();
    drop(tx);

    let snapshot = fixture.store.read().unwrap();
    let first = changes::page(&snapshot, PROJECT, 0, 2).unwrap();
    assert_eq!(first.len(), 2);
    let rest = changes::page(&snapshot, PROJECT, first[1].position, 2).unwrap();
    assert_eq!(rest.len(), 1);
    let left = changes::page(&snapshot, PROJECT, rest[0].position, 2).unwrap();
    assert!(left.is_empty(), "{left:?}");
    let left = changes::page(&snapshot, ProjectId::generate(), 0, 2).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn put_content_is_checked_and_stored_under_its_digest() {
    use super::content::IncomingWriter;
    use vsdeploy_domain::payload::Content;
    let mut fixture = Fixture::new();
    let root = fixture.store.root().clone();
    let data = b"source archive bytes";
    let archive = Content::SourceArchive(Payload::of(data).unwrap());
    let mut writer = IncomingWriter::create(&root, archive).unwrap();
    assert_eq!(mode(&root.incoming()), 0o700);
    writer.write(&data[..6]).unwrap();
    writer.write(&data[6..]).unwrap();
    writer.store(&mut fixture.store).unwrap();
    let digest = archive.payload().digest();
    let mut stored = Vec::new();
    std::io::Read::read_to_end(
        &mut payloads::open_source(&root, digest).unwrap(),
        &mut stored,
    )
    .unwrap();
    assert_eq!(stored, data);
    assert_eq!(mode(&root.source(digest)), 0o400);
    assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);

    // A configuration set is private and belongs to one Installation.
    let installation = vsdeploy_domain::InstallationId::generate();
    let set = Content::ConfigSet {
        installation,
        payload: Payload::of(b"set").unwrap(),
    };
    let mut writer = IncomingWriter::create(&root, set).unwrap();
    writer.write(b"set").unwrap();
    writer.store(&mut fixture.store).unwrap();
    let path = root.set(installation, set.payload().digest());
    assert_eq!(mode(&path), 0o600);
    assert_eq!(std::fs::read(&path).unwrap(), b"set");
}

/// Content put again is stored once and gets a new age, so the collection
/// keeps it for the submission that follows (D28).
#[test]
fn content_put_again_renews_its_age_and_leaves_no_file_behind() {
    use super::content::IncomingWriter;
    use vsdeploy_domain::payload::Content;
    let mut fixture = Fixture::new();
    let root = fixture.store.root().clone();
    let archive = Content::SourceArchive(Payload::of(b"archive").unwrap());
    crate::store::testing::put(&mut fixture.store, archive, b"archive");
    let path = root.content(&archive);
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
    std::fs::File::open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let mut again = IncomingWriter::create(&root, archive).unwrap();
    again.write(b"archive").unwrap();
    again.store(&mut fixture.store).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(modified > old);
    assert_eq!(std::fs::read(&path).unwrap(), b"archive");
    assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);
}

#[test]
fn content_that_differs_from_its_announcement_is_never_stored() {
    use super::content::IncomingWriter;
    use vsdeploy_domain::payload::Content;
    let mut fixture = Fixture::new();
    let root = fixture.store.root().clone();
    let announced = Content::SourceArchive(Payload::of(b"abc").unwrap());
    let cases: [(&[u8], &str); 3] = [
        (b"abcd", "more bytes than announced"),
        (b"ab", "fewer bytes than announced"),
        (b"abd", "SHA-256 differs"),
    ];
    for (data, reason) in cases {
        let mut writer = IncomingWriter::create(&root, announced).unwrap();
        let result = writer
            .write(data)
            .and_then(|()| writer.store(&mut fixture.store));
        assert!(
            matches!(result, Err(StoreError::PayloadMismatch(r)) if r == reason),
            "{reason}"
        );
        assert!(!root.content(&announced).exists());
        assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);
    }
    // A request that ends early takes its file with it.
    let mut abandoned = IncomingWriter::create(&root, announced).unwrap();
    abandoned.write(b"ab").unwrap();
    drop(abandoned);
    assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);
}

/// Where a backup is restored: an account without Stores.
fn another_host() -> (tempfile::TempDir, StoresDir) {
    let home = tempfile::tempdir().unwrap();
    let stores = StoresDir::of_home(home.path());
    (home, stores)
}

/// A Store with one Release, its source payload and one operation log.
fn backed_up() -> (Fixture, Release, PathBuf) {
    let mut fixture = Fixture::new();
    let release = published(&mut fixture, 1);
    let root = fixture.store.root().clone();
    crate::store::testing::put(
        &mut fixture.store,
        vsdeploy_domain::payload::Content::SourceArchive(Payload::of(b"archive").unwrap()),
        b"archive",
    );
    let mut log = logs::OperationLog::open(&root, release.created_by()).unwrap();
    log.line("built");
    let target = fixture.home.path().join("main.backup");
    let summary = fixture.store.backup(&target).unwrap();
    assert_eq!(summary.store, fixture.info().id);
    assert_eq!(summary.members, 3);
    (fixture, release, target)
}

#[test]
fn a_backup_restores_as_the_same_store_under_a_new_name() {
    let (fixture, release, target) = backed_up();
    assert_eq!(mode(&target), 0o600);
    let copy = StoreName::new("copy").unwrap();
    let (_home, stores) = another_host();
    let info = Store::restore(&stores, &copy, &target).unwrap();
    assert_eq!(info, fixture.info());
    let restored = Store::open(&stores, &copy).unwrap();
    let loaded = releases::get(&restored.read().unwrap(), release.id()).unwrap();
    assert_eq!(loaded.unwrap().definition(), release.definition());
    let root = restored.root();
    assert_eq!(mode(&root.source(release.package())), 0o400);
    let log = std::fs::read_to_string(root.log(release.created_by())).unwrap();
    assert!(log.ends_with(" built\n"));
    assert_eq!(stores.names().unwrap(), [copy]);
}

/// A restored Store has the ID of the original, by which the backend names
/// what runs: two of them would stop each other's services.
#[test]
fn a_backup_is_not_restored_next_to_its_original() {
    let (fixture, _, target) = backed_up();
    let copy = StoreName::new("copy").unwrap();
    let stores = fixture.stores();
    let error = Store::restore(&stores, &copy, &target).unwrap_err();
    assert!(
        matches!(&error, StoreError::SameStore { name: original, .. } if *original == name()),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(stores.path()).unwrap().count(), 1);
    // Another Store is no obstacle, nor is an original that is damaged.
    let another = StoreName::new("another").unwrap();
    Store::init(&stores, &another, BackendKind::PodmanQuadlet, at(2)).unwrap();
    std::fs::write(fixture.store.root().database(), b"damaged").unwrap();
    Store::restore(&stores, &copy, &target).unwrap();
}

/// Neither of two restores at once sees the other before it has its name.
#[test]
fn of_two_restores_at_once_one_makes_the_store() {
    let (_fixture, _, target) = backed_up();
    let (_home, stores) = another_host();
    let restored: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..8)
            .map(|n| {
                let (stores, target) = (&stores, &target);
                scope.spawn(move || {
                    let copy = StoreName::new(format!("copy-{n}")).unwrap();
                    Store::restore(stores, &copy, target)
                })
            })
            .collect();
        running.into_iter().map(|it| it.join().unwrap()).collect()
    });
    assert_eq!(restored.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(
        restored
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|error| matches!(error, StoreError::SameStore { .. }))
    );
    assert_eq!(stores.names().unwrap().len(), 1);
}

#[test]
fn backup_and_restore_never_replace_what_exists() {
    let (fixture, _, target) = backed_up();
    assert!(fixture.store.backup(&target).is_err());
    let partial = PathBuf::from(format!("{}.partial", target.display()));
    assert!(!partial.exists(), "a failed backup leaves nothing behind");
    let error = Store::restore(&fixture.stores(), &name(), &target).unwrap_err();
    assert!(matches!(error, StoreError::Exists(_)), "{error}");

    // The unfinished file of another backup is not this one's to remove.
    let other = fixture.home.path().join("other.backup");
    let foreign = fixture.home.path().join("other.backup.partial");
    std::fs::write(&foreign, b"another").unwrap();
    assert!(fixture.store.backup(&other).is_err());
    assert_eq!(std::fs::read(&foreign).unwrap(), b"another");
}

/// A running operation appends to its log while the backup reads it.
#[test]
fn a_backup_taken_while_an_operation_logs_restores() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (fixture, release, _) = backed_up();
    let root = fixture.store.root().clone();
    let operation = release.created_by();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut log = logs::OperationLog::open(&root, operation).unwrap();
            while !done.load(Ordering::Relaxed) {
                log.line("still building");
            }
        });
        let results: Vec<_> = (0..10)
            .map(|n| {
                let target = fixture.home.path().join(format!("{n}.backup"));
                let copy = StoreName::new(format!("copy-{n}")).unwrap();
                let (_home, stores) = another_host();
                fixture
                    .store
                    .backup(&target)
                    .and_then(|_| Store::restore(&stores, &copy, &target))
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        for result in results {
            assert_eq!(result.unwrap(), fixture.info());
        }
    });
}

/// A restore would refuse the archive, so the backup says it first.
#[test]
fn a_store_with_a_damaged_payload_is_not_backed_up() {
    let (fixture, release, _) = backed_up();
    let source = fixture.store.root().source(release.package());
    std::fs::remove_file(&source).unwrap();
    std::fs::write(&source, b"damaged").unwrap();
    let target = fixture.home.path().join("second.backup");
    let error = fixture.store.backup(&target).unwrap_err();
    assert!(
        error.to_string().contains("does not match its digest"),
        "{error}"
    );
    assert!(!target.exists());
}

#[test]
fn a_damaged_backup_is_refused_and_leaves_no_store() {
    let (fixture, _, target) = backed_up();
    let mut bytes = std::fs::read(&target).unwrap();
    let at = bytes
        .windows(7)
        .rposition(|window| window == b"archive")
        .unwrap();
    bytes[at] = b'X';
    let damaged = fixture.home.path().join("damaged.backup");
    std::fs::write(&damaged, bytes).unwrap();
    let copy = StoreName::new("copy").unwrap();
    let error = Store::restore(&fixture.stores(), &copy, &damaged).unwrap_err();
    assert!(matches!(error, StoreError::Record { .. }), "{error}");
    assert_eq!(fixture.stores().names().unwrap(), [name()]);
    let leftovers: Vec<_> = std::fs::read_dir(fixture.stores().path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
}

/// Make each file older than the grace period of collection.
fn older_than_grace(paths: &[PathBuf], now: std::time::SystemTime) {
    let past = now - super::content::GRACE - std::time::Duration::from_mins(1);
    for path in paths {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
}

/// D28: collection removes old content nothing refers to and keeps content a
/// Release refers to, content younger than the grace period, and files that
/// are not content.
#[test]
fn collection_removes_only_old_content_nothing_refers_to() {
    use super::content::{Collected, collect};
    use vsdeploy_domain::{InstallationId, payload::Content};
    let mut fixture = Fixture::new();
    let release = published(&mut fixture, 1);
    let installation = installed(&mut fixture, "main");
    let root = fixture.store.root().clone();
    let source = |bytes: &[u8]| Content::SourceArchive(Payload::of(bytes).unwrap());
    let set = |installation, bytes: &[u8]| Content::ConfigSet {
        installation,
        payload: Payload::of(bytes).unwrap(),
    };
    let released = source(b"archive");
    assert_eq!(released.payload().digest(), release.package());
    let (unused, fresh) = (source(b"unused"), source(b"fresh"));
    let dropped = set(installation, b"dropped");
    let elsewhere = set(InstallationId::generate(), b"elsewhere");
    for (content, bytes) in [
        (released, &b"archive"[..]),
        (unused, b"unused"),
        (fresh, b"fresh"),
        (dropped, b"dropped"),
        (elsewhere, b"elsewhere"),
    ] {
        put(&mut fixture.store, content, bytes);
    }
    let abandoned = root.incoming().join("left-by-a-killed-session.part");
    std::fs::write(&abandoned, b"partial").unwrap();
    let notes = root.sources().join("notes");
    std::fs::write(&notes, b"not content").unwrap();
    let now = std::time::SystemTime::now();
    let mut old: Vec<PathBuf> = [released, unused, dropped, elsewhere]
        .iter()
        .map(|content| root.content(content))
        .collect();
    old.extend([abandoned.clone(), notes.clone()]);
    older_than_grace(&old, now);

    let collected = collect(&mut fixture.store, now).unwrap();
    let expected = Collected {
        incoming: 1,
        sources: 1,
        sets: 2,
        staging: 0,
    };
    assert_eq!(collected, expected);
    for kept in [released, fresh] {
        assert!(root.content(&kept).is_file(), "{kept:?}");
    }
    for gone in [unused, dropped, elsewhere] {
        assert!(!root.content(&gone).exists(), "{gone:?}");
    }
    assert!(!abandoned.exists());
    assert!(notes.exists(), "a file that is no content stays");
    let directory = root.content(&elsewhere).parent().unwrap().to_path_buf();
    assert!(!directory.exists(), "an empty Installation directory goes");
    assert_eq!(
        collect(&mut fixture.store, now).unwrap(),
        Collected::default()
    );
}

/// A killed `store backup`, `init` or `restore` leaves a directory with the
/// Store's key or all of its configuration; a session removes it a day later.
#[test]
fn collection_removes_what_a_killed_backup_or_restore_was_building() {
    use super::content::collect;
    let mut fixture = Fixture::new();
    let (tmp, stores) = (fixture.store.root().tmp(), fixture.stores());
    let id = uuid::Uuid::new_v4();
    let killed = [
        tmp.join(format!("backup-{id}")),
        stores.path().join(format!(".init-main-{id}")),
        stores.path().join(format!(".restore-copy-{id}")),
    ];
    let foreign = [
        tmp.join("backup-by-hand"),
        tmp.join(id.to_string()),
        stores.path().join(".restore-notes"),
    ];
    for path in killed.iter().chain(&foreign) {
        std::fs::create_dir(path).unwrap();
        std::fs::write(path.join("secret"), b"x").unwrap();
    }
    let now = std::time::SystemTime::now();
    assert_eq!(collect(&mut fixture.store, now).unwrap().staging, 0);
    older_than_grace(&killed, now);
    older_than_grace(&foreign, now);
    assert_eq!(collect(&mut fixture.store, now).unwrap().staging, 3);
    assert!(killed.iter().all(|path| !path.exists()));
    assert!(foreign.iter().all(|path| path.exists()));
    assert!(fixture.store.root().path().exists());
}

/// A finished operation as a row; the clock of all of them stands still, so
/// only the order they were stored in tells which came later.
fn finished(db: &Connection, of: InstallationId, kind: OperationKind, state: &OperationState) {
    let project = PROJECT.to_string();
    db.execute(
        "INSERT INTO operations (id, project_id, installation_id, kind, access, request_digest, \
         request, state, server_version, accepted_at, finished_at) \
         VALUES (?1, ?2, ?3, ?4, 'Mutation', '', '{}', ?5, '0.9.0', 1, 1)",
        (
            OperationId::generate().to_string(),
            project,
            of.to_string(),
            encoding::variant("operation", &kind).unwrap(),
            encoding::to_json("operation", state).unwrap(),
        ),
    )
    .unwrap();
}

fn made_run(kind: OperationKind, revision: RevisionId) -> OperationState {
    let selection = Selection::new(revision, vsdeploy_domain::PlanId::generate());
    let result = if kind == OperationKind::Promote {
        OperationResult::Promoted(Promoted {
            selection,
            effects: vsdeploy_domain::effect::Effects::default(),
        })
    } else {
        OperationResult::Selection(selection)
    };
    OperationState::Succeeded { result }
}

/// The index knows the kinds that start a Revision and where an outcome
/// names it; the domain does too, and both must say the same.
#[test]
fn the_revisions_that_ran_come_newest_first_from_every_kind_of_start() {
    use OperationKind::{Check, Prepare, Promote, Restart, Start, Stop};
    let mut fixture = Fixture::new();
    let web = installed(&mut fixture, "web");
    let other = installed(&mut fixture, "other");
    let db = &fixture.store.db;
    let ids: Vec<_> = (0..5).map(|_| RevisionId::generate()).collect();
    let failed = OperationState::Failed {
        symptoms: Vec::new(),
        phase: None,
        error: Reason::new("no").unwrap(),
        remedy: None,
    };
    finished(db, web, Promote, &made_run(Promote, ids[0]));
    finished(db, web, Promote, &made_run(Promote, ids[1]));
    finished(db, web, Stop, &made_run(Stop, ids[2]));
    finished(db, web, Restart, &made_run(Restart, ids[3]));
    finished(db, web, Start, &made_run(Start, ids[0]));
    finished(db, web, Promote, &failed);
    finished(db, other, Promote, &made_run(Promote, ids[4]));
    assert_eq!(operations::runs(db, web).unwrap(), [ids[0], ids[3], ids[1]]);
    for (at, id) in ids.iter().enumerate() {
        let expected = [0, 1, 3].contains(&at);
        assert_eq!(operations::has_run(db, web, *id).unwrap(), expected, "{at}");
    }
    for kind in [Promote, Start, Restart, Stop, Check, Prepare] {
        let listed = STARTED.contains(&format!("'{kind:?}'"));
        assert_eq!(listed, kind.run_change() == Some(true), "{kind:?}");
    }
}

/// How the database reads the history: a scan of every operation would make
/// each page slower with each deploy.
#[test]
fn a_long_history_is_read_through_its_indexes() {
    let fixture = Fixture::new();
    let plan = |query: &str| -> String {
        let mut statement = fixture
            .store
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap();
        let nothing = vec![rusqlite::types::Null; statement.parameter_count()];
        let rows = statement
            .query_map(rusqlite::params_from_iter(nothing), |row| row.get(3))
            .unwrap();
        rows.collect::<Result<Vec<String>, _>>().unwrap().join("\n")
    };
    let ran = plan(&operations::runs_query());
    assert!(ran.contains("INDEX operations_ran"), "{ran}");
    let one = plan(&operations::has_run_query());
    let seek = "INDEX operations_ran (installation_id=? AND <expr>=?)";
    assert!(one.contains(seek), "{one}");
    let removed = plan(&operations::removed_query());
    let seek = "INDEX operations_removed (<expr>=?)";
    assert!(removed.contains(seek), "{removed}");
    let prepared = plan(&operations::prepared_query());
    let seek = "INDEX operations_prepared (<expr>=?)";
    assert!(prepared.contains(seek), "{prepared}");
    let since = plan(&operations::ran_since_query());
    assert!(
        since.contains("INDEX operations_ran (installation_id=? AND <expr>=? AND rowid>?)"),
        "{since}"
    );
    let troubles = plan(&operations::troubles_query());
    let seek = "INDEX operations_failed_promote (installation_id=?)";
    assert!(troubles.contains(seek), "{troubles}");
    for (of, index) in [
        (true, "operations_installation"),
        (false, "operations_project"),
    ] {
        for steps in [true, false] {
            let page = plan(&operations::page_query(of, steps));
            let wanted = format!("SEARCH operations USING INDEX {index}");
            assert!(page.contains(&wanted), "{page}");
            assert!(!page.contains("TEMP B-TREE"), "{page}");
            assert!(!page.contains("SCAN"), "{page}");
        }
    }
}
