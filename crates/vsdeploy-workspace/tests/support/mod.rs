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
    Artifacts, BackendError, BuildRequest, Built, CheckProgress, CheckRequest, Completed,
    ConfigFile, Definitions, EnterRequest, Execution, Inside, Launcher, Lifecycle, NativeCommand,
    PlanInput, Plans, Quiescence, Rendered, Resources, RunError, RunRequest, SnapshotFiles,
    StoredImage, VolumeRef, Work,
};
use vsdeploy_domain::{
    Digest, ExecId, InstallationId, InstanceIndex, LogicalName, Notice, OperationId, ProjectId,
    RelativePath, StoreId, StoreName, Timestamp, Version,
    attachment::Attachment,
    check::{CheckName, CheckResult, CheckRun, CheckRunOutcome},
    manifest::{BackendKind, IDENTITY_PATH, MANIFEST_PATH, ProjectDefinition, identity_file},
    once::OnceEnd,
    plan::{BackendPlan, DigestParts, Plan, PublishedPort},
    release::{ArtifactIdentity, SourceProvenance},
    resource::NativeIdentity,
    source::{FileMode, INVENTORY_PATH, InventoryEntry, SourceInventory},
};
use vsdeploy_server_core::{
    pipeline::{Clock, Deploy, Pipeline, PipelineError, Ports},
    process::ProcessWork,
    session::{self, Commands, Session as ServerSession},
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
ports = { http = 8080 }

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
    fn try_listen(&mut self, _: std::net::SocketAddr) -> std::io::Result<()> {
        Ok(())
    }
}

