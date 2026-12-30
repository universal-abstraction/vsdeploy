//! What 0.8.0 wrote stays readable (D1): its Store migrates and every record
//! of it loads, and every JSON column means the same after a read and a write.
//! A field that was renamed or dropped fails here also when it is optional and
//! would otherwise read as absent without a word.
#![allow(
    clippy::disallowed_types,
    reason = "the test compares the JSON text of 0.8.0 with what the typed model writes"
)]
use super::{testing::*, *};
use serde::{Serialize, de::DeserializeOwned};
use vsdeploy_domain::{
    change::ChangedObject,
    check::CheckResult,
    effect::Effects,
    installation::{Attention, Lifecycle},
    manifest::{ProjectManifest, ResourceSpec},
    operation::{CancelRequest, OperationRequest, OperationState},
    plan::{ServicePlan, Strategy},
    resource::ResourceState,
    settings::InstallationSettings,
};

/// The versions with a fixture, and the schema of their Stores.
const RELEASED: [(&str, i64); 2] = [("0.8.0", 11), ("0.9.0", 14)];

type Services = std::collections::BTreeMap<vsdeploy_domain::LogicalName, ServicePlan>;

fn column<T: rusqlite::types::FromSql>(db: &Connection, query: &str) -> Vec<T> {
    let mut statement = db.prepare(query).unwrap();
    let rows = statement.query_map((), |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn count(db: &Connection, table: &str) -> i64 {
    column(db, &format!("SELECT count(*) FROM {table}"))[0]
}

/// What the fields hold that 0.8.0 did not have: nothing.
fn added() -> [(&'static str, &'static str, serde_json::Value); 13] {
    use serde_json::json;
    let no_change = || json!({"change": [], "file": null, "seen": null});
    [
        ("/InstallationCreate", "settings", no_change()),
        ("/RevisionCreate", "allow_rolled_back", json!(false)),
        ("/RevisionCreate", "input", no_change()),
        ("/Succeeded/result/Prepared", "displaced", json!(null)),
        ("/RevisionRemove", "prepared", json!(false)),
        ("/RevisionRemove", "unswitched", json!(false)),
        ("/Prepare", "allow_rolled_back", json!(false)),
        ("/Failed", "remedy", json!(null)),
        ("/Failed", "symptoms", json!([])),
        ("/Succeeded/result/RevisionRemoved", "number", json!(null)),
        ("", "symptoms", json!([])),
        ("", "connections", json!({})),
        ("", "aliases", json!({})),
    ]
}

/// `value` read as a `T` and written again is `value`, besides [`added`]
/// fields; a stored push had whole settings, which its Revision keeps, where
/// it says now what to change.
fn unchanged<T: Serialize + DeserializeOwned>(column: &str, value: &serde_json::Value) {
    let read: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("{column} of 0.8.0 is not readable: {error}: {value}"));
    let mut written = serde_json::to_value(&read).unwrap();
    for (place, field, nothing) in added() {
        let object = written.pointer_mut(place).and_then(|v| v.as_object_mut());
        if let Some(found) = object.and_then(|object| object.remove(field)) {
            assert_eq!(found, nothing, "{column}: {place}/{field}");
        }
    }
    let mut value = value.clone();
    if let Some(push) = value.pointer_mut("/RevisionCreate") {
        let push = push.as_object_mut().unwrap();
        push.remove("settings").unwrap();
    }
    assert_eq!(written, value, "{column} of 0.8.0 changed its meaning");
}

/// Check one value of `column`, a JSON column named `table.column`; `false`
/// for a column this does not know.
fn check(column: &str, value: &serde_json::Value) -> bool {
    match column {
        "changes.object" => unchanged::<ChangedObject>(column, value),
        // Its form changed with D40; the runs and the outcome stay.
        "checks.result" => {
            let result: CheckResult = serde_json::from_value(value.clone()).unwrap();
            let runs = value["runs"].as_array().unwrap();
            assert_eq!(result.runs().len(), runs.len());
            for (run, old) in result.runs().iter().zip(runs) {
                let run = serde_json::to_value(run).unwrap();
                for (field, old) in old.as_object().unwrap() {
                    assert_eq!(&run[field], old, "{column}: {field}");
                }
            }
        }
        "installations.attention" => unchanged::<Attention>(column, value),
        "installations.lifecycle" => unchanged::<Lifecycle>(column, value),
        "operations.cancel" => unchanged::<CancelRequest>(column, value),
        "operations.request" => unchanged::<OperationRequest>(column, value),
        "operations.state" => unchanged::<OperationState>(column, value),
        "plans.effects" => unchanged::<Effects>(column, value),
        "plans.services" => unchanged::<Services>(column, value),
        "plans.strategy" => unchanged::<Strategy>(column, value),
        "resources.spec" => unchanged::<ResourceSpec>(column, value),
        "resources.state" => unchanged::<ResourceState>(column, value),
        "revisions.settings" => unchanged::<InstallationSettings>(column, value),
        _ => return false,
    }
    true
}

/// It gains the table of check runs, and its negative Check reads with the
/// default name of its check (D40).
#[test]
fn a_store_of_080_migrates_forward_and_keeps_its_checks() {
    let (_home, stores) = store_of_080();
    let database = stores.root(&name()).database();
    let version = |db: &Connection| schema::version(db).unwrap();
    assert_eq!(version(&Connection::open(database).unwrap()), 11);
    let store = Store::open(&stores, &name()).unwrap();
    assert_eq!(version(&store.db), SCHEMA);
    let results: Vec<CheckResult> = column::<String>(&store.db, "SELECT result FROM checks")
        .iter()
        .map(|result| serde_json::from_str(result).unwrap())
        .collect();
    let failed: Vec<_> = results.iter().filter(|result| !result.passed()).collect();
    assert_eq!(failed.len(), 1, "the fixture has one negative Check");
    assert_eq!(failed[0].reason().unwrap().as_str(), "app exited with 1");
    assert!(
        results
            .iter()
            .all(|result| result.declared().len() == result.runs().len())
    );
    assert_eq!(count(&store.db, "check_runs"), 0);
}

/// Operations of the Store need a nullable `project_id`; the rows keep their
/// order, which pages and the change stream continue by, and the tables are
/// those of a new Store.
#[test]
fn a_migrated_store_keeps_the_order_of_its_rows_and_equals_a_new_one() {
    let ordered = |db: &Connection| {
        ["operations", "changes"].map(|table| {
            let query = format!("SELECT rowid || ' ' || project_id FROM {table} ORDER BY rowid");
            column::<String>(db, &query)
        })
    };
    let tables = |db: &Connection| {
        column::<String>(
            db,
            "SELECT name || ': ' || sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name",
        )
    };
    for (version, schema) in RELEASED {
        let (_home, stores) = store_of(version);
        let old = Connection::open(stores.root(&name()).database()).unwrap();
        assert_eq!(schema::version(&old).unwrap(), schema);
        let before = ordered(&old);
        assert!(before.iter().all(|rows| !rows.is_empty()));
        let store = Store::open(&stores, &name()).unwrap();
        assert_eq!(ordered(&store.db), before);
        assert_eq!(tables(&store.db), tables(&Fixture::new().store.db));
    }
}

/// Looking at a Store, and copying it before an upgrade, leaves it to the
/// server that wrote it (D42).
#[test]
fn a_store_of_080_is_shown_and_backed_up_as_it_is() {
    let (home, stores) = store_of_080();
    let found = FoundStore::open(&stores, &name()).unwrap();
    assert_eq!(found.schema().unwrap(), 11);
    let backup = home.path().join("backup.tar");
    found.backup(&backup).unwrap();
    let findings =
        crate::host::store_findings(&stores, &name(), FoundStore::open(&stores, &name()));
    let detail = findings[0].detail.as_str();
    assert!(findings[0].ok, "{detail}");
    assert!(
        detail.ends_with("schema 11; the next session updates it to 18"),
        "{detail}"
    );
    assert_eq!(found.schema().unwrap(), 11);
    let mut archive = tar::Archive::new(std::fs::File::open(&backup).unwrap());
    let manifest = archive.entries().unwrap().next().unwrap().unwrap();
    let manifest: serde_json::Value = serde_json::from_reader(manifest).unwrap();
    assert_eq!(manifest["schema"], 11);
    let copy = StoreName::new("copy").unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let elsewhere = StoresDir::of_home(elsewhere.path());
    let info = Store::restore(&elsewhere, &copy, &backup).unwrap();
    assert_eq!(info, found.info());
    let copy = FoundStore::open(&elsewhere, &copy).unwrap();
    assert_eq!(i64::from(copy.schema().unwrap()), SCHEMA);
}

#[test]
fn every_record_of_a_released_store_loads_through_its_repository() {
    for (version, _) in RELEASED {
        every_record_loads(version);
    }
}

fn every_record_loads(version: &str) {
    let (_home, stores) = store_of(version);
    let store = Store::open(&stores, &name()).unwrap();
    let db = &store.db;
    let ids = |table: &str| column::<String>(db, &format!("SELECT id FROM {table}"));
    let loaded = |table: &str, found: bool, id: &str| assert!(found, "{table} {id}");
    for id in ids("operations") {
        let operation = operations::get(db, store.info().id, id.parse().unwrap()).unwrap();
        loaded("operation", operation.is_some(), &id);
    }
    for id in ids("releases") {
        let release = releases::get(db, id.parse().unwrap()).unwrap();
        loaded("release", release.is_some(), &id);
    }
    for id in ids("installations") {
        let installation = installations::get(db, id.parse().unwrap()).unwrap();
        loaded("installation", installation.is_some(), &id);
    }
    for id in ids("revisions") {
        let revision = revisions::get(db, id.parse().unwrap()).unwrap();
        loaded("revision", revision.is_some(), &id);
    }
    for id in ids("plans") {
        let plan = id.parse().unwrap();
        loaded("plan", plans::get(db, plan).unwrap().is_some(), &id);
        checks::of_plan(db, plan).unwrap();
    }
    let mut changes = 0;
    for project in ids("projects") {
        let page = changes::page(db, project.parse().unwrap(), 0, 500);
        changes += page.unwrap().len();
    }
    assert_eq!(i64::try_from(changes).unwrap(), count(db, "changes"));
}

/// The columns of the fixture's own rows, and samples of what its rows do not
/// hold: every command, state, phase and result 0.8.0 could write.
#[test]
fn every_json_column_of_080_reads_and_writes_back_the_same() {
    let samples: serde_json::Map<String, serde_json::Value> = serde_json::from_str(include_str!(
        "../../../../fixtures/compatibility/records-0.8.0.json"
    ))
    .unwrap();
    let (_home, stores) = store_of_080();
    let store = Store::open(&stores, &name()).unwrap();
    for (name, samples) in &samples {
        for sample in samples.as_array().unwrap() {
            match name.as_str() {
                "releases.manifest" => {
                    let manifest = sample.as_str().unwrap().as_bytes();
                    let read = ProjectManifest::parse(manifest).unwrap().into_definition();
                    assert!(read.is_ok(), "a manifest of 0.8.0 is refused: {read:?}");
                }
                // The backend's own; its crate reads them.
                "plans.backend" => {}
                _ => assert!(check(name, sample), "no check for {name}"),
            }
        }
        let (table, column_name) = name.split_once('.').unwrap();
        if name == "releases.manifest" || name == "plans.backend" {
            continue;
        }
        let query = format!("SELECT {column_name} FROM {table} WHERE {column_name} IS NOT NULL");
        for text in column::<String>(&store.db, &query) {
            check(name, &serde_json::from_str(&text).unwrap());
        }
    }
}
