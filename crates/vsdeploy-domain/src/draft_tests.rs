use super::*;
use crate::{
    id::ProjectId,
    manifest::{Management, ResourceSpec, Storage},
    testing::{MANIFEST, at, installation, name, release},
};

fn config(value: &str) -> ConfigName {
    ConfigName::new(value).unwrap()
}

fn commit(release: &Release, expected: u64) -> Commit<'_> {
    Commit {
        expected: DraftGeneration::new(expected),
        release,
        revision_id: RevisionId::generate(),
        settings: crate::settings::InstallationSettings::default().into(),
        settings_before: None,
        at: at(5),
        operation: OperationId::generate(),
    }
}

#[test]
fn edits_name_the_generation_they_expect_and_advance_it_by_one() {
    let installation = installation();
    let release = release(1, MANIFEST);
    let mut draft = Draft::create(DraftId::generate(), &installation, &release).unwrap();
    assert_eq!(draft.generation(), DraftGeneration::INITIAL);
    let digest = Digest::of(b"{}");
    assert_eq!(
        draft
            .put(
                DraftGeneration::new(0),
                &release,
                config("settings.json"),
                digest
            )
            .unwrap(),
        DraftGeneration::new(1)
    );
    assert_eq!(
        draft
            .put(
                DraftGeneration::new(0),
                &release,
                config("settings.json"),
                digest
            )
            .unwrap_err(),
        RuleError::GenerationMismatch {
            expected: DraftGeneration::new(0),
            actual: DraftGeneration::new(1)
        }
    );
    assert_eq!(
        draft
            .remove(DraftGeneration::new(1), &config("missing"))
            .unwrap_err(),
        RuleError::ConfigAbsent(config("missing"))
    );
    assert_eq!(
        draft
            .remove(DraftGeneration::new(1), &config("settings.json"))
            .unwrap(),
        DraftGeneration::new(2)
    );
    assert!(draft.files().is_empty());
    draft.discard(DraftGeneration::new(2)).unwrap();
    assert_eq!(draft.state(), &DraftState::Discarded);
    assert_eq!(
        draft
            .put(DraftGeneration::new(2), &release, config("x"), digest)
            .unwrap_err(),
        RuleError::DraftNotOpen
    );
}

#[test]
fn put_accepts_only_configs_the_release_declares() {
    let installation = installation();
    let release = release(1, MANIFEST);
    let mut draft = Draft::create(DraftId::generate(), &installation, &release).unwrap();
    let undeclared = draft.put(
        DraftGeneration::new(0),
        &release,
        config("extra.txt"),
        Digest::of(b"x"),
    );
    assert_eq!(
        undeclared.unwrap_err(),
        RuleError::ConfigNotDeclared(config("extra.txt"))
    );
    let other = crate::testing::release(1, MANIFEST);
    let wrong = draft.put(
        DraftGeneration::new(0),
        &other,
        config("settings.json"),
        Digest::of(b"{}"),
    );
    assert_eq!(wrong.unwrap_err(), RuleError::WrongRelease(release.id()));
    assert_eq!(
        draft.generation(),
        DraftGeneration::INITIAL,
        "refused edits change nothing"
    );
}

#[test]
fn commit_requires_required_configs() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let mut draft = Draft::create(DraftId::generate(), &installation, &release).unwrap();
    let error = draft
        .commit(commit(&release, 0), &mut installation, ResourceId::generate)
        .unwrap_err();
    assert_eq!(
        error,
        RuleError::RequiredConfigMissing(config("settings.json"))
    );
    assert!(
        installation.resources().is_empty(),
        "a refused Commit reserves nothing"
    );
}

#[test]
fn copied_files_the_new_release_does_not_declare_block_commit_until_removed() {
    let mut installation = installation();
    let first = release(1, MANIFEST);
    let mut draft = Draft::create(DraftId::generate(), &installation, &first).unwrap();
    draft
        .put(
            DraftGeneration::new(0),
            &first,
            config("settings.json"),
            Digest::of(b"{}"),
        )
        .unwrap();
    draft
        .put(
            DraftGeneration::new(1),
            &first,
            config("optional.env"),
            Digest::of(b"A=1"),
        )
        .unwrap();
    let revision = draft
        .commit(commit(&first, 2), &mut installation, ResourceId::generate)
        .unwrap();
    let without_optional = MANIFEST.replace(
        "[configs.\"optional.env\"]\nexample = \"config/optional.env.example\"\nrequired = false\n",
        "",
    );
    let second = release(2, &without_optional);
    let mut draft =
        Draft::copy_from(DraftId::generate(), &installation, &second, &revision).unwrap();
    assert_eq!(draft.files().len(), 2, "copying keeps every file");
    let undeclared: Vec<_> = draft.undeclared(&second).collect();
    assert_eq!(undeclared, [&config("optional.env")]);
    let error = draft
        .commit(commit(&second, 0), &mut installation, ResourceId::generate)
        .unwrap_err();
    assert_eq!(error, RuleError::ConfigNotDeclared(config("optional.env")));
    draft
        .remove(DraftGeneration::new(0), &config("optional.env"))
        .unwrap();
    draft
        .commit(commit(&second, 1), &mut installation, ResourceId::generate)
        .unwrap();
}

