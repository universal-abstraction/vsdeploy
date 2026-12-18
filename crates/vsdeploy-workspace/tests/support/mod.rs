//! A server in the test's own process, for tests that drive the client
//! side end to end without SSH and without a container runtime: the server
//! core with a backend that builds nothing, and workers that run as
//! threads. Shared by the test crates that include this file.
#![allow(
    dead_code,
    reason = "each test crate that includes this file uses a part of it"
)]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use vsdeploy_backend::{
    Artifacts, BackendError, BuildRequest, Built, Completed, ConfigFile, Definitions, Launcher,
    Lifecycle, NativeCommand, PlanInput, Plans, Rendered, Resources, RunError, SnapshotFiles,
    StoredImage, VolumeRef, Work,
};
use vsdeploy_domain::{
    Digest, InstallationId, InstanceIndex, LogicalName, OperationId, ProjectId, RelativePath,
    StoreId, StoreName, Timestamp, Version,
    check::{CheckResult, CheckRun, CheckRunOutcome},
    manifest::{BackendKind, IDENTITY_PATH, MANIFEST_PATH, ProjectDefinition, identity_file},
    plan::{BackendPlan, DigestParts, Plan},
    release::{ArtifactIdentity, SourceProvenance},
    resource::NativeIdentity,
    source::{FileMode, INVENTORY_PATH, InventoryEntry, SourceInventory},
};
use vsdeploy_server_core::{
    pipeline::{Clock, Deploy, Pipeline, PipelineError, Ports},
    session::{self, Session as ServerSession},
    store::{Store, StoresDir},
};

const MANIFEST: &str = r#"schema = 4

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

[configs."app.env"]
example = "deploy/app.env.example"

[deployments.podman-quadlet]
schema = 2
"#;

struct Clock100;
impl Clock for Clock100 {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_millis(100)
    }
}

struct Notes;
impl Work for Notes {
    fn run(&mut self, _: &NativeCommand) -> Result<Completed, RunError> {
        Err(RunError::Start("no commands in this test".into()))
    }
    fn note(&mut self, _: &str) {}
    fn wait(&mut self, _: std::time::Duration) -> Result<(), RunError> {
        Ok(())
    }
}

struct Backend;
impl Artifacts for Backend {
    fn build(&self, request: &BuildRequest<'_>, _: &mut dyn Work) -> Result<Built, BackendError> {
        let content = Digest::of(request.artifact.as_str().as_bytes());
        Ok(Built {
            identity: ArtifactIdentity::new(content, content),
            key: None,
            reused: false,
        })
    }
    fn list(&self, _: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError> {
        Ok(Vec::new())
    }
    fn remove(&self, _: &[Digest], _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
}
impl Definitions for Backend {
    fn check(&self, _: &ProjectDefinition, _: &SnapshotFiles<'_>) -> Result<(), BackendError> {
        Ok(())
    }
}

fn version() -> Version {
    Version::new(env!("CARGO_PKG_VERSION")).unwrap()
}

fn store_name() -> StoreName {
    StoreName::new("main").unwrap()
}

/// The file in a server's home that gives it a deploy backend: without it
/// the server deploys nothing, as the backend of the other tests; with it
/// the deploy family runs on [`FakeDeploy`], whose Check answers as the
/// file says ([`CheckMode`]).
pub(crate) const DEPLOY_FILE: &str = "fake-deploy";

/// How the fake deploy backend's Check answers: the declared checks it
/// reports, as the real backend would report them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckMode {
    /// Two checks run and pass.
    Pass,
    /// The Release declares no checks: none runs.
    None,
    /// The first check passes, the second exits with 1 and ends the Check.
    Fail,
    /// The backend cannot run the checks: the operation fails.
    Error,
}
impl CheckMode {
    fn word(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::None => "none",
            Self::Fail => "fail",
            Self::Error => "error",
        }
    }
}

/// Give the server whose home is `home` a deploy backend whose Check
/// answers as `mode` says, from the next operation on.
pub(crate) fn deploy_with(home: &Path, mode: CheckMode) {
    std::fs::write(home.join(DEPLOY_FILE), mode.word()).unwrap();
}

fn deploy_mode(home: &Path) -> Option<CheckMode> {
    let word = std::fs::read_to_string(home.join(DEPLOY_FILE)).ok()?;
    [
        CheckMode::Pass,
        CheckMode::None,
        CheckMode::Fail,
        CheckMode::Error,
    ]
    .into_iter()
    .find(|mode| mode.word() == word.trim())
}

