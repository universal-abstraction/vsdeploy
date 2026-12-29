//! Fixtures of the Store tests: a Store in a temporary directory and the
//! records the tests write into it.
use super::{Store, StoreInfo, StoresDir};
use std::collections::BTreeMap;
use std::path::Path;
use vsdeploy_domain::{
    Digest, InstallationId, LogicalName, OperationId, ProjectId, ReleaseId, ReleaseSequence,
    StoreName, Timestamp, Version,
    installation::Installation,
    manifest::{BackendKind, ProjectManifest},
    operation::{
        AccessClass, NewOperation, Operation, OperationRequest, Scope,
        command::{Cancel, InstallationCreate, ReleasePublish, Start},
    },
    payload::Payload,
    release::{ArtifactIdentity, ProjectRegistration, Release, ReleaseRecord, SourceProvenance},
};

pub(crate) const MANIFEST: &str = r#"schema = 4

[project]
name = "fixture"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
pull = "pinned"
memory = "1G"
cpus = 0.5

[services.app]
artifact = "app"
limits = { memory = "64m" }

[deployments.podman-quadlet]
schema = 2
"#;

pub(crate) const PROJECT: ProjectId = ProjectId::from_uuid(uuid::Uuid::from_u128(
    0x0123_4567_89ab_4def_8123_4567_89ab_cdef,
));

pub(crate) fn at(millis: u64) -> Timestamp {
    Timestamp::from_unix_millis(millis)
}

/// Failures injected at commit points: the n-th commit of a Store (counting
/// from 1) and every later one.
#[derive(Debug, Default)]
pub(crate) struct Faults {
    pub(crate) commits: usize,
    /// Every commit after this one fails before `COMMIT`: the process is gone.
    pub(crate) crash_after: Option<usize>,
    /// This commit reports an unknown outcome; `true` if it is durable anyway.
    pub(crate) unknown_at: Option<(usize, bool)>,
}
pub(crate) enum Fault {
    None,
    Fail,
    Unknown { durable: bool },
}
impl Faults {
    pub(crate) fn next_commit(&mut self) -> Fault {
        self.commits += 1;
        if self.crash_after.is_some_and(|after| self.commits > after) {
            return Fault::Fail;
        }
        match self.unknown_at {
            Some((at, durable)) if at == self.commits => Fault::Unknown { durable },
            Some(_) | None => Fault::None,
        }
    }
}
pub(crate) fn injected_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
        Some("injected failure".to_owned()),
    )
}
pub(crate) fn injected() -> super::StoreError {
    super::StoreError::Database(injected_error())
}

/// A temporary home with one initialized Store `main`.
pub(crate) struct Fixture {
    pub(crate) home: tempfile::TempDir,
    pub(crate) store: Store,
}
impl Fixture {
    pub(crate) fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let stores = StoresDir::of_home(home.path());
        Store::init(&stores, &name(), BackendKind::PodmanQuadlet, at(1)).unwrap();
        let store = Store::open(&stores, &name()).unwrap();
        Self { home, store }
    }
    pub(crate) fn stores(&self) -> StoresDir {
        StoresDir::of_home(self.home.path())
    }
    pub(crate) fn info(&self) -> StoreInfo {
        self.store.info()
    }
}

/// The Store 0.8.0 wrote (schema 11, the compatibility fixture), as `main`
/// under a new home.
pub(crate) fn store_of_080() -> (tempfile::TempDir, StoresDir) {
    store_of("0.8.0")
}

/// The Store of the compatibility fixture of a released version.
pub(crate) fn store_of(version: &str) -> (tempfile::TempDir, StoresDir) {
    let home = tempfile::tempdir().unwrap();
    let stores = StoresDir::of_home(home.path());
    let root = stores.root(&name());
    std::fs::create_dir_all(stores.path()).unwrap();
    super::files::create_private_dir(root.path()).unwrap();
    for dir in root.private_dirs() {
        super::files::create_private_dir(&dir).unwrap();
    }
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../fixtures/compatibility/{version}/guest/compatibility-store.tar"
    ));
    let mut archive = tar::Archive::new(std::fs::File::open(archive).unwrap());
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = root.path().join(entry.path().unwrap());
        if path.file_name().is_some_and(|name| name != "manifest.json") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            entry.unpack(path).unwrap();
        }
    }
    (home, stores)
}