struct Backend;
impl Quiescence for Backend {
    fn settle(&self, _: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
}
impl Artifacts for Backend {
    fn build(&self, request: &BuildRequest<'_>, _: &mut dyn Work) -> Result<Built, BackendError> {
        let content = Digest::of(request.artifact.as_str().as_bytes());
        Ok(Built {
            identity: ArtifactIdentity::new(content, content),
            key: None,
            reused: false,
        })
    }
    fn protect(&self, _: &[Digest], _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
    fn list(&self, _: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError> {
        Ok(Vec::new())
    }
    fn remove(&self, _: &[Digest], _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
}
impl Definitions for Backend {
    fn check_section(
        &self,
        _: Option<&vsdeploy_domain::manifest::BackendDeployment>,
        _: &vsdeploy_domain::manifest::ProjectSections,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn check(&self, _: &ProjectDefinition, _: &SnapshotFiles<'_>) -> Result<(), BackendError> {
        Ok(())
    }
}

/// While this file is in a server's home, none of its services runs.
pub(crate) const STOPPED_FILE: &str = "stopped";

/// Runs the commands of `vsd exec` on this host, by the server core's own
/// process runner: only the container is left out.
struct Local(PathBuf);
impl Execution for Local {
    fn inside(
        &self,
        _: &Plan,
        _: &LogicalName,
        _: &mut dyn Work,
    ) -> Result<Option<Inside>, BackendError> {
        let runs = !self.0.join(STOPPED_FILE).exists();
        Ok(runs.then(|| Inside("container".to_owned())))
    }
    fn still_runs(&self, _: &Inside, _: &mut dyn Work) -> Result<bool, BackendError> {
        Ok(!self.0.join(STOPPED_FILE).exists())
    }
    fn enter(&self, request: &EnterRequest<'_>) -> NativeCommand {
        // Descriptor 3 is where a server that is a child of a test answers.
        NativeCommand::new("sh")
            .args(["-c", "exec env \"$@\" 3>&-", "sh"])
            .arg(format!("VSD_EXEC={}", request.exec))
            .args(request.command.words().iter().cloned())
    }
    fn end(&self, exec: ExecId, work: &mut dyn Work) -> Result<(), BackendError> {
        let script = "for file in $(grep -lszxF \"$1\" /proc/[0-9]*/environ); do \
                      pid=${file#/proc/}; kill -KILL \"${pid%/environ}\"; done; exit 0";
        let command = NativeCommand::new("sh")
            .args(["-c", script, "sh"])
            .arg(format!("VSD_EXEC={exec}"));
        work.run(&command)
            .map(|_| ())
            .map_err(|error| BackendError::failed(error.to_string()))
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

/// The port another program of the fake deploy backend's host has.
const TAKEN_PORT: u16 = 6666;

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
    /// The declared checks run on this host, each command as written, in
    /// the Store's directory, by the server core's own process runner;
    /// times are the system's. Only the container runtime is left out.
    Run,
}
impl CheckMode {
    fn word(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::None => "none",
            Self::Fail => "fail",
            Self::Error => "error",
            Self::Run => "run",
        }
    }
}

/// Give the server whose home is `home` a deploy backend whose Check
/// answers as `mode` says, from the next operation on.
pub(crate) fn deploy_with(home: &Path, mode: CheckMode) {
    std::fs::write(home.join(DEPLOY_FILE), mode.word()).unwrap();
}

/// The backend of the Store in `home` prepares nothing again.
pub(crate) fn deploys_nothing(home: &Path) {
    std::fs::remove_file(home.join(DEPLOY_FILE)).unwrap();
}

fn deploy_mode(home: &Path) -> Option<CheckMode> {
    let word = std::fs::read_to_string(home.join(DEPLOY_FILE)).ok()?;
    [
        CheckMode::Pass,
        CheckMode::None,
        CheckMode::Fail,
        CheckMode::Error,
        CheckMode::Run,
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
            .iter()
            .map(|(name, service)| {
                let of = |parts: &dyn std::fmt::Debug| Digest::of(format!("{parts:?}").as_bytes());
                let own = |port: &&PublishedPort| port.service == *name;
                let published: Vec<_> = input.published.iter().filter(own).collect();
                let own = |joined: &&Attachment| joined.service == *name;
                let networks: Vec<_> = input.networks.iter().filter(own).collect();
                let read = service.configs().keys().chain(service.env_file());
                let configs: Vec<_> = read.map(|name| (name, input.configs.get(name))).collect();
                let artifact = input.artifacts.get(service.artifact());
                let parts = DigestParts {
                    image: of(&artifact.map(ArtifactIdentity::content)),
                    configuration: of(&configs),
                    definition: of(&(service, published, networks)),
                };
                (name.clone(), parts)
            })
            .collect();
        let declared: Vec<Declared> = input
            .definition
            .sections()
            .checks()
            .iter()
            .map(|check| Declared {
                name: check.name(),
                service: check.service().clone(),
                command: check.command().words().to_vec(),
                timeout: check.timeout().as_secs(),
            })
            .collect();
        Ok(Rendered {
            backend: BackendPlan::new(serde_json::to_string(&declared).unwrap()).unwrap(),
            services,
        })
    }
    /// The command on this host, as [`CheckMode::Run`] runs checks, in every
    /// mode: a test of `vsd run` needs its output and its end.
    fn run_once(
        &self,
        request: &RunRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<OnceEnd, BackendError> {
        let words = request.command.words();
        let command = NativeCommand::new(words[0].clone())
            .args(words[1..].iter().cloned())
            .timeout(request.limit.as_duration())
            .mark_output()
            .complete_on_timeout();
        let completed = work
            .run(&command)
            .map_err(|error| BackendError::unfinished("the command", &error))?;
        if completed.timed_out {
            return Ok(OnceEnd::TimedOut);
        }
        match completed.code {
            Some(code) => Ok(OnceEnd::Exited(u8::try_from(code).unwrap())),
            None => Err(BackendError::failed("a signal ended the command")),
        }
    }
    fn check(
        &self,
        request: &CheckRequest<'_>,
        work: &mut dyn Work,
        progress: &mut dyn CheckProgress,
    ) -> Result<CheckResult, BackendError> {
        if self.0 == CheckMode::Run {
            return run_declared(request.plan, work, progress);
        }
        let name = |text: &str| CheckName::new(text).unwrap();
        let run = |check: &str, command: &str, outcome| CheckRun {
            name: name(check),
            service: LogicalName::new("app").unwrap(),
            command: vec![command.to_owned()],
            outcome,
            duration_ms: 5,
            output: "the example token is refused\n".to_owned(),
            output_cut: false,
        };
        let (declared, runs) = match self.0 {
            CheckMode::Pass => (
                vec![name("app"), name("app-2")],
                vec![
                    run("app", "first", CheckRunOutcome::Passed),
                    run("app-2", "second", CheckRunOutcome::Passed),
                ],
            ),
            CheckMode::None | CheckMode::Run => (Vec::new(), Vec::new()),
            CheckMode::Fail => (
                vec![name("app"), name("app-2"), name("token")],
                vec![
                    run("app", "first", CheckRunOutcome::Passed),
                    run("app-2", "second", CheckRunOutcome::Exited { code: 1 }),
                ],
            ),
            CheckMode::Error => {
                return Err(BackendError::failed("the check container did not start"));
            }
        };
        let total = u16::try_from(declared.len()).unwrap();
        for ((index, run), name) in (1..).zip(&runs).zip(&declared) {
            progress.starting(index, total, *name)?;
            progress.finished(index, run)?;
        }
        Ok(CheckResult::new(declared, runs))
    }
}

/// One declared check as [`FakeDeploy`] renders it into its plan text.
#[derive(serde::Serialize, serde::Deserialize)]
struct Declared {
    name: CheckName,
    service: LogicalName,
    command: Vec<String>,
    timeout: u64,
}

/// [`CheckMode::Run`]: each declared check's command on this host, in
/// order until one does not pass, as the real backend runs its containers.
fn run_declared(
    plan: &Plan,
    work: &mut dyn Work,
    progress: &mut dyn CheckProgress,
) -> Result<CheckResult, BackendError> {
    let declared: Vec<Declared> = serde_json::from_str(plan.backend().as_str())
        .map_err(|error| BackendError::refused(error.to_string()))?;
    let names = declared.iter().map(|check| check.name).collect();
    let total = u16::try_from(declared.len()).unwrap();
    let mut runs = Vec::new();
    for (index, check) in (1..).zip(&declared) {
        progress.starting(index, total, check.name)?;
        let (program, args) = check.command.split_first().unwrap();
        let command = NativeCommand::new(program.clone())
            .args(args.iter().cloned())
            .timeout(std::time::Duration::from_secs(check.timeout))
            .keep_log_tail(vsdeploy_domain::check::CHECK_OUTPUT_MAX)
            .complete_on_timeout();
        let completed = work
            .run(&command)
            .map_err(|error| BackendError::failed(error.to_string()))?;
        let outcome = match completed.code {
            _ if completed.timed_out => CheckRunOutcome::TimedOut,
            Some(0) => CheckRunOutcome::Passed,
            Some(code) => CheckRunOutcome::Exited { code },
            None => CheckRunOutcome::Signalled,
        };
        let run = CheckResult::kept_run(CheckRun {
            name: check.name,
            service: check.service.clone(),
            command: check.command.clone(),
            outcome,
            duration_ms: u64::try_from(completed.elapsed.as_millis()).unwrap(),
            output: completed.log_tail,
            output_cut: completed.log_tail_cut,
        });
        progress.finished(index, &run)?;
        let passed = run.passed();
        runs.push(run);
        if !passed {
            break;
        }
    }
    Ok(CheckResult::new(names, runs))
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
    fn networks_usable(&self, _: &Plan, _: &mut dyn Work) -> Result<(), BackendError> {
        Ok(())
    }
    fn altered(&self, _: &Plan, _: &mut dyn Work) -> Result<BTreeSet<LogicalName>, BackendError> {
        Ok(BTreeSet::new())
    }
    fn publishable(
        &self,
        bindings: &[vsdeploy_domain::settings::HostBinding],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        if bindings.iter().any(|binding| binding.port() == TAKEN_PORT) {
            return Err(BackendError::refused(format!("{TAKEN_PORT} is in use")));
        }
        Ok(())
    }
    fn start(
        &self,
        _: &Plan,
        _: &[ConfigFile<'_>],
        _: &mut Vec<Notice>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn stop(
        &self,
        _: &Plan,
        _: &BTreeSet<LogicalName>,
        _: &mut Vec<Notice>,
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
    fn remove_network(
        &self,
        _: vsdeploy_domain::NetworkId,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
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

/// The file in a server's home that keeps its workers from starting.
const HOLD_FILE: &str = "hold-workers";

/// Keep every operation accepted from here on unfinished until the answer
/// is dropped.
pub(crate) fn hold_workers(home: &Path) -> impl Drop + use<> {
    struct Held(PathBuf);
    impl Drop for Held {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file = home.join(HOLD_FILE);
    std::fs::write(&file, b"").unwrap();
    Held(file)
}

/// Run an accepted operation as its worker process would.
fn work(home: &Path, operation: OperationId) {
    while home.join(HOLD_FILE).exists() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut store = Store::open(&StoresDir::of_home(home), &store_name()).unwrap();
    let mode = deploy_mode(home);
    let root = store.root().clone();
    let mut pipeline = Pipeline::new(&mut store, clock(mode), version());
    let account = account(home);
    let cancel = &vsdeploy_server_core::process::NeverCancelled;
    let mut work = ProcessWork::for_operation(&account, &root, operation, cancel).unwrap();
    let fake = mode.map(FakeDeploy);
    let deploy = fake.as_ref().map(|fake| Deploy {
        plans: fake,
        resources: fake,
        lifecycle: fake,
    });
    let mut ports = Ports {
        artifacts: &Backend,
        definitions: &Backend,
        quiescence: &Backend,
        deploy,
        work: &mut work,
    };
    pipeline.run(operation, &mut ports).unwrap();
}

fn account(home: &Path) -> vsdeploy_backend::RuntimeAccount {
    vsdeploy_backend::RuntimeAccount {
        name: "vsd".to_owned(),
        uid: std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(home).unwrap()),
        home: home.to_path_buf(),
    }
}

/// The fixed clock of the tests, or the system's for [`CheckMode::Run`].
fn clock(mode: Option<CheckMode>) -> &'static dyn Clock {
    if mode == Some(CheckMode::Run) {
        &vsdeploy_server_core::pipeline::SystemClock
    } else {
        &Clock100
    }
}

/// The worker threads a server started, each with its operation.
pub(crate) type Started = Arc<Mutex<Vec<(OperationId, std::thread::JoinHandle<()>)>>>;

/// Starts each accepted operation's worker as a thread.
struct Workers {
    home: PathBuf,
    started: Started,
}
impl Launcher for Workers {
    fn launch(&self, operation: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        let home = self.home.clone();
        let worker = std::thread::spawn(move || work(&home, operation));
        self.started.lock().unwrap().push((operation, worker));
        Ok(())
    }
    fn running(&self, operation: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
        let started = self.started.lock().unwrap();
        Ok(started
            .iter()
            .any(|(id, worker)| *id == operation && !worker.is_finished()))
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
pub(crate) fn serve<R: std::io::Read + Send + 'static, W: std::io::Write + Send + 'static>(
    home: &Path,
    started: &Started,
    input: R,
    output: W,
) {
    let stores = StoresDir::of_home(home);
    let opened = session::open(&stores, &store_name(), &version(), input, output).unwrap();
    let Some((mut store, connection)) = opened else {
        return;
    };
    let launcher = Workers {
        home: home.to_path_buf(),
        started: started.clone(),
    };
    let mut work_for = |_| Ok::<Box<dyn Work>, PipelineError>(Box::new(Notes));
    let account = account(home);
    let root = store.root().clone();
    let commands = Commands {
        execution: &Local(home.to_path_buf()),
        work: ProcessWork::for_reads(&account, &root),
        login: "admin".to_owned(),
    };
    let serving = ServerSession {
        store: &mut store,
        clock: clock(deploy_mode(home)),
        version: version(),
        launcher: &launcher,
        quiescence: &Backend,
        work_for: &mut work_for,
        mutations: Ok(()),
        probe: None,
        commands: Some(commands),
    };
    session::serve(serving, connection).unwrap();
}
