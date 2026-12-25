//! The configuration family end to end without SSH: the client session
//! publishes, creates an Installation, downloads the Release's examples,
//! pushes a configuration set and pulls it back from the server core, whose
//! worker runs in the test with a fake backend.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, path::Path};
    use vsdeploy_backend::{
        Artifacts, BackendError, BuildRequest, Built, Completed, Definitions, Launcher,
        NativeCommand, Quiescence, RunError, SnapshotFiles, StoredImage, Work,
    };
    use vsdeploy_client::{session::Session, transport::Connection};
    use vsdeploy_domain::{
        ConfigName, Digest, InstallationId, OperationId, ProjectId, RelativePath, ReleaseId,
        StoreName, Timestamp, Version,
        config_set::ConfigSet,
        manifest::{BackendKind, IDENTITY_PATH, MANIFEST_PATH, ProjectDefinition, identity_file},
        operation::{
            OperationRequest, OperationResult, OperationState,
            command::{InstallationCreate, ReleasePublish, RevisionCreate},
        },
        payload::Payload,
        release::{ArtifactIdentity, SourceProvenance},
        source::{FileMode, INVENTORY_PATH, InventoryEntry, SourceInventory},
    };
    use vsdeploy_protocol::{
        ClientRequest, ConfigDownload, ExamplesDownload, QueryRequest, QueryResult,
        ReleaseExamples, Reply, RevisionConfigGet, Submission,
    };
    use vsdeploy_server_core::{
        pipeline::{Clock, Pipeline, PipelineError, Ports, RunOutcome},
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

    #[derive(Default)]
    struct Launches(RefCell<Vec<OperationId>>);
    impl Launcher for Launches {
        fn launch(&self, operation: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
            self.0.borrow_mut().push(operation);
            Ok(())
        }
        fn running(&self, _: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
            Ok(false)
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
        fn build(
            &self,
            request: &BuildRequest<'_>,
            _: &mut dyn Work,
        ) -> Result<Built, BackendError> {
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

    fn version() -> Version {
        Version::new(env!("CARGO_PKG_VERSION")).unwrap()
    }

    fn name() -> StoreName {
        StoreName::new("main").unwrap()
    }

    /// Serve one session of the Store in a thread; returns the client side.
    fn connect(home: &Path) -> (Connection, std::thread::JoinHandle<()>) {
        let stores = StoresDir::of_home(home);
        let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            let output = server.try_clone().unwrap();
            let opened = session::open(&stores, &name(), &version(), server, output).unwrap();
            let Some((mut store, connection)) = opened else {
                return;
            };
            let launcher = Launches::default();
            let mut work_for = |_| Ok::<Box<dyn Work>, PipelineError>(Box::new(Notes));
            let session = ServerSession {
                store: &mut store,
                clock: &Clock100,
                version: version(),
                launcher: &launcher,
                quiescence: &Backend,
                work_for: &mut work_for,
                mutations: Ok(()),
                probe: None,
            };
            session::serve(session, connection).unwrap();
        });
        client.set_nonblocking(true).unwrap();
        let client = tokio::net::UnixStream::from_std(client).unwrap();
        let (read, write) = client.into_split();
        (
            Connection::from_streams(Box::pin(write), Box::pin(read)),
            thread,
        )
    }

    /// Run an accepted operation as its worker would.
    fn work(home: &Path, operation: OperationId) -> OperationState {
        let mut store = Store::open(&StoresDir::of_home(home), &name()).unwrap();
        let mut pipeline = Pipeline::new(&mut store, &Clock100, version());
        let mut notes = Notes;
        let mut ports = Ports {
            artifacts: &Backend,
            definitions: &Backend,
            quiescence: &Backend,
            deploy: None,
            work: &mut notes,
        };
        let RunOutcome::Finished(state) = pipeline.run(operation, &mut ports).unwrap() else {
            panic!("the operation had finished already");
        };
        state
    }

    fn source_archive(project: ProjectId) -> Vec<u8> {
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

    /// One session: submit `request` (with `upload`), then let its worker run.
    async fn operate(
        home: &Path,
        project: ProjectId,
        request: OperationRequest,
        upload: Option<&[u8]>,
    ) -> OperationResult {
        let store = Store::open(&StoresDir::of_home(home), &name())
            .unwrap()
            .info()
            .id;
        let (connection, thread) = connect(home);
        let mut session = Session::start(connection, store).await.unwrap();
        let submission = Submission {
            operation: OperationId::generate(),
            expected_project: Some(project),
            request,
        };
        if let (Some(bytes), Some(content)) = (upload, submission.request.info().content()) {
            let path = home.join("upload");
            std::fs::write(&path, bytes).unwrap();
            session.put(project, content, &path).await.unwrap();
        }
        let body = ClientRequest::Submit(submission.clone());
        let reply = session.request(body).await.unwrap();
        assert!(matches!(reply, Reply::Accepted(_)), "{reply:?}");
        session.close().await.unwrap();
        thread.join().unwrap();
        let state = work(home, submission.operation);
        let OperationState::Succeeded { result } = state else {
            panic!("expected a success, got {state:?}");
        };
        result
    }

    /// One session: ask `query` and return the answer with its bytes.
    async fn download(
        home: &Path,
        project: ProjectId,
        query: QueryRequest,
    ) -> (QueryResult, Vec<u8>) {
        let store = Store::open(&StoresDir::of_home(home), &name())
            .unwrap()
            .info()
            .id;
        let (connection, thread) = connect(home);
        let mut session = Session::start(connection, store).await.unwrap();
        let answer = session.query(Some(project), query).await.unwrap();
        // The session goes on after a download.
        let after = session
            .request(ClientRequest::Status {
                operation: OperationId::generate(),
            })
            .await;
        assert!(after.is_err(), "an unknown operation is not found");
        session.close().await.unwrap();
        thread.join().unwrap();
        answer
    }

    /// A new Store with a published Release and an Installation.
    async fn installed(home: &Path) -> (ProjectId, ReleaseId, InstallationId) {
        let stores = StoresDir::of_home(home);
        Store::init(
            &stores,
            &name(),
            BackendKind::PodmanQuadlet,
            Timestamp::from_unix_millis(1),
        )
        .unwrap();
        let project = ProjectId::generate();
        let archive = source_archive(project);
        let publish = ReleasePublish {
            project_name: "fixture".parse().unwrap(),
            package: Payload::of(&archive).unwrap(),
            no_cache: false,
        };
        let OperationResult::Release(release) =
            operate(home, project, publish.into(), Some(&archive)).await
        else {
            panic!("a publish returns its Release");
        };
        let create = InstallationCreate {
            name: "main".parse().unwrap(),
        };
        let OperationResult::Installation(installation) =
            operate(home, project, create.into(), None).await
        else {
            panic!("a create returns its Installation");
        };

        (project, release, installation)
    }

    /// D27a over a real session: a prefix of the Revision resolves in its
    /// Installation, which the lookup names by its name. The prefix is as
    /// long as an ID is shown: a shorter one of decimal digits alone, which
    /// a random ID starts with now and then, is a Revision number (D35).
    async fn prefix_resolves(
        home: &Path,
        project: ProjectId,
        installation: InstallationId,
        revision: vsdeploy_domain::RevisionId,
    ) {
        let resolve = vsdeploy_protocol::selector::Resolve {
            lookups: vec![vsdeploy_protocol::selector::Lookup::Revision {
                installation: "main".parse().unwrap(),
                revision: vsdeploy_protocol::selector::RevisionLookup::Named(
                    vsdeploy_domain::reference::shortened(
                        &revision.to_string(),
                        vsdeploy_domain::reference::SHOWN_DIGITS,
                    )
                    .parse()
                    .unwrap(),
                ),
            }],
        };
        let (answer, _) = download(home, project, resolve.into()).await;
        let QueryResult::Resolved(resolved) = answer else {
            panic!("a resolution answers with references");
        };
        assert_eq!(
            resolved.found[0].reference,
            vsdeploy_domain::Reference::Revision {
                installation,
                revision
            }
        );
    }

    #[tokio::test]
    async fn a_configuration_is_pushed_and_pulled_through_the_server_core() {
        let home = tempfile::tempdir().unwrap();
        let (project, release, installation) = installed(home.path()).await;
        let (answer, bytes) =
            download(home.path(), project, ReleaseExamples { release }.into()).await;
        assert!(matches!(
            answer,
            QueryResult::Examples(ExamplesDownload { .. })
        ));
        let examples = ConfigSet::decode(&bytes).unwrap();
        let name: ConfigName = "app.env".parse().unwrap();
        assert_eq!(examples.files()[&name], b"TOKEN=example\n");

        let files: BTreeMap<_, _> = [(name.clone(), b"TOKEN=real\n".to_vec())].into();
        let set = ConfigSet::new(files).unwrap().encode().unwrap();
        let push = RevisionCreate {
            installation,
            release,
            configs: Payload::of(&set).unwrap(),
            settings: vsdeploy_domain::settings::InstallationSettings::default(),
            base: None,
            allow_stale: false,
        };
        let OperationResult::Revision(revision) =
            operate(home.path(), project, push.into(), Some(&set)).await
        else {
            panic!("a push returns its Revision");
        };

        let pull = RevisionConfigGet {
            installation,
            revision: None,
        };
        let (answer, bytes) = download(home.path(), project, pull.into()).await;
        let QueryResult::Config(ConfigDownload {
            revision: pulled,
            base,
            ..
        }) = answer
        else {
            panic!("a pull answers with the configuration");
        };
        assert_eq!(pulled, revision);
        assert_eq!(
            base,
            vsdeploy_domain::RevisionNumber::FIRST,
            "the base of the next push"
        );
        assert_eq!(bytes, set, "the same canonical encoding comes back");

        prefix_resolves(home.path(), project, installation, revision).await;
    }
}