pub(crate) fn name() -> StoreName {
    StoreName::new("main").unwrap()
}

fn accept(store: &StoreInfo, request: OperationRequest, scope: Scope) -> Operation {
    Operation::accept(NewOperation {
        step_of: None,
        id: OperationId::generate(),
        request_digest: Digest::of(store.id.to_string().as_bytes()),
        request,
        scope,
        access: AccessClass::Mutation,
        server_version: Version::new("0.8.0").unwrap(),
        accepted_at: at(10),
    })
    .unwrap()
}

pub(crate) fn publish(store: &StoreInfo) -> Operation {
    let request = ReleasePublish {
        project_name: "fixture".parse().unwrap(),
        package: Payload::of(b"archive").unwrap(),
        no_cache: false,
    };
    accept(store, request.into(), Scope::project(store.id, PROJECT))
}

pub(crate) fn start(store: &StoreInfo, installation: InstallationId) -> Operation {
    accept(
        store,
        Start { installation }.into(),
        Scope::installation(store.id, PROJECT, installation),
    )
}

/// Register the fixture Project if needed and create an Installation `name`.
pub(crate) fn installed(fixture: &mut Fixture, name: &str) -> InstallationId {
    installed_in(fixture, PROJECT, name)
}

/// [`installed`] in `project`, registered first if it is new.
pub(crate) fn installed_in(
    fixture: &mut Fixture,
    project: ProjectId,
    name: &str,
) -> InstallationId {
    let info = fixture.info();
    let request = InstallationCreate {
        name: name.parse().unwrap(),
        settings: vsdeploy_domain::settings::SettingsInput::default(),
    };
    let operation = accept(&info, request.into(), Scope::project(info.id, project));
    let installation = Installation::create(
        InstallationId::generate(),
        project,
        name.parse().unwrap(),
        operation.id(),
    );
    let mut tx = fixture.store.write().unwrap();
    if super::projects::get(&tx, project).unwrap().is_none() {
        let registration = if project == PROJECT {
            registration()
        } else {
            ProjectRegistration::new(project, "other".parse().unwrap(), at(5))
        };
        super::projects::insert(&mut tx, &registration).unwrap();
    }
    super::operations::insert(&mut tx, &operation).unwrap();
    super::installations::insert(&mut tx, &installation).unwrap();
    tx.commit().unwrap();
    installation.id()
}

pub(crate) fn cancel(store: &StoreInfo, of: &Operation) -> Operation {
    accept(store, Cancel { operation: of.id() }.into(), of.scope())
}

pub(crate) fn registration() -> ProjectRegistration {
    ProjectRegistration::new(PROJECT, "fixture".parse().unwrap(), at(5))
}

pub(crate) fn release(sequence: u64, by: &Operation) -> Release {
    release_as(ReleaseId::generate(), sequence, by)
}

/// [`release`] with a chosen ID.
pub(crate) fn release_as(id: ReleaseId, sequence: u64, by: &Operation) -> Release {
    let definition = ProjectManifest::parse(MANIFEST.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let artifacts: BTreeMap<_, _> = [(
        LogicalName::new("app").unwrap(),
        ArtifactIdentity::new(Digest::of(b"image"), Digest::of(b"content")),
    )]
    .into();
    Release::restore(ReleaseRecord {
        id,
        project_id: PROJECT,
        sequence: ReleaseSequence::new(sequence),
        source: SourceProvenance::Git {
            commit: "a".repeat(40).parse().unwrap(),
        },
        package: Digest::of(b"archive"),
        definition,
        artifacts,
        created_at: at(20),
        created_by: by.id(),
    })
    .unwrap()
}

/// Record a Release with its images, as a publish does.
pub(crate) fn insert_release(
    tx: &mut super::Tx<'_>,
    release: &Release,
) -> Result<(), super::StoreError> {
    for identity in release.artifacts().values() {
        super::images::put(tx, *identity, release.created_by())?;
    }
    super::releases::insert(tx, release)
}

/// Put content as a `Put` request does (D28).
pub(crate) fn put(
    store: &mut super::Store,
    content: vsdeploy_domain::payload::Content,
    bytes: &[u8],
) {
    let root = store.root().clone();
    let mut writer = super::content::IncomingWriter::create(&root, content).unwrap();
    writer.write(bytes).unwrap();
    writer.store(store).unwrap();
}