/// A deploy backend that runs nothing and succeeds, except for its Check.
struct FakeDeploy(CheckMode);
impl Plans for FakeDeploy {
    fn render(&self, input: &PlanInput<'_>, _: &mut dyn Work) -> Result<Rendered, BackendError> {
        let services = input
            .definition
            .sections()
            .services()
            .keys()
            .map(|name| {
                let parts = DigestParts {
                    image: Digest::of(name.as_str().as_bytes()),
                    configuration: Digest::of(format!("{:?}", input.configs).as_bytes()),
                    definition: Digest::of(b"definition"),
                };
                (name.clone(), parts)
            })
            .collect();
        Ok(Rendered {
            backend: BackendPlan::new("{}".to_owned()).unwrap(),
            services,
        })
    }
    fn check(
        &self,
        _: &Plan,
        _: &[ConfigFile<'_>],
        _: &mut dyn Work,
    ) -> Result<CheckResult, BackendError> {
        let run = |command: &str, outcome| CheckRun {
            service: LogicalName::new("app").unwrap(),
            command: vec![command.to_owned()],
            outcome,
            duration_ms: 5,
            output: "the example token is refused\n".to_owned(),
        };
        let runs = match self.0 {
            CheckMode::Pass => vec![
                run("first", CheckRunOutcome::Passed),
                run("second", CheckRunOutcome::Passed),
            ],
            CheckMode::None => Vec::new(),
            CheckMode::Fail => vec![
                run("first", CheckRunOutcome::Passed),
                run("second", CheckRunOutcome::Exited { code: 1 }),
            ],
            CheckMode::Error => {
                return Err(BackendError::failed("the check container did not start"));
            }
        };
        Ok(CheckResult::new(runs))
    }
}
impl Resources for FakeDeploy {
    fn create(
        &self,
        _: InstallationId,
        volume: VolumeRef<'_>,
        _: &mut dyn Work,
    ) -> Result<NativeIdentity, BackendError> {
        Ok(NativeIdentity::new(format!("volume-{}", volume.resource)).unwrap())
    }
    fn verify(
        &self,
        _: InstallationId,
        _: &[VolumeRef<'_>],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn remove(
        &self,
        _: InstallationId,
        _: &[VolumeRef<'_>],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
}
impl Lifecycle for FakeDeploy {
    fn start(&self, _: &Plan, _: &[ConfigFile<'_>], _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
    fn stop(
        &self,
        _: &Plan,
        _: &BTreeSet<LogicalName>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn ready(&self, _: &Plan, _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
    fn autostart(
        &self,
        _: InstallationId,
        _: InstanceIndex,
        _: bool,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn remove(&self, _: InstallationId, _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
    fn retain_configs(
        &self,
        _: InstallationId,
        _: &BTreeSet<Digest>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
}

/// Run an accepted operation as its worker process would.
fn work(home: &Path, operation: OperationId) {
    let mut store = Store::open(&StoresDir::of_home(home), &store_name()).unwrap();
    let mut pipeline = Pipeline::new(&mut store, &Clock100, version());
    let mut notes = Notes;
    let fake = deploy_mode(home).map(FakeDeploy);
    let deploy = fake.as_ref().map(|fake| Deploy {
        plans: fake,
        resources: fake,
        lifecycle: fake,
    });
    let mut ports = Ports {
        artifacts: &Backend,
        definitions: &Backend,
        deploy,
        work: &mut notes,
    };
    pipeline.run(operation, &mut ports).unwrap();
}

/// Starts each accepted operation's worker as a thread.
struct Workers {
    home: PathBuf,
    started: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
}
impl Launcher for Workers {
    fn launch(&self, operation: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        let home = self.home.clone();
        let worker = std::thread::spawn(move || work(&home, operation));
        self.started.lock().unwrap().push(worker);
        Ok(())
    }
    fn running(&self, _: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
        Ok(false)
    }
}

pub(crate) fn source_archive(project: ProjectId) -> Vec<u8> {
    let members: Vec<(&str, Vec<u8>)> = vec![
        (IDENTITY_PATH, identity_file(project).into_bytes()),
        (
            "deploy/Containerfile",
            b"FROM example.org/base@sha256:00\n".to_vec(),
        ),
        ("deploy/app.env.example", b"TOKEN=example\n".to_vec()),
        (MANIFEST_PATH, MANIFEST.as_bytes().to_vec()),
    ];
    let files = members
        .iter()
        .map(|(path, bytes)| {
            let entry = InventoryEntry::of(FileMode::Regular, bytes);
            (RelativePath::new(*path).unwrap(), entry)
        })
        .collect();
    let inventory = SourceInventory::new(
        project,
        SourceProvenance::Directory,
        files,
        std::collections::BTreeSet::new(),
    )
    .unwrap()
    .encode()
    .unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    for (path, bytes) in members
        .iter()
        .map(|(p, b)| (*p, b.as_slice()))
        .chain([(INVENTORY_PATH, inventory.as_slice())])
    {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, path, bytes).unwrap();
    }
    builder.into_inner().unwrap()
}

/// Create the Store `main` of a server whose home is `home`.
pub(crate) fn create_store(home: &Path) -> StoreId {
    std::fs::create_dir_all(home).unwrap();
    let stores = StoresDir::of_home(home);
    let created = Timestamp::from_unix_millis(1);
    Store::init(&stores, &store_name(), BackendKind::PodmanQuadlet, created).unwrap();
    Store::open(&stores, &store_name()).unwrap().info().id
}

/// Serve one session of the Store in `home` on `input` and `output`, as
/// one `vsd-server session` process does. Workers start as threads and are
/// recorded in `started`.
pub(crate) fn serve<R: std::io::Read + Send + 'static, W: std::io::Write>(
    home: &Path,
    started: &Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    input: R,
    output: W,
) {
    let mut store = Store::open(&StoresDir::of_home(home), &store_name()).unwrap();
    let launcher = Workers {
        home: home.to_path_buf(),
        started: started.clone(),
    };
    let mut work_for = |_| Ok::<Box<dyn Work>, PipelineError>(Box::new(Notes));
    let serving = ServerSession {
        store: &mut store,
        clock: &Clock100,
        version: version(),
        launcher: &launcher,
        work_for: &mut work_for,
        mutations: Ok(()),
        probe: None,
    };
    session::serve(serving, input, output).unwrap();
}
