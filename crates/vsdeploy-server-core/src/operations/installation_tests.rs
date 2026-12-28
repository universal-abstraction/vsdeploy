use super::*;
use crate::{
    queries::answer,
    store::{
        Store, content,
        testing::{Fixture, PROJECT},
    },
    testing::{FakeArtifacts, configured_archive, run_command},
};
use std::{collections::BTreeMap, os::unix::fs::PermissionsExt};
use vsdeploy_domain::{
    ConfigName, InstallationName, ReleaseId, RevisionId,
    config_set::ConfigSet,
    installation::Lifecycle,
    operation::{
        OperationRequest, OperationResult, OperationState,
        command::{ReleasePublish, ReleaseRemove, RevisionCopy, RevisionCreate},
    },
    payload::Payload,
    revision::Revision,
    settings::{SettingsChange, SettingsInput},
};
use vsdeploy_protocol::{
    ConfigDownload, ErrorCode, ExamplesDownload, InstallationList, InstallationSelector,
    InstallationShow, PageLimit, QueryResult, ReleaseExamples, ReleaseShow, ReleaseUseKind,
    RevisionConfigGet,
};

struct Family {
    fixture: Fixture,
    artifacts: FakeArtifacts,
}
impl Family {
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            artifacts: FakeArtifacts::default(),
        }
    }
    fn store(&self) -> &Store {
        &self.fixture.store
    }
    fn run(
        &mut self,
        request: impl Into<OperationRequest>,
        upload: Option<&[u8]>,
    ) -> OperationState {
        run_command(
            &mut self.fixture.store,
            request.into(),
            upload,
            &self.artifacts,
        )
        .1
    }
    fn publish(&mut self) -> ReleaseId {
        let archive = configured_archive();
        let request = ReleasePublish {
            project_name: "fixture".parse().unwrap(),
            package: Payload::of(&archive).unwrap(),
            no_cache: false,
        };
        output(&self.run(request, Some(&archive)))
    }
    fn create(&mut self, name: &str) -> OperationState {
        self.run(
            InstallationCreate {
                name: name.parse().unwrap(),
                settings: SettingsInput::default(),
            },
            None,
        )
    }
    fn created(&mut self, name: &str) -> InstallationId {
        output(&self.create(name))
    }
    fn push(&mut self, push: Push<'_>) -> OperationState {
        let (request, bytes) = push.request();
        self.run(request, Some(&bytes))
    }
    fn pushed(&mut self, push: Push<'_>) -> RevisionId {
        output(&self.push(push))
    }
    /// Put the configuration set of a push, as its session would.
    fn put(&mut self, push: Push<'_>) -> Result<(), StoreError> {
        let (request, bytes) = push.request();
        let content = OperationRequest::from(request).info().content().unwrap();
        let root = self.store().root().clone();
        let mut writer = content::IncomingWriter::create(&root, content)?;
        writer.write(&bytes)?;
        writer.store(&mut self.fixture.store)
    }
    /// Every file of the Store that holds `secret`.
    fn holding(&self, secret: &[u8]) -> Vec<std::path::PathBuf> {
        let mut pending = vec![self.store().root().path().to_path_buf()];
        let mut found = Vec::new();
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                let entries = std::fs::read_dir(&path).unwrap();
                pending.extend(entries.map(|entry| entry.unwrap().path()));
            } else if std::fs::read(&path)
                .unwrap()
                .windows(secret.len())
                .any(|window| window == secret)
            {
                found.push(path);
            }
        }
        found
    }
    /// A push acceptance refuses: its message.
    fn refused(&mut self, push: Push<'_>) -> String {
        let (request, bytes) = push.request();
        let refusal =
            crate::testing::refused(&mut self.fixture.store, request.into(), Some(&bytes));
        assert_eq!(refusal.error().code(), ErrorCode::NotFound);
        refusal.to_string()
    }
    /// The number of a stored Revision (D29).
    fn number(&self, revision: RevisionId) -> vsdeploy_domain::RevisionNumber {
        revisions::get(&self.store().read().unwrap(), revision)
            .unwrap()
            .unwrap()
            .number()
    }
    fn installation(&self, id: InstallationId) -> Installation {
        installations::get(&self.store().read().unwrap(), id)
            .unwrap()
            .unwrap()
    }
    fn query(&self, query: impl Into<vsdeploy_protocol::QueryRequest>) -> crate::queries::Answered {
        answer(self.store(), Some(PROJECT), &query.into(), None).unwrap()
    }
}

