use super::*;
use vsdeploy_domain::{ProjectId, StoreId};
use vsdeploy_workspace::workdir::{
    WorkingCopy,
    context::{Change, Context, ReleaseAt, RevisionAt},
};

/// One fixed ID per number, in the form of D19.
fn id<T: std::str::FromStr>(kind: char, number: u64) -> T
where
    T::Err: std::fmt::Debug,
{
    format!("00000000-0000-4000-8000-{kind}{number:011}")
        .parse()
        .unwrap()
}

fn target(text: &str) -> Target {
    text.parse().unwrap()
}

fn store(target: &Target) -> StoreId {
    // One Store per Target: the same Target always names the same Store.
    id('c', target.to_string().len() as u64)
}

/// A context of `target`, with the Installation `name` (numbered for its
/// ID), a Release and a Revision by number; 0 leaves a field out.
fn context(target_text: &str, name: Option<(&str, u64)>, release: u64, revision: u64) -> Context {
    let target = target(target_text);
    Context {
        store: store(&target),
        target,
        installation: name.map(|(name, number)| InstallationAt {
            id: id('d', number),
            name: name.parse().unwrap(),
        }),
        release: (release > 0).then(|| ReleaseAt {
            id: id('a', release),
            number: vsdeploy_domain::ReleaseSequence::new(release),
            version: vsdeploy_domain::Version::new("1.0.0").unwrap(),
        }),
        revision: (revision > 0).then(|| RevisionAt {
            id: id('b', revision),
            number: vsdeploy_domain::RevisionNumber::new(revision),
        }),
    }
}

/// A journal with these contexts used in order: the last is the top, and
/// serials count from 1.
fn journal(contexts: &[Context]) -> Entries {
    let directory = tempfile::tempdir().unwrap();
    let copy = WorkingCopy::new(
        directory.path().to_path_buf(),
        ProjectId::generate(),
        "app".parse().unwrap(),
    )
    .unwrap();
    let changes: Vec<Change> = contexts
        .iter()
        .map(|context| Change::Use {
            context: context.clone(),
            operation: None,
        })
        .collect();
    copy.journal()
        .unwrap()
        .apply(&changes, true)
        .unwrap()
        .unwrap()
}

const WEB: Option<(&str, u64)> = Some(("web", 1));
const API: Option<(&str, u64)> = Some(("api", 2));

fn on(target: Option<&str>, installation: Option<&str>) -> OnInstallation {
    OnInstallation {
        on: OnTarget {
            target: target.map(|text| text.parse().unwrap()),
        },
        installation: installation.map(|text| text.parse().unwrap()),
    }
}

fn sources<'a>(journal: Option<&'a Entries>, variables: &'a Variables) -> Sources<'a> {
    Sources {
        journal,
        variables,
        unattended: false,
    }
}

fn by_id(number: u64) -> InstallationSelector {
    InstallationSelector::Id(id('d', number))
}

fn by_name(name: &str) -> InstallationSelector {
    InstallationSelector::Name(name.parse().unwrap())
}

#[test]
fn a_command_that_names_nothing_acts_where_the_top_of_the_journal_says() {
    let entries = journal(&[
        context("staging/main", API, 0, 0),
        context("prod/main", WEB, 5, 3),
    ]);
    let none = Variables::default();
    let place = sources(Some(&entries), &none)
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.value, target("prod/main"));
    assert_eq!(place.target.origin, Origin::Entry(2));
    // What the journal gives is a whole ID, never a name that may now
    // name another object.
    let installation = place.installation.clone().unwrap();
    assert_eq!(
        (installation.value, installation.origin),
        (by_id(1), Origin::Entry(2))
    );
    assert_eq!(place.lineage().unwrap().serial, 2);
    // Without a journal the command says how to choose.
    let error = sources(None, &none)
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap_err();
    assert_eq!(error.code(), "target_not_selected");
    assert!(
        error.to_string().contains("vsd context use REMOTE/STORE"),
        "{error}"
    );
}

