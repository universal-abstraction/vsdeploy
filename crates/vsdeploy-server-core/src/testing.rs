//! Fakes shared by the tests of the pipeline and the handlers: a fixed clock,
//! a backend that records what it was asked, a `Work` that only takes notes
//! and a launcher that remembers what it started.
use crate::pipeline::Clock;
use std::cell::{Cell, RefCell};
use vsdeploy_backend::{
    Artifacts, BackendError, BuildRequest, Built, Completed, Definitions, Launcher, NativeCommand,
    Quiescence, RunError, SnapshotFiles, StoredImage, Work,
};
use vsdeploy_domain::{
    Digest, LogicalName, Notice, OperationId, Timestamp,
    manifest::ProjectDefinition,
    release::ArtifactIdentity,
    symptom::{Symptom, Trouble},
};

pub(crate) struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_millis(100)
    }
}

/// A host's image storage: every build makes a new image whose content is
/// its artifact's name, so equal artifacts of two publishes share content;
/// the build key covers the artifact's name and every snapshot file (D24).
#[derive(Default)]
pub(crate) struct FakeArtifacts {
    pub(crate) built: RefCell<Vec<(OperationId, LogicalName)>>,
    pub(crate) reused: RefCell<Vec<LogicalName>>,
    /// The Store's images on the host.
    pub(crate) host: RefCell<Vec<StoredImage>>,
    pub(crate) removed: RefCell<Vec<Digest>>,
    pub(crate) protected: RefCell<Vec<Digest>>,
    /// The next build or removal fails with this error.
    pub(crate) fail: Cell<Option<BackendError>>,
}
impl FakeArtifacts {
    pub(crate) fn on_host(&self) -> Vec<Digest> {
        self.host.borrow().iter().map(|image| image.image).collect()
    }
}
impl Artifacts for FakeArtifacts {
    fn build(&self, request: &BuildRequest<'_>, _: &mut dyn Work) -> Result<Built, BackendError> {
        assert!(request.sources.join("deploy/project.toml").is_file());
        assert!(request.scratch.is_dir());
        let mut hasher = vsdeploy_domain::Hasher::default();
        hasher.update(request.artifact.as_str().as_bytes());
        for entry in request.inventory.files().values() {
            hasher.update(entry.digest().as_bytes());
        }
        let key = hasher.finish();
        if let Some(identity) = request.reuse.get(&key) {
            self.reused.borrow_mut().push(request.artifact.clone());
            return Ok(Built {
                identity: *identity,
                key: Some(key),
                reused: true,
            });
        }
        self.built
            .borrow_mut()
            .push((request.operation, request.artifact.clone()));
        if let Some(error) = self.fail.take() {
            return Err(error);
        }
        let image = Digest::of(format!("{} {}", request.operation, request.artifact).as_bytes());
        self.host.borrow_mut().push(StoredImage {
            image,
            operation: request.operation,
        });
        Ok(Built {
            identity: ArtifactIdentity::new(
                image,
                Digest::of(request.artifact.as_str().as_bytes()),
            ),
            key: Some(key),
            reused: false,
        })
    }
    fn protect(&self, images: &[Digest], _: &mut dyn Work) -> Result<(), BackendError> {
        self.protected.replace(images.to_vec());
        Ok(())
    }
    fn list(&self, _: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError> {
        Ok(self.host.borrow().clone())
    }
    fn remove(&self, images: &[Digest], _: &mut dyn Work) -> Result<(), BackendError> {
        if let Some(error) = self.fail.take() {
            return Err(error);
        }
        self.host
            .borrow_mut()
            .retain(|image| !images.contains(&image.image));
        self.removed.borrow_mut().extend_from_slice(images);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeDefinitions {
    pub(crate) refuse: bool,
}
impl Definitions for FakeDefinitions {
    fn check_section(
        &self,
        _: Option<&vsdeploy_domain::manifest::BackendDeployment>,
        _: &vsdeploy_domain::manifest::ProjectSections,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn check(&self, _: &ProjectDefinition, _: &SnapshotFiles<'_>) -> Result<(), BackendError> {
        if self.refuse {
            return Err(BackendError::refused("FROM must name a pinned image"));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeWork {
    pub(crate) notes: Vec<String>,
}
impl Work for FakeWork {
    fn run(&mut self, _: &NativeCommand) -> Result<Completed, RunError> {
        Err(RunError::Start("not used".to_owned()))
    }
    fn note(&mut self, line: &str) {
        self.notes.push(line.to_owned());
    }
    fn wait(&mut self, _: std::time::Duration) -> Result<(), RunError> {
        Ok(())
    }
    fn try_listen(&mut self, _: std::net::SocketAddr) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeLauncher {
    pub(crate) running: RefCell<Vec<OperationId>>,
    /// Its workers die as soon as they start.
    pub(crate) dies: Cell<bool>,
}
impl Launcher for FakeLauncher {
    fn launch(&self, operation: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        if !self.dies.get() {
            self.running.borrow_mut().push(operation);
        }
        Ok(())
    }
    fn running(&self, operation: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
        Ok(self.running.borrow().contains(&operation))
    }
}

/// Remembers what it was asked to end; fails for the operations in `stuck`,
/// and for all while `broken`.
#[derive(Default)]
pub(crate) struct FakeQuiescence {
    pub(crate) settled: RefCell<Vec<OperationId>>,
    pub(crate) stuck: RefCell<Vec<OperationId>>,
    pub(crate) broken: Cell<bool>,
}
impl Quiescence for FakeQuiescence {
    fn settle(&self, operation: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        if self.broken.get() || self.stuck.borrow().contains(&operation) {
            return Err(BackendError::failed("ending the build"));
        }
        self.settled.borrow_mut().push(operation);
        Ok(())
    }
}

/// A source archive as the client builds it, for Project `project` with the
/// manifest text `manifest`.
pub(crate) fn source_archive(project: vsdeploy_domain::ProjectId, manifest: &str) -> Vec<u8> {
    source_archive_with(project, manifest, &[])
}

/// A source archive with `extra` members besides identity, manifest and
/// Containerfile.
pub(crate) fn source_archive_with(
    project: vsdeploy_domain::ProjectId,
    manifest: &str,
    extra: &[(&str, &[u8])],
) -> Vec<u8> {
    use vsdeploy_domain::{
        RelativePath,
        manifest::{IDENTITY_PATH, MANIFEST_PATH, identity_file},
        release::SourceProvenance,
        source::{FileMode, INVENTORY_PATH, InventoryEntry, SourceInventory},
    };
    let members: Vec<(&str, Vec<u8>)> = vec![
        (IDENTITY_PATH, identity_file(project).into_bytes()),
        (
            "deploy/Containerfile",
            b"FROM example.org/base@sha256:00\n".to_vec(),
        ),
        (MANIFEST_PATH, manifest.as_bytes().to_vec()),
    ]
    .into_iter()
    .chain(extra.iter().map(|(path, bytes)| (*path, bytes.to_vec())))
    .collect();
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

/// Run one command through the pipeline as a session and a worker would:
/// store its upload, accept it, run it; returns its ID and outcome.
pub(crate) fn run_command(
    store: &mut crate::store::Store,
    request: vsdeploy_domain::operation::OperationRequest,
    upload: Option<&[u8]>,
    artifacts: &FakeArtifacts,
) -> (OperationId, vsdeploy_domain::operation::OperationState) {
    run_command_with(store, request, upload, artifacts, None)
}

/// Put the content of `request` and submit it as a session would.
fn submit_command(
    store: &mut crate::store::Store,
    request: vsdeploy_domain::operation::OperationRequest,
    upload: Option<&[u8]>,
) -> (
    OperationId,
    Result<crate::pipeline::Accepted, crate::pipeline::NotAccepted>,
) {
    use crate::pipeline::Pipeline;
    let operation = OperationId::generate();
    if let (Some(bytes), Some(content)) = (upload, request.info().content()) {
        crate::store::testing::put(store, content, bytes);
    }
    let submission = vsdeploy_protocol::Submission {
        step_of: None,
        operation,
        expected_project: Some(crate::store::testing::PROJECT),
        request,
    };
    let mut pipeline = Pipeline::new(
        store,
        &FixedClock,
        vsdeploy_domain::Version::new("0.8.0").unwrap(),
    );
    (operation, pipeline.accept(&submission))
}

/// Submit a command acceptance must refuse (D27b): the refusal, after
/// checking that the submission left no operation and no workspace.
pub(crate) fn refused(
    store: &mut crate::store::Store,
    request: vsdeploy_domain::operation::OperationRequest,
    upload: Option<&[u8]>,
) -> crate::pipeline::Refusal {
    let (operation, accepted) = submit_command(store, request, upload);
    let Err(crate::pipeline::NotAccepted::Refused(refusal)) = accepted else {
        panic!("expected a refusal, got {accepted:?}");
    };
    let db = store.read().unwrap();
    let info = store.info().id;
    assert!(
        crate::store::operations::get(&db, info, operation)
            .unwrap()
            .is_none()
    );
    assert!(!store.root().workspace(operation).exists());
    refusal
}

/// [`run_command`] with the deploy capabilities of `deploy`.
pub(crate) fn run_command_with(
    store: &mut crate::store::Store,
    request: vsdeploy_domain::operation::OperationRequest,
    upload: Option<&[u8]>,
    artifacts: &FakeArtifacts,
    deploy: Option<&FakeDeploy>,
) -> (OperationId, vsdeploy_domain::operation::OperationState) {
    use crate::pipeline::{Accepted, Pipeline, Ports, RunOutcome};
    let (operation, accepted) = submit_command(store, request, upload);
    let Accepted::Launch { lock, .. } = accepted.unwrap() else {
        panic!("expected a launch");
    };
    drop(lock);
    let mut pipeline = Pipeline::new(
        store,
        &FixedClock,
        vsdeploy_domain::Version::new("0.8.0").unwrap(),
    );
    let mut work = FakeWork::default();
    let mut ports = Ports {
        artifacts,
        definitions: &FakeDefinitions::default(),
        quiescence: &FakeQuiescence::default(),
        deploy: deploy.map(|fake| crate::pipeline::Deploy {
            plans: fake,
            resources: fake,
            lifecycle: fake,
        }),
        work: &mut work,
    };
    let RunOutcome::Finished(state) = pipeline.run(operation, &mut ports).unwrap() else {
        panic!("expected a finished run");
    };
    (operation, state)
}

/// A manifest that declares two configs (one optional) and a volume.
pub(crate) const CONFIGURED: &str = r#"schema = 4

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
configs = { "settings.json" = "/config/settings.json" }
volumes = { data = "/data" }
limits = { memory = "64m" }

[configs."settings.json"]
example = "deploy/settings.json.example"

[configs."optional.env"]
example = "deploy/optional.env.example"
required = false

[resources.data]
storage = { type = "volume" }

[deployments.podman-quadlet]
schema = 2
"#;

/// The source archive of [`CONFIGURED`] with its example files.
pub(crate) fn configured_archive() -> Vec<u8> {
    source_archive_with(
        crate::store::testing::PROJECT,
        CONFIGURED,
        &[
            ("deploy/settings.json.example", b"{\"example\": true}"),
            ("deploy/optional.env.example", b"# optional\n"),
        ],
    )
}

/// What happens during a call of the fake backend, and how the call ends.
pub(crate) type Event = Box<dyn FnOnce() -> Result<(), BackendError>>;

/// A deploy backend that records each call as one line and answers from its
/// settings.
#[derive(Default)]
pub(crate) struct FakeDeploy {
    pub(crate) calls: RefCell<Vec<String>>,
    /// The image part of the next rendered digests of `confirm` services.
    pub(crate) dependency_image: RefCell<Vec<u8>>,
    /// Added to the image part of the other services' next digests.
    pub(crate) application_image: RefCell<Vec<u8>>,
    pub(crate) missing_volumes: Cell<bool>,
    pub(crate) check_fails: Cell<bool>,
    pub(crate) check_breaks: Cell<bool>,
    pub(crate) not_ready: Cell<bool>,
    /// The services whose definition somebody edited while they run.
    pub(crate) altered: RefCell<std::collections::BTreeSet<vsdeploy_domain::LogicalName>>,
    /// The services that run before a start.
    pub(crate) already: RefCell<std::collections::BTreeSet<LogicalName>>,
    /// What a stop came across.
    pub(crate) killed: RefCell<Vec<Notice>>,
    /// Happens during the next call that can fail this way and whose line
    /// starts with this.
    during: RefCell<Option<(&'static str, Event)>>,
}
impl FakeDeploy {
    fn call(&self, line: String) {
        self.calls.borrow_mut().push(line);
    }
    pub(crate) fn during(
        &self,
        call: &'static str,
        event: impl FnOnce() -> Result<(), BackendError> + 'static,
    ) {
        *self.during.borrow_mut() = Some((call, Box::new(event)));
    }
    /// Record a call, and let what the test planned for it happen.
    fn act(&self, line: String) -> Result<(), BackendError> {
        let planned = self
            .during
            .borrow_mut()
            .take_if(|(call, _)| line.starts_with(*call));
        self.call(line);
        planned.map_or(Ok(()), |(_, event)| event())
    }
}
impl vsdeploy_backend::Plans for FakeDeploy {
    fn render(
        &self,
        input: &vsdeploy_backend::PlanInput<'_>,
        _: &mut dyn Work,
    ) -> Result<vsdeploy_backend::Rendered, BackendError> {
        self.act("render".to_owned())?;
        let services = input
            .definition
            .sections()
            .services()
            .iter()
            .map(|(name, service)| {
                let image = match service.on_change() {
                    vsdeploy_domain::manifest::OnChange::Confirm => {
                        Digest::of(&self.dependency_image.borrow())
                    }
                    vsdeploy_domain::manifest::OnChange::Restart => {
                        let mut text = name.as_str().as_bytes().to_vec();
                        text.extend_from_slice(&self.application_image.borrow());
                        Digest::of(&text)
                    }
                };
                let parts = vsdeploy_domain::plan::DigestParts {
                    image,
                    configuration: Digest::of(b"configuration"),
                    definition: Digest::of(b"definition"),
                };
                (name.clone(), parts)
            })
            .collect();
        Ok(vsdeploy_backend::Rendered {
            backend: vsdeploy_domain::plan::BackendPlan::new("{}".to_owned()).unwrap(),
            services,
        })
    }
    /// Three checks, `config`, `files` and `token`; with `check_fails` the
    /// second exits with 2 and ends the Check, with `check_breaks` the
    /// backend fails after the first. Each is told to `progress`.
    fn check(
        &self,
        request: &vsdeploy_backend::CheckRequest<'_>,
        _: &mut dyn Work,
        progress: &mut dyn vsdeploy_backend::CheckProgress,
    ) -> Result<vsdeploy_domain::check::CheckResult, BackendError> {
        use vsdeploy_domain::check::{CheckName, CheckResult, CheckRun, CheckRunOutcome};
        self.call(format!("check with {} configs", request.configs.len()));
        let names: Vec<CheckName> = ["config", "files", "token"]
            .into_iter()
            .map(|name| CheckName::new(name).unwrap())
            .collect();
        let mut runs = Vec::new();
        for (index, name) in (1..=3).zip(&names) {
            progress.starting(index, 3, *name)?;
            if index == 2 && self.check_breaks.get() {
                return Err(BackendError::failed("running a check"));
            }
            let outcome = if index == 2 && self.check_fails.get() {
                CheckRunOutcome::Exited { code: 2 }
            } else {
                CheckRunOutcome::Passed
            };
            let run = CheckResult::kept_run(CheckRun {
                name: *name,
                service: vsdeploy_domain::LogicalName::new("app")
                    .map_err(|error| BackendError::failed(error.to_string()))?,
                command: vec!["check".to_owned(), name.to_string()],
                outcome,
                duration_ms: 5,
                output: format!("\u{1b}[31m{name}\u{1b}[0m: the example password is refused\n"),
                output_cut: false,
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
    /// Exits with the code its only argument names.
    fn run_once(
        &self,
        request: &vsdeploy_backend::RunRequest<'_>,
        _: &mut dyn Work,
    ) -> Result<vsdeploy_domain::once::OnceEnd, BackendError> {
        let words = request.command.words();
        self.act(format!("run {} in {}", words.join(" "), request.service))?;
        let code = words.get(1).and_then(|code| code.parse().ok());
        Ok(vsdeploy_domain::once::OnceEnd::Exited(code.unwrap_or(0)))
    }
}
impl vsdeploy_backend::Resources for FakeDeploy {
    fn create(
        &self,
        _: vsdeploy_domain::InstallationId,
        volume: vsdeploy_backend::VolumeRef<'_>,
        _: &mut dyn Work,
    ) -> Result<vsdeploy_domain::resource::NativeIdentity, BackendError> {
        self.call(format!("create {}", volume.name));
        vsdeploy_domain::resource::NativeIdentity::new(format!("volume-{}", volume.resource))
            .map_err(BackendError::refused)
    }
    fn verify(
        &self,
        _: vsdeploy_domain::InstallationId,
        volumes: &[vsdeploy_backend::VolumeRef<'_>],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.call(format!("verify {}", volumes.len()));
        if self.missing_volumes.get() {
            return Err(BackendError::refused("volume data is missing"));
        }
        Ok(())
    }
    fn remove(
        &self,
        _: vsdeploy_domain::InstallationId,
        volumes: &[vsdeploy_backend::VolumeRef<'_>],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.call(format!("remove {} volumes", volumes.len()));
        Ok(())
    }
}
impl vsdeploy_backend::Lifecycle for FakeDeploy {
    fn publishable(
        &self,
        bindings: &[vsdeploy_domain::settings::HostBinding],
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        for binding in bindings {
            self.act(format!("listen {binding}"))?;
        }
        Ok(())
    }
    fn networks_usable(
        &self,
        plan: &vsdeploy_domain::plan::Plan,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.act(format!("networks of {}", plan.id()))
    }
    fn altered(
        &self,
        plan: &vsdeploy_domain::plan::Plan,
        _: &mut dyn Work,
    ) -> Result<std::collections::BTreeSet<vsdeploy_domain::LogicalName>, BackendError> {
        self.act(format!("altered of {}", plan.id()))?;
        Ok(self.altered.borrow().clone())
    }
    fn start(
        &self,
        plan: &vsdeploy_domain::plan::Plan,
        _: &[vsdeploy_backend::ConfigFile<'_>],
        notices: &mut Vec<Notice>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        let services = self.already.borrow().clone();
        if !services.is_empty() {
            notices.push(Notice::AlreadyRan { services });
        }
        self.act(format!("start {}", plan.id()))
    }
    fn stop(
        &self,
        plan: &vsdeploy_domain::plan::Plan,
        services: &std::collections::BTreeSet<vsdeploy_domain::LogicalName>,
        notices: &mut Vec<Notice>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        let names: Vec<&str> = services
            .iter()
            .map(vsdeploy_domain::LogicalName::as_str)
            .collect();
        notices.extend(self.killed.borrow().iter().cloned());
        self.act(format!("stop {} [{}]", plan.id(), names.join(" ")))
    }
    fn ready(
        &self,
        plan: &vsdeploy_domain::plan::Plan,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.call(format!("ready {}", plan.id()));
        if self.not_ready.get() {
            return Err(BackendError::not_ready(vec![Symptom::new(
                LogicalName::new("app").unwrap(),
                Trouble::DidNotStart,
            )]));
        }
        Ok(())
    }
    fn autostart(
        &self,
        _: vsdeploy_domain::InstallationId,
        _: vsdeploy_domain::InstanceIndex,
        on: bool,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.call(format!("autostart {on}"));
        Ok(())
    }
    fn remove(
        &self,
        _: vsdeploy_domain::InstallationId,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.act("remove runtime".to_owned())
    }
    fn remove_network(
        &self,
        network: vsdeploy_domain::NetworkId,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.act(format!("remove network {network}"))
    }
    fn retain_configs(
        &self,
        _: vsdeploy_domain::InstallationId,
        keep: &std::collections::BTreeSet<vsdeploy_domain::Digest>,
        _: &mut dyn Work,
    ) -> Result<(), BackendError> {
        self.call(format!("retain {} configs", keep.len()));
        Ok(())
    }
}
impl vsdeploy_backend::Observation for FakeDeploy {
    fn version(&self, _: &mut dyn Work) -> Result<vsdeploy_domain::Version, BackendError> {
        Ok(vsdeploy_domain::Version::new("5.4.2").unwrap())
    }
    fn observe(
        &self,
        plans: &[&vsdeploy_domain::plan::Plan],
        _: &mut dyn Work,
    ) -> Result<
        std::collections::BTreeMap<vsdeploy_domain::PlanId, vsdeploy_backend::InstanceStatus>,
        BackendError,
    > {
        self.call(format!("observe {} plans", plans.len()));
        Ok(plans
            .iter()
            .map(|plan| {
                let services = plan
                    .services()
                    .iter()
                    .map(|(name, service)| {
                        let observed = vsdeploy_backend::Observed {
                            state: vsdeploy_domain::status::RunState::Running,
                            digest: Some(service.digest()),
                            facts: vsdeploy_domain::status::ServiceFacts {
                                health: Some(vsdeploy_domain::status::Health::Healthy),
                                restarts: Some(0),
                                started_at: Some(vsdeploy_domain::Timestamp::from_unix_millis(50)),
                                ..vsdeploy_domain::status::ServiceFacts::default()
                            },
                        };
                        (name.clone(), observed)
                    })
                    .collect();
                let status = vsdeploy_backend::InstanceStatus {
                    services,
                    autostart: true,
                    isolated: Some(true),
                    unread: None,
                };
                (plan.id(), status)
            })
            .collect())
    }
}
impl vsdeploy_backend::Logs for FakeDeploy {
    fn read(
        &self,
        _: &vsdeploy_domain::plan::Plan,
        request: &vsdeploy_backend::LogRequest<'_>,
        _: &mut dyn Work,
    ) -> Result<vsdeploy_backend::LogText, BackendError> {
        // A read after a cursor answers one line more and names the next
        // cursor, so a test sees the cursor carried both ways.
        let (text, cursor) = match request.after {
            None => (
                format!("2026-11-16T12:00:00.000Z app {} lines\n", request.lines),
                "c1",
            ),
            Some(after) => (
                format!("2026-11-16T12:00:01.000Z app after {after}\n"),
                "c2",
            ),
        };
        Ok(vsdeploy_backend::LogText {
            text: text.into_bytes(),
            truncated: false,
            cursor: vsdeploy_domain::logs::LogCursor::new(cursor).ok(),
            lost: false,
        })
    }
}