#[derive(Clone, Copy)]
struct Push<'a> {
    installation: InstallationId,
    release: ReleaseId,
    files: &'a [(&'a str, &'a [u8])],
    base: Option<vsdeploy_domain::RevisionNumber>,
    allow_stale: bool,
}

impl Push<'_> {
    /// The command and its encoded configuration set.
    fn request(&self) -> (RevisionCreate, Vec<u8>) {
        let files: BTreeMap<ConfigName, Vec<u8>> = self
            .files
            .iter()
            .map(|(name, bytes)| (name.parse().unwrap(), bytes.to_vec()))
            .collect();
        let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
        let request = RevisionCreate {
            installation: self.installation,
            release: self.release,
            configs: Payload::of(&bytes).unwrap(),
            change: SettingsChange::default(),
            base: self.base,
            allow_stale: self.allow_stale,
            allow_rolled_back: false,
        };
        (request, bytes)
    }
}

const SETTINGS: &[(&str, &[u8])] = &[("settings.json", b"{\"token\": \"secret\"}")];

/// The output of a succeeded operation.
fn output<T>(state: &OperationState) -> T
where
    T: TryFrom<OperationResult, Error = OperationResult>,
{
    let OperationState::Succeeded { result } = state else {
        panic!("expected a success, got {state:?}");
    };
    T::try_from(result.clone()).unwrap()
}

fn failure(state: &OperationState) -> String {
    let OperationState::Failed { error, .. } = state else {
        panic!("expected a failure, got {state:?}");
    };
    error.as_str().to_owned()
}

fn mode(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn installations_need_a_registered_project_and_a_free_name() {
    let mut family = Family::new();
    assert!(failure(&family.create("main")).contains("publish one first"));
    family.publish();
    let main = family.created("main");
    assert!(failure(&family.create("main")).contains("exists already"));
    let staging = family.created("staging");
    assert_ne!(main, staging);
    let installation = family.installation(main);
    assert_eq!(installation.name().as_str(), "main");
    assert_eq!(installation.lifecycle(), &Lifecycle::Active);

    let QueryResult::Installations(page) = family
        .query(InstallationList {
            limit: PageLimit::new(1).unwrap(),
            after: None,
        })
        .result
    else {
        panic!("a list answers with a page");
    };
    assert_eq!(page.installations[0].summary.id, main);
    assert_eq!(page.next, Some(InstallationName::new("main").unwrap()));
    let by_name = InstallationShow {
        installation: "staging".parse().unwrap(),
        observe: true,
    };
    let QueryResult::Installation(detail) = family.query(by_name).result else {
        panic!("a show answers with a detail");
    };
    assert_eq!(detail.summary.id, staging);
    let unknown = InstallationShow {
        installation: InstallationSelector::Name("other".parse().unwrap()),
        observe: true,
    };
    let error = answer(family.store(), Some(PROJECT), &unknown.into(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[test]
fn a_push_creates_revisions_with_private_files_and_reserved_resources() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let push = Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    };
    let first = family.pushed(push);
    let installation = family.installation(id);
    assert_eq!(installation.latest_revision(), Some(first));
    let data = &installation.resources()[&"data".parse::<vsdeploy_domain::LogicalName>().unwrap()];
    let root = family.store().root().clone();
    let file = root.config(id, vsdeploy_domain::Digest::of(SETTINGS[0].1));
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&root.installation_configs(id)), 0o700);

    let stale = family.push(push);
    assert!(
        failure(&stale).contains("but the Installation has Revision #1 already"),
        "{stale:?}"
    );
    let second = family.pushed(Push {
        base: Some(family.number(first)),
        ..push
    });
    let allowed = family.pushed(Push {
        allow_stale: true,
        ..push
    });
    let revision = revisions::get(&family.store().read().unwrap(), allowed)
        .unwrap()
        .unwrap();
    assert_eq!(
        revision.bindings()[&"data".parse::<vsdeploy_domain::LogicalName>().unwrap()],
        data.id()
    );
    assert_ne!(second, allowed);

    let undeclared = family.push(Push {
        files: &[("settings.json", b"{}"), ("extra.env", b"")],
        base: Some(family.number(allowed)),
        ..push
    });
    assert!(failure(&undeclared).contains("not declared"));
    let missing = family.push(Push {
        files: &[("optional.env", b"")],
        base: Some(family.number(allowed)),
        ..push
    });
    assert!(failure(&missing).contains("required config settings.json"));
    let unknown_release = family.refused(Push {
        release: ReleaseId::generate(),
        base: Some(family.number(allowed)),
        ..push
    });
    assert!(unknown_release.starts_with("Release "), "{unknown_release}");
    assert_eq!(family.installation(id).latest_revision(), Some(allowed));
}