#[test]
fn a_written_ancestor_that_differs_from_the_top_stops_the_top_under_it() {
    let entries = journal(&[
        context("staging/main", API, 0, 0),
        context("staging/main", WEB, 0, 0),
        context("prod/main", WEB, 5, 3),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    // `-t staging/main` alone never takes the Installation of prod.
    let error = from
        .place(&on(Some("staging/main"), None), Wanted::Installation, None)
        .unwrap_err();
    assert_eq!(error.code(), "installation_not_selected");
    assert!(
        error
            .to_string()
            .ends_with("; the context knows web, api on staging/main"),
        "{error}"
    );
    // The same Target as the top keeps what lies under it.
    let place = from
        .place(&on(Some("prod/main"), None), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.origin, Origin::Written);
    assert_eq!(place.installation.unwrap().origin, Origin::Entry(3));
    // Another Installation than the top's leaves the top's objects behind.
    let place = from
        .place(&on(None, Some("api")), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.origin, Origin::Entry(3));
    assert_eq!(place.installation.clone().unwrap().value, by_name("api"));
    assert_eq!(place.lineage(), None);
    assert_eq!(place.revision(None, Unwritten::Context), None);
    // The top's own Installation, written by name, keeps them.
    let place = from
        .place(&on(None, Some("web")), Wanted::Installation, None)
        .unwrap();
    let revision = place.revision(None, Unwritten::Context).unwrap();
    assert_eq!(revision.origin, Origin::Entry(3));
    let whole: IdPrefix = id::<vsdeploy_domain::RevisionId>('b', 3)
        .to_string()
        .parse()
        .unwrap();
    assert_eq!(
        revision.value,
        RevisionLookup::Named(RevisionRef::Id(whole))
    );
}

#[test]
fn the_environment_is_a_weaker_written_value() {
    let entries = journal(&[context("prod/main", WEB, 5, 3)]);
    let variables = Variables {
        target: Some("staging/main".to_owned()),
        installation: Some("api".to_owned()),
    };
    let from = sources(Some(&entries), &variables);
    let place = from
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    assert_eq!(place.target.origin, Origin::Variable("VSD_TARGET"));
    let installation = place.installation.clone().unwrap();
    assert_eq!(installation.value, by_name("api"));
    assert_eq!(installation.origin, Origin::Variable("VSD_INSTALLATION"));
    assert_eq!(place.lineage(), None, "another Target than the top's");
    // What is written wins over the variable.
    let place = from
        .place(
            &on(Some("prod/main"), Some("web")),
            Wanted::Installation,
            None,
        )
        .unwrap();
    assert_eq!(place.target.origin, Origin::Written);
    assert_eq!(place.installation.unwrap().origin, Origin::Written);
    // A command of a Target does not read the Installation's variable, and
    // a filter is never implied.
    for wanted in [Wanted::Target, Wanted::Filter] {
        let place = from.place(&on(None, None), wanted, None).unwrap();
        assert_eq!(place.installation, None, "{wanted:?}");
    }
    let wrong = Variables {
        target: Some("prod".to_owned()),
        installation: None,
    };
    let error = sources(None, &wrong)
        .place(&on(None, None), Wanted::Target, None)
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(
        error.to_string().starts_with("VSD_TARGET=\"prod\": "),
        "{error}"
    );
}

#[test]
fn an_entry_named_by_its_serial_brings_its_ancestors() {
    let entries = journal(&[
        context("staging/main", API, 0, 7),
        context("prod/main", WEB, 5, 3),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    let place = from
        .place(&on(None, Some("@1")), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    assert_eq!(place.target.origin, Origin::Entry(1));
    let installation = place.installation.clone().unwrap();
    assert_eq!(
        (installation.value, installation.origin),
        (by_id(2), Origin::Entry(1))
    );
    let lineage = place.lineage().unwrap();
    assert_eq!(lineage.serial, 1, "its objects are the command's");
    // `@0` is the top, whatever its serial.
    let place = from
        .place(&on(None, Some("@0")), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.installation.unwrap().origin, Origin::Entry(2));
    // An ancestor the command names must be the entry's.
    let named = on(Some("prod/main"), Some("@1"));
    let error = from.place(&named, Wanted::Installation, None).unwrap_err();
    assert_eq!(
        error.to_string(),
        "@1 is api on staging/main, but the command names prod/main"
    );
    let error = from
        .place(&on(None, Some("@9")), Wanted::Installation, None)
        .unwrap_err();
    assert_eq!(error, ScopeError::NoEntry(9));
}

#[test]
fn the_entry_of_an_object_brings_what_the_object_belongs_to() {
    let entries = journal(&[
        context("staging/main", API, 0, 7),
        context("prod/main", WEB, 5, 3),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    // A Revision belongs to an Installation: its entry brings both the
    // Installation and the Target.
    let object = Some((At::Serial(1), Field::Revision));
    let place = from
        .place(&on(None, None), Wanted::Installation, object)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    assert_eq!(place.installation.clone().unwrap().value, by_id(2));
    let written = Written::At(At::Serial(1));
    let revision = place.revision(Some(&written), Unwritten::Default).unwrap();
    assert_eq!(revision.origin, Origin::Entry(1));
    // A Release belongs to the Target: its entry does not choose the
    // Installation.
    let object = Some((At::Top, Field::Release));
    let place = from
        .place(&on(None, Some("web")), Wanted::Installation, object)
        .unwrap();
    assert_eq!(place.installation.unwrap().origin, Origin::Written);
    let object = Some((At::Serial(1), Field::Release));
    let error = from
        .place(&on(None, None), Wanted::Installation, object)
        .unwrap_err();
    let missing = ScopeError::Missing {
        serial: 1,
        what: "Release",
    };
    assert_eq!(error, missing);
}

#[test]
fn a_bare_at_is_the_newest_entry_that_fits_what_the_command_names() {
    let entries = journal(&[
        context("prod/main", API, 0, 9),
        context("staging/main", WEB, 0, 4),
        context("prod/main", WEB, 5, 0),
        context("prod/main", None, 6, 0),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    // The top has no Installation: `@` skips it.
    let place = from
        .place(&on(None, Some("@")), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.installation.clone().unwrap().origin, Origin::Entry(3));
    assert_eq!(place.target.value, target("prod/main"));
    // Under the Target the command names.
    let place = from
        .place(
            &on(Some("staging/main"), Some("@")),
            Wanted::Installation,
            None,
        )
        .unwrap();
    assert_eq!(place.installation.unwrap().origin, Origin::Entry(2));
    // A Revision of the Installation the command names, on any Target it
    // is known on; the newest such entry.
    let object = Some((At::Smart, Field::Revision));
    let place = from
        .place(&on(None, Some("web")), Wanted::Installation, object)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    let written = Written::At(At::Smart);
    let revision = place.revision(Some(&written), Unwritten::Default).unwrap();
    assert_eq!(revision.origin, Origin::Entry(2));
    let error = from
        .place(
            &on(Some("prod/main"), Some("web")),
            Wanted::Installation,
            object,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "no entry of the context has a Revision of web on prod/main; the newest entries are \
         @4 prod/main, @3 web on prod/main, @2 web on staging/main"
    );
    let empty = sources(None, &none)
        .place(&on(None, Some("@")), Wanted::Installation, None)
        .unwrap_err();
    assert_eq!(empty, ScopeError::NoJournal);
}

#[test]
fn an_object_comes_from_the_context_only_where_the_command_says_so() {
    let entries = journal(&[context("prod/main", WEB, 5, 3)]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    let place = from
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap();
    // `deploy --revision` is never the context's: the newest is deployed.
    assert_eq!(place.revision(None, Unwritten::Default), None);
    assert!(place.revision(None, Unwritten::Context).is_some());
    let release = place.release(None, Unwritten::Context).unwrap();
    assert_eq!(release.origin, Origin::Entry(1));
    // A written value is the command's own.
    let number: Written<RevisionRef> = "4".parse().unwrap();
    let revision = place.revision(Some(&number), Unwritten::Context).unwrap();
    assert_eq!(revision.origin, Origin::Written);
    assert_eq!(revision.value, RevisionLookup::Named("4".parse().unwrap()));
    // The context has no operation yet: a command that needs one says so.
    let operation = place.operation(None, Unwritten::Context);
    let error = place.required(operation, "operation").unwrap_err();
    assert_eq!(error.code(), "object_not_selected");
    assert_eq!(
        error.to_string(),
        "name the operation: the context has none for prod/main"
    );
}

#[test]
fn an_unattended_removal_takes_nothing_from_the_journal() {
    let entries = journal(&[context("prod/main", WEB, 5, 3)]);
    let none = Variables::default();
    let unattended = Sources {
        journal: Some(&entries),
        variables: &none,
        unattended: true,
    };
    let error = unattended
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap_err();
    assert_eq!(error.code(), "target_not_selected");
    assert!(error.to_string().contains("with --yes"), "{error}");
    let error = unattended
        .place(&on(Some("prod/main"), None), Wanted::Installation, None)
        .unwrap_err();
    // Not even the names it suggests come from the journal.
    let nothing_known = ScopeError::NoInstallation {
        hint: UNATTENDED_INSTALLATION,
        known: String::new(),
    };
    assert_eq!(error, nothing_known);
    let error = unattended
        .place(
            &on(Some("prod/main"), Some("@")),
            Wanted::Installation,
            None,
        )
        .unwrap_err();
    assert_eq!(error, ScopeError::Unattended);
    // The environment is not local state of the working copy.
    let variables = Variables {
        target: Some("prod/main".to_owned()),
        installation: Some("web".to_owned()),
    };
    let from = Sources {
        variables: &variables,
        ..unattended
    };
    let place = from
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.lineage(), None);
    assert!(!place.target.origin.explicit());
}

#[test]
fn an_entry_recorded_for_another_store_says_nothing_about_this_one() {
    let entries = journal(&[context("prod/main", WEB, 5, 3)]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    let recorded = store(&target("prod/main"));
    let other: StoreId = id('c', 999);
    // Everything written: the entry is only dropped.
    let written = from
        .place(
            &on(Some("prod/main"), Some("web")),
            Wanted::Installation,
            None,
        )
        .unwrap();
    assert!(
        written
            .clone()
            .on_store(recorded, Some(&entries))
            .unwrap()
            .lineage()
            .is_some()
    );
    let moved = written.on_store(other, Some(&entries)).unwrap();
    assert_eq!(moved.lineage(), None);
    // A value taken from it is an error that says how to choose again.
    let taken = from
        .place(&on(None, None), Wanted::Installation, None)
        .unwrap();
    let error = taken.on_store(other, Some(&entries)).unwrap_err();
    assert_eq!(error.code(), "context");
    assert!(
        error.to_string().contains("vsd context use prod/main"),
        "{error}"
    );
}

/// A Release belongs to its Target (D31): a smart `@` for it skips no entry
/// because another Installation recorded it, while a Revision's `@` stays
/// under the Installation the command names.
#[test]
fn a_release_at_matches_the_target_and_a_revision_at_the_installation_too() {
    let entries = journal(&[
        context("prod/main", WEB, 5, 3),
        context("prod/main", API, 6, 8),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    let web = on(None, Some("web"));
    let release = Some((At::Smart, Field::Release));
    let place = from.place(&web, Wanted::Installation, release).unwrap();
    assert_eq!(
        place.object.as_ref().unwrap().serial,
        2,
        "the newest Release"
    );
    assert_eq!(place.installation.unwrap().value, by_name("web"));
    let revision = Some((At::Smart, Field::Revision));
    let place = from.place(&web, Wanted::Installation, revision).unwrap();
    assert_eq!(place.object.as_ref().unwrap().serial, 1, "web's Revision");
    // `@N` of a Release recorded under another Installation is no mismatch.
    let release = Some((At::Serial(2), Field::Release));
    assert!(from.place(&web, Wanted::Installation, release).is_ok());
}

/// A written `@N` is stronger than a variable (D31): it brings its own
/// ancestors whatever `VSD_TARGET` and `VSD_INSTALLATION` say, which fill
/// only what is still open; a written `-t` still has to match.
#[test]
fn an_entry_written_by_serial_is_stronger_than_the_variables() {
    let entries = journal(&[
        context("staging/main", API, 0, 7),
        context("prod/main", WEB, 5, 3),
    ]);
    let variables = Variables {
        target: Some("prod/main".to_owned()),
        installation: Some("web".to_owned()),
    };
    let from = sources(Some(&entries), &variables);
    let revision = Some((At::Serial(1), Field::Revision));
    let place = from
        .place(&on(None, None), Wanted::Installation, revision)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    assert_eq!(place.target.origin, Origin::Entry(1));
    assert_eq!(place.installation.unwrap().value, by_id(2));
    let place = from
        .place(&on(None, Some("@1")), Wanted::Installation, None)
        .unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    // A Release's entry brings its Target; the Installation is the
    // variable's.
    let release = Some((At::Serial(2), Field::Release));
    let place = from
        .place(&on(None, None), Wanted::Installation, release)
        .unwrap();
    let installation = place.installation.unwrap();
    assert_eq!(installation.origin, Origin::Variable("VSD_INSTALLATION"));
    // A smart `@` stays under the variables.
    let revision = Some((At::Smart, Field::Revision));
    let place = from
        .place(&on(None, None), Wanted::Installation, revision)
        .unwrap();
    assert_eq!(place.object.unwrap().serial, 2);
    // What is written still has to match.
    let revision = Some((At::Serial(1), Field::Revision));
    let error = from
        .place(&on(Some("prod/main"), None), Wanted::Installation, revision)
        .unwrap_err();
    assert!(
        matches!(error, ScopeError::Mismatch { serial: 1, .. }),
        "{error}"
    );
}

/// An Installation taken from an entry brings its Target: an object's entry on another Target
/// is refused before anything is sent, and a Release recorded with another
/// Installation of the same Target is still taken.
#[test]
fn an_installation_entry_binds_its_target_for_the_object() {
    let entries = journal(&[
        context("staging/main", API, 0, 7),
        context("prod/main", WEB, 5, 3),
        context("staging/main", WEB, 6, 0),
    ]);
    let none = Variables::default();
    let from = sources(Some(&entries), &none);
    let api = on(None, Some("@1"));
    // Release 5 was recorded on prod/main: not where api is.
    let release = Some((At::Serial(2), Field::Release));
    let error = from.place(&api, Wanted::Installation, release).unwrap_err();
    assert!(
        matches!(error, ScopeError::Mismatch { serial: 2, .. }),
        "{error}"
    );
    // Release 6 was recorded with web, on api's Target.
    let release = Some((At::Serial(3), Field::Release));
    let place = from.place(&api, Wanted::Installation, release).unwrap();
    assert_eq!(place.target.value, target("staging/main"));
    assert_eq!(place.target.origin, Origin::Entry(1));
    assert_eq!(place.installation.unwrap().value, by_id(2));
    // A smart `@` looks only on api's Target.
    let release = Some((At::Smart, Field::Release));
    let place = from.place(&api, Wanted::Installation, release).unwrap();
    assert_eq!(place.object.unwrap().serial, 3);
    // The entry's Target is stronger than a variable, as the entry is.
    let variables = Variables {
        target: Some("prod/main".to_owned()),
        installation: None,
    };
    let from = sources(Some(&entries), &variables);
    let release = Some((At::Serial(2), Field::Release));
    assert!(from.place(&api, Wanted::Installation, release).is_err());
    let place = from.place(&api, Wanted::Installation, None).unwrap();
    assert_eq!(place.target.value, target("staging/main"));
}