#[test]
fn a_stored_draft_round_trips_through_its_record() {
    let installation = installation();
    let release = release(1, MANIFEST);
    let draft = Draft::create(DraftId::generate(), &installation, &release).unwrap();
    assert_eq!(Draft::restore(draft.to_record()), draft);
}

#[test]
fn a_revision_cannot_derive_from_itself_or_share_a_resource() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let revision = committed(&mut installation, &release);
    assert_eq!(Revision::restore(revision.to_record()).unwrap(), revision);
    let mut record = revision.to_record();
    record.derived_from = Some(record.id);
    assert_eq!(
        Revision::restore(record).unwrap_err(),
        RuleError::InvalidRecord("Revision")
    );
    let mut record = revision.to_record();
    let shared = record.bindings[&name("data")];
    record.bindings.insert(name("other"), shared);
    assert_eq!(
        Revision::restore(record).unwrap_err(),
        RuleError::InvalidRecord("Revision")
    );
}

#[test]
fn commit_creates_the_revision_and_reserves_its_resources() {
    let mut installation = installation();
    let release = release(1, MANIFEST);
    let mut draft = Draft::create(DraftId::generate(), &installation, &release).unwrap();
    draft
        .put(
            DraftGeneration::new(0),
            &release,
            config("settings.json"),
            Digest::of(b"{}"),
        )
        .unwrap();
    let revision = draft
        .commit(commit(&release, 1), &mut installation, ResourceId::generate)
        .unwrap();
    assert_eq!(
        draft.state(),
        &DraftState::Committed {
            revision: revision.id()
        }
    );
    assert_eq!(revision.config().len(), 1);
    assert_eq!(revision.release_id(), release.id());
    let data = &installation.resources()[&name("data")];
    assert_eq!(revision.bindings()[&name("data")], data.id());
    assert_eq!(data.state(), &crate::resource::ResourceState::Reserved);
    let error = draft
        .commit(commit(&release, 1), &mut installation, ResourceId::generate)
        .unwrap_err();
    assert_eq!(error, RuleError::DraftNotOpen);
}

#[test]
fn later_commits_reuse_resource_ids() {
    // Schema 4 has one kind of storage and one management, so a changed
    // storage (RuleError::ResourceChanged) cannot be written yet.
    let mut installation = installation();
    let first = release(1, MANIFEST);
    let revision = committed(&mut installation, &first);
    let data_id = revision.bindings()[&name("data")];
    let second = release(
        2,
        &MANIFEST.replace(
            "[resources.data]",
            "[resources.extra]\nstorage = { type = \"volume\" }\n\n[resources.data]",
        ),
    );
    let mut draft =
        Draft::copy_from(DraftId::generate(), &installation, &second, &revision).unwrap();
    assert_eq!(draft.derived_from(), Some(revision.id()));
    let revision = draft
        .commit(commit(&second, 0), &mut installation, ResourceId::generate)
        .unwrap();
    assert_eq!(revision.bindings()[&name("data")], data_id);
    assert_eq!(installation.resources().len(), 2);
    let spec = ResourceSpec::new(Storage::Volume, Management::Unmanaged);
    assert_eq!(installation.resources()[&name("extra")].spec(), &spec);
}

#[test]
fn drafts_stay_inside_their_project_and_installation() {
    let installation = installation();
    let mut foreign = crate::testing::new_release(&crate::testing::definition());
    foreign.project_id = ProjectId::generate();
    let foreign = Release::restore(foreign).unwrap();
    assert!(matches!(
        Draft::create(DraftId::generate(), &installation, &foreign),
        Err(RuleError::WrongRelease(_))
    ));
    let mut other = crate::testing::installation();
    let release = release(1, MANIFEST);
    let revision = committed(&mut other, &release);
    assert!(matches!(
        Draft::copy_from(DraftId::generate(), &installation, &release, &revision),
        Err(RuleError::WrongInstallation(_))
    ));
}

pub(crate) fn committed(installation: &mut Installation, release: &Release) -> Revision {
    let mut draft = Draft::create(DraftId::generate(), installation, release).unwrap();
    draft
        .put(
            DraftGeneration::new(0),
            release,
            config("settings.json"),
            Digest::of(b"{}"),
        )
        .unwrap();
    draft
        .commit(commit(release, 1), installation, ResourceId::generate)
        .unwrap()
}