#[test]
fn the_examples_of_a_release_download_as_a_set() {
    let mut family = Family::new();
    let release = family.publish();
    let examples = family.query(ReleaseExamples { release });
    let QueryResult::Examples(ExamplesDownload { payload, .. }) = examples.result else {
        panic!("examples answer with a download");
    };
    assert_eq!(payload, Payload::of(&examples.download).unwrap());
    let set = ConfigSet::decode(&examples.download).unwrap();
    assert_eq!(
        set.files()[&"settings.json".parse::<ConfigName>().unwrap()],
        b"{\"example\": true}"
    );
    assert_eq!(set.files().len(), 2);
}

/// A show of an Installation's records, without observing what runs.
fn records(id: InstallationId) -> InstallationShow {
    InstallationShow {
        installation: InstallationSelector::Id(id),
        observe: false,
    }
}

#[test]
fn a_pull_downloads_the_files_of_a_revision() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let pull = RevisionConfigGet {
        installation: id,
        revision: None,
    };
    let error = answer(family.store(), Some(PROJECT), &pull.into(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Refused, "{error}");
    let push = Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    };
    let first = family.pushed(push);
    let second = family.pushed(Push {
        files: &[("settings.json", b"{}"), ("optional.env", b"A=1\n")],
        base: Some(family.number(first)),
        ..push
    });
    let pulled = family.query(RevisionConfigGet {
        installation: id,
        revision: Some(first),
    });
    let QueryResult::Config(ConfigDownload {
        revision,
        release: of,
        base,
        payload,
        ..
    }) = pulled.result
    else {
        panic!("a pull answers with a download");
    };
    assert_eq!((revision, of), (first, release));
    assert_eq!(
        base,
        family.number(second),
        "the base of a push is the newest number"
    );
    assert_eq!(payload, Payload::of(&pulled.download).unwrap());
    let set = ConfigSet::decode(&pulled.download).unwrap();
    assert_eq!(set.files().len(), 1);
    assert_eq!(
        set.files()[&"settings.json".parse::<ConfigName>().unwrap()],
        SETTINGS[0].1
    );
    let QueryResult::Installation(detail) = family.query(records(id)).result else {
        panic!("a show answers with a detail");
    };
    let latest = detail.latest_revision.unwrap();
    assert_eq!(latest.id, second);
    assert_eq!(latest.configs.len(), 2, "names only, never contents");
}

#[test]
fn removal_frees_releases_and_leaves_no_configuration_behind() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    family.pushed(Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    });
    let QueryResult::Release(detail) = family.query(ReleaseShow { release }).result else {
        panic!("a show answers with a detail");
    };
    assert_eq!(detail.summary.used_by[0].how, ReleaseUseKind::Revision);
    let stored = family.store().root().installation_configs(id);
    let holding = family.holding(SETTINGS[0].1);
    assert!(
        matches!(&holding[..], [file] if file.starts_with(&stored)),
        "the set of a push goes with it: {holding:?}"
    );
    // A set whose session ended before its push.
    let abandoned = Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: true,
    };
    family.put(abandoned).unwrap();
    assert_eq!(family.holding(SETTINGS[0].1).len(), 2);
    let in_use = family.run(ReleaseRemove { release }, None);
    assert!(failure(&in_use).contains("is used by"), "{in_use:?}");
    assert!(family.artifacts.removed.borrow().is_empty(), "images kept");

    let state = family.run(InstallationRemove { installation: id }, None);
    assert!(
        matches!(state, OperationState::Succeeded { .. }),
        "{state:?}"
    );
    let removed = family.installation(id);
    assert!(matches!(removed.lifecycle(), Lifecycle::Removed { .. }));
    assert!(removed.resources().is_empty());
    let holding = family.holding(SETTINGS[0].1);
    assert!(holding.is_empty(), "{holding:?}");
    let pull = RevisionConfigGet {
        installation: id,
        revision: None,
    };
    assert!(answer(family.store(), Some(PROJECT), &pull.into(), None).is_err());
    let again = family.run(InstallationRemove { installation: id }, None);
    assert!(failure(&again).contains("removed"), "{again:?}");
    let put = family.put(abandoned).unwrap_err();
    assert!(put.to_string().contains("removed"), "{put}");
    let holding = family.holding(SETTINGS[0].1);
    assert!(holding.is_empty(), "{holding:?}");
    // The name is free again, and the Release can go.
    family.created("main");
    let state = family.run(ReleaseRemove { release }, None);
    assert!(
        matches!(state, OperationState::Succeeded { .. }),
        "{state:?}"
    );
}

/// The Release goes in the transaction that checks its use (D22): a failed
/// native removal fails the operation, the Release stays removed, and its
/// images are collected by the next removal or publish.
#[test]
fn a_failed_image_removal_leaves_the_release_removed() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    family
        .artifacts
        .fail
        .set(Some(vsdeploy_backend::BackendError::failed(
            "removing an image",
        )));
    let failed = family.run(ReleaseRemove { release }, None);
    assert!(failure(&failed).contains("removing an image"));
    let push = family.refused(Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    });
    assert_eq!(push, format!("Release {release} not found"));
    let left = family.artifacts.on_host();
    assert_eq!(left.len(), 1, "the image waits for the next collection");
    family.publish();
    assert!(family.artifacts.removed.borrow().contains(&left[0]));
}

#[test]
fn an_interrupted_removal_is_finished_by_a_repeat() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    family.pushed(Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    });
    // As if a removal stopped right after recording `Deleting` (any stored
    // operation stands for it).
    let mut installation = family.installation(id);
    installation
        .begin_removal(installation.created_by())
        .unwrap();
    let mut tx = family.fixture.store.write().unwrap();
    installations::update(&mut tx, &installation).unwrap();
    tx.commit().unwrap();
    let put = family
        .put(Push {
            installation: id,
            release,
            files: SETTINGS,
            base: None,
            allow_stale: true,
        })
        .unwrap_err();
    assert!(put.to_string().contains("being removed"), "{put}");
    let pull = RevisionConfigGet {
        installation: id,
        revision: None,
    };
    let error = answer(family.store(), Some(PROJECT), &pull.into(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Refused, "{error}");
    let state = family.run(InstallationRemove { installation: id }, None);
    assert!(
        matches!(state, OperationState::Succeeded { .. }),
        "{state:?}"
    );
    assert!(matches!(
        family.installation(id).lifecycle(),
        Lifecycle::Removed { .. }
    ));
}

#[test]
fn a_backup_keeps_the_configuration_of_every_revision() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let revision = family.pushed(Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    });
    let target = family.fixture.home.path().join("main.backup");
    family.store().backup(&target).unwrap();
    let host = tempfile::tempdir().unwrap();
    let stores = crate::store::StoresDir::of_home(host.path());
    let copy = vsdeploy_domain::StoreName::new("copy").unwrap();
    Store::restore(&stores, &copy, &target).unwrap();
    let restored = Store::open(&stores, &copy).unwrap();
    let file = restored
        .root()
        .config(id, vsdeploy_domain::Digest::of(SETTINGS[0].1));
    assert_eq!(mode(&file), 0o600);
    let pulled = answer(
        &restored,
        Some(PROJECT),
        &RevisionConfigGet {
            installation: id,
            revision: Some(revision),
        }
        .into(),
        None,
    )
    .unwrap();
    let set = ConfigSet::decode(&pulled.download).unwrap();
    assert_eq!(set.files().values().next().unwrap(), SETTINGS[0].1);
}

#[test]
fn a_refused_push_stores_no_file() {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let refused = family.push(Push {
        installation: id,
        release,
        files: &[("settings.json", b"{}"), ("secret.env", b"PASSWORD=1")],
        base: None,
        allow_stale: false,
    });
    assert!(failure(&refused).contains("not declared"), "{refused:?}");
    let directory = family.store().root().installation_configs(id);
    assert!(
        !directory.exists() || std::fs::read_dir(&directory).unwrap().next().is_none(),
        "nothing of a refused push stays on the server"
    );
    let holding = family.holding(b"PASSWORD=1");
    assert!(holding.is_empty(), "{holding:?}");
}

#[test]
fn configs_may_share_one_example_file() {
    let mut family = Family::new();
    let manifest = crate::testing::CONFIGURED.replace(
        "deploy/optional.env.example",
        "deploy/settings.json.example",
    );
    let archive = crate::testing::source_archive_with(
        PROJECT,
        &manifest,
        &[("deploy/settings.json.example", b"{}")],
    );
    let request = ReleasePublish {
        project_name: "fixture".parse().unwrap(),
        package: Payload::of(&archive).unwrap(),
        no_cache: false,
    };
    let release: ReleaseId = output(&family.run(request, Some(&archive)));
    let examples = family.query(ReleaseExamples { release });
    let set = ConfigSet::decode(&examples.download).unwrap();
    assert_eq!(set.files().len(), 2);
    assert!(set.files().values().all(|bytes| bytes == b"{}"));
}

/// Two Installations with a Revision each, for the prefix tests.
fn two_installations() -> (Family, ReleaseId, [InstallationId; 2], RevisionId) {
    let mut family = Family::new();
    let release = family.publish();
    let main = family.created("main");
    let other = family.created("other");
    let push = |installation| Push {
        installation,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    };
    let revision = family.pushed(push(main));
    family.pushed(push(other));
    (family, release, [main, other], revision)
}

/// The 12 digits a person might type.
fn prefix(id: &dyn std::fmt::Display) -> vsdeploy_domain::IdPrefix {
    vsdeploy_domain::reference::shortened(&id.to_string(), 12)
        .parse()
        .unwrap()
}

fn resolve(
    family: &Family,
    project: vsdeploy_domain::ProjectId,
    lookups: Vec<vsdeploy_protocol::selector::Lookup>,
) -> Result<crate::queries::Answered, crate::pipeline::PipelineError> {
    use vsdeploy_protocol::selector::Resolve;
    answer(
        family.store(),
        Some(project),
        &Resolve { lookups }.into(),
        None,
    )
}

/// What the lookups resolve to in the fixture's Project.
fn found(
    family: &Family,
    lookups: Vec<vsdeploy_protocol::selector::Lookup>,
) -> Vec<vsdeploy_protocol::selector::Found> {
    let QueryResult::Resolved(resolved) = resolve(family, PROJECT, lookups).unwrap().result else {
        panic!("a resolution answers with what it found");
    };
    resolved.found
}

fn references(
    family: &Family,
    lookups: Vec<vsdeploy_protocol::selector::Lookup>,
) -> Vec<vsdeploy_domain::Reference> {
    found(family, lookups)
        .into_iter()
        .map(|found| found.reference)
        .collect()
}

/// D27a: a Revision is looked up in the Installation the same lookup selects.
#[test]
fn prefixes_resolve_to_full_references() {
    use vsdeploy_domain::Reference;
    use vsdeploy_protocol::selector::{Lookup, ReleaseLookup, RevisionLookup};
    let (family, release, [main, other], revision) = two_installations();
    let lookups = vec![
        Lookup::Release(ReleaseLookup::Named(prefix(&release).into())),
        Lookup::Installation(InstallationSelector::Prefix(prefix(&main))),
        Lookup::Revision {
            installation: "main".parse().unwrap(),
            revision: RevisionLookup::Named(prefix(&revision).into()),
        },
    ];
    let expected = [
        Reference::Release(release),
        Reference::Installation(main),
        Reference::Revision {
            installation: main,
            revision,
        },
    ];
    assert_eq!(references(&family, lookups), expected);
    let shown = family.query(InstallationShow {
        installation: InstallationSelector::Prefix(prefix(&other)),
        observe: true,
    });
    assert!(
        matches!(shown.result, QueryResult::Installation(detail) if detail.summary.id == other)
    );
}

/// D27a: nothing is found outside the scope a lookup names.
#[test]
fn prefixes_find_nothing_outside_their_scope() {
    use vsdeploy_protocol::selector::{Lookup, ReleaseLookup, RevisionLookup};
    let (family, release, _, revision) = two_installations();
    let elsewhere = resolve(
        &family,
        PROJECT,
        vec![Lookup::Revision {
            installation: "other".parse().unwrap(),
            revision: RevisionLookup::Named(prefix(&revision).into()),
        }],
    )
    .unwrap_err();
    assert_eq!(elsewhere.code(), ErrorCode::NotFound, "{elsewhere}");
    let foreign = vsdeploy_domain::ProjectId::generate();
    let lookups = vec![Lookup::Release(ReleaseLookup::Named(
        prefix(&release).into(),
    ))];
    let other_project = resolve(&family, foreign, lookups).unwrap_err();
    assert_eq!(other_project.code(), ErrorCode::NotFound);
    assert!(resolve(&family, PROJECT, Vec::new()).is_err());
}

/// D35: a number names a Release in its Project and a Revision in its
/// Installation, a default is resolved like a reference, and every answer
/// carries what a person calls the object.
#[test]
fn numbers_and_defaults_resolve_with_their_labels() {
    use vsdeploy_domain::{Reference, ReleaseSequence, RevisionNumber};
    use vsdeploy_protocol::selector::{Label, Lookup, ReleaseLookup, RevisionLookup};
    let (mut family, release, [main, other], first) = two_installations();
    let second = family.pushed(Push {
        installation: main,
        release,
        files: SETTINGS,
        base: Some(RevisionNumber::FIRST),
        allow_stale: false,
    });
    let on = |name: &str, revision| Lookup::Revision {
        installation: name.parse().unwrap(),
        revision,
    };
    let number =
        |n| RevisionLookup::Named(vsdeploy_domain::RevisionRef::Number(RevisionNumber::new(n)));
    let found = found(
        &family,
        vec![
            Lookup::Release(ReleaseLookup::Named(vsdeploy_domain::ReleaseRef::Number(
                ReleaseSequence::FIRST,
            ))),
            Lookup::Release(ReleaseLookup::Newest),
            on("main", number(1)),
            on("main", number(2)),
            on("main", RevisionLookup::Newest),
            Lookup::Installation("other".parse().unwrap()),
        ],
    );
    let references: Vec<Reference> = found.iter().map(|found| found.reference).collect();
    let revision = |revision| Reference::Revision {
        installation: main,
        revision,
    };
    assert_eq!(
        references,
        [
            Reference::Release(release),
            Reference::Release(release),
            revision(first),
            revision(second),
            revision(second),
            Reference::Installation(other),
        ]
    );
    assert!(matches!(&found[0].label, Label::Release(label)
        if label.sequence == ReleaseSequence::FIRST));
    assert!(matches!(&found[3].label, Label::Revision(label)
        if label.number == RevisionNumber::new(2)
            && label.release == release
            && label.release_label.sequence == ReleaseSequence::FIRST));
    assert!(matches!(
        &found[5].label,
        Label::Installation { name, project, newest_number }
            if name.as_str() == "other" && project.as_str() == "fixture" && *newest_number == Some(RevisionNumber::FIRST)
    ));
    // The number of another Installation's Revision finds nothing here.
    let error = resolve(&family, PROJECT, vec![on("other", number(2))]).unwrap_err();
    assert_eq!(error.to_string(), "other has no Revision #2");
}

/// D35: a removed Revision's number says that it was removed, and what a
/// default needs but the Installation lacks says how to get it.
#[test]
fn a_missing_number_or_default_says_what_is_missing() {
    use vsdeploy_domain::{RevisionNumber, operation::command::RevisionRemove};
    use vsdeploy_protocol::selector::{Lookup, PlanLookup, ReleaseLookup, RevisionLookup};
    let (mut family, release, [main, _], first) = two_installations();
    family.pushed(Push {
        installation: main,
        release,
        files: SETTINGS,
        base: Some(RevisionNumber::FIRST),
        allow_stale: false,
    });
    let removal = RevisionRemove {
        installation: main,
        revision: first,
        prepared: false,
    };
    assert!(matches!(
        family.run(removal, None),
        OperationState::Succeeded { .. }
    ));
    let empty = family.created("empty");
    let message = |lookup| {
        let error = resolve(&family, PROJECT, vec![lookup]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::NotFound, "{error}");
        error.to_string()
    };
    let revision = |installation: &str, revision| Lookup::Revision {
        installation: installation.parse().unwrap(),
        revision,
    };
    let number =
        |n| RevisionLookup::Named(vsdeploy_domain::RevisionRef::Number(RevisionNumber::new(n)));
    assert_eq!(
        message(revision("main", number(1))),
        "Revision #1 of main was removed"
    );
    assert_eq!(
        message(revision("main", number(9))),
        "main has no Revision #9"
    );
    assert_eq!(
        message(revision("empty", RevisionLookup::Newest)),
        "Installation empty has no Revision yet"
    );
    assert_eq!(
        message(revision("main", RevisionLookup::Previous)),
        "nothing ran on main before what is active; name the Revision to go back to"
    );
    assert_eq!(
        message(Lookup::Plan {
            installation: vsdeploy_protocol::InstallationSelector::Id(empty),
            plan: PlanLookup::Prepared,
        }),
        "Installation empty has no prepared Plan"
    );
    assert_eq!(
        message(Lookup::Release(ReleaseLookup::Named(
            vsdeploy_domain::ReleaseRef::Number(vsdeploy_domain::ReleaseSequence::new(7))
        ))),
        "the Project has no Release 7"
    );
}

/// D35: a Release's number is never given again. After the newest Release is
/// removed, the next publish gets the number after it.
#[test]
fn a_release_number_is_not_given_again_after_its_release_is_removed() {
    use vsdeploy_domain::ReleaseSequence;
    let mut family = Family::new();
    family.publish();
    let second = family.publish();
    let sequence = |family: &Family, id| {
        releases::get(&family.store().read().unwrap(), id)
            .unwrap()
            .unwrap()
            .sequence()
    };
    assert_eq!(sequence(&family, second), ReleaseSequence::new(2));
    assert!(matches!(
        family.run(ReleaseRemove { release: second }, None),
        OperationState::Succeeded { .. }
    ));
    let third = family.publish();
    assert_eq!(sequence(&family, third), ReleaseSequence::new(3));
}

/// D29, the case of the examples suite: after the newest Revision was
/// removed (a rollback and a prune), a copy based on it pushes without a
/// pull; a copy of an older number is still stale.
#[test]
fn removing_the_newest_revision_does_not_make_its_copy_stale() {
    use vsdeploy_domain::{RevisionNumber, operation::command::RevisionRemove};
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let push = |base| Push {
        installation: id,
        release,
        files: SETTINGS,
        base,
        allow_stale: false,
    };
    let first = family.pushed(push(None));
    let update = family.pushed(push(Some(RevisionNumber::FIRST)));
    let removed = family.run(
        RevisionRemove {
            installation: id,
            revision: update,
            prepared: false,
        },
        None,
    );
    assert!(
        matches!(removed, OperationState::Succeeded { .. }),
        "{removed:?}"
    );
    assert_eq!(family.installation(id).latest_revision(), Some(first));
    let third = family.pushed(push(Some(RevisionNumber::new(2))));
    assert_eq!(
        family.number(third),
        RevisionNumber::new(3),
        "numbers are never reused"
    );
    let stored = revisions::get(&family.store().read().unwrap(), third)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.derived_from(),
        Some(first),
        "the newest Revision before it"
    );
    let stale = family.push(push(Some(RevisionNumber::new(2))));
    assert!(
        failure(&stale).contains("started from Revision #2, but Revision #3"),
        "{stale:?}"
    );
}

/// Two Revisions of one Installation, the second with other files, and the
/// copy of the first that names `newest` as the newest Revision seen.
fn two_revisions() -> (Family, [RevisionId; 2], impl Fn(u64) -> RevisionCopy) {
    let mut family = Family::new();
    let release = family.publish();
    let id = family.created("main");
    let push = Push {
        installation: id,
        release,
        files: SETTINGS,
        base: None,
        allow_stale: false,
    };
    let first = family.pushed(push);
    let second = family.pushed(Push {
        files: &[("settings.json", b"{}"), ("optional.env", b"A=1\n")],
        base: Some(family.number(first)),
        ..push
    });
    let copy = move |newest| RevisionCopy {
        installation: id,
        from: first,
        newest: vsdeploy_domain::RevisionNumber::new(newest),
    };
    (family, [first, second], copy)
}

fn stored(family: &Family, revision: RevisionId) -> Revision {
    revisions::get(&family.store().read().unwrap(), revision)
        .unwrap()
        .unwrap()
}

/// D36: a copy repeats an earlier Revision as the newest one and never
/// hides a Revision its author did not see.
#[test]
fn a_copy_repeats_an_earlier_revision_as_the_newest() {
    use vsdeploy_domain::{RevisionNumber, revision::CopiedFrom};
    let (mut family, [first, second], copy) = two_revisions();
    let unseen = family.run(copy(1), None);
    assert!(
        failure(&unseen).contains("Revision #2 of the Installation was created after Revision #1"),
        "{unseen:?}"
    );
    let copied: RevisionId = output(&family.run(copy(2), None));
    let (source, copy_of) = (stored(&family, first), stored(&family, copied));
    let from = CopiedFrom {
        revision: first,
        number: RevisionNumber::FIRST,
    };
    assert_eq!(copy_of.number(), RevisionNumber::new(3));
    assert_eq!(copy_of.copied_from(), Some(from));
    assert_eq!(copy_of.derived_from(), Some(second));
    assert_eq!(
        (copy_of.release_id(), copy_of.config(), copy_of.settings()),
        (source.release_id(), source.config(), source.settings())
    );
    assert_eq!(copy_of.bindings(), source.bindings());
    let installation = family.installation(source.installation_id());
    assert_eq!(installation.latest_revision(), Some(copied));
}

/// D36: a copy moves no file and keeps its source's files and number when
/// the source is removed; a Revision that is gone cannot be copied.
#[test]
fn a_copy_outlives_its_source() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    let (mut family, [first, _], copy) = two_revisions();
    let copied: RevisionId = output(&family.run(copy(2), None));
    let installation = copy(2).installation;
    let removal = RevisionRemove {
        installation,
        revision: first,
        prepared: false,
    };
    let removed = family.run(removal, None);
    assert!(
        matches!(removed, OperationState::Succeeded { .. }),
        "{removed:?}"
    );
    let pulled = family.query(RevisionConfigGet {
        installation,
        revision: Some(copied),
    });
    let set = ConfigSet::decode(&pulled.download).unwrap();
    assert_eq!(
        set.files()[&"settings.json".parse::<ConfigName>().unwrap()],
        SETTINGS[0].1,
        "the copy uses the files of its source"
    );
    let source = stored(&family, copied).copied_from().unwrap();
    assert_eq!((source.revision, source.number.get()), (first, 1));
    let gone = crate::testing::refused(&mut family.fixture.store, copy(3).into(), None);
    assert_eq!(gone.error().code(), ErrorCode::NotFound);
}

/// A file of another Revision that cannot be read refuses the removal before
/// anything is removed; without that Revision the removal works.
#[test]
fn a_damaged_file_of_another_revision_refuses_a_removal_before_it_starts() {
    use vsdeploy_domain::operation::command::RevisionRemove;
    let (mut family, [first, second], copy) = two_revisions();
    let installation = copy(2).installation;
    let settings = vsdeploy_domain::Digest::of(b"{}");
    let damaged = family.store().root().config(installation, settings);
    std::fs::write(&damaged, b"damaged").unwrap();
    let deploy = crate::testing::FakeDeploy::default();
    let mut remove = |revision| {
        let request = RevisionRemove {
            installation,
            revision,
            prepared: false,
        };
        let store = &mut family.fixture.store;
        let artifacts = &family.artifacts;
        crate::testing::run_command_with(store, request.into(), None, artifacts, Some(&deploy)).1
    };
    let refused = remove(first);
    assert!(
        failure(&refused)
            .contains("nothing was removed: the configuration of Revision #2 cannot be read"),
        "{refused:?}"
    );
    let removed = remove(second);
    assert!(
        matches!(removed, OperationState::Succeeded { .. }),
        "{removed:?}"
    );
    assert_eq!(stored(&family, first).number().get(), 1);
}
