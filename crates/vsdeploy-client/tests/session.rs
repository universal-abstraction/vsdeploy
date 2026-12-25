//! The client session against the server core's session, over a socket pair:
//! both sides of the protocol together, without SSH.

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::Path};
    use vsdeploy_backend::{
        BackendError, Completed, Launcher, NativeCommand, Quiescence, RunError, Work,
    };
    use vsdeploy_client::{ClientError, session::Session, transport::Connection};
    use vsdeploy_domain::{
        OperationId, ProjectId, StoreId, StoreName, Timestamp, Version,
        manifest::BackendKind,
        operation::{OperationState, command::ReleasePublish},
        payload::Payload,
    };
    use vsdeploy_protocol::{
        ClientRequest, ErrorCode, PageLimit, QueryResult, ReleaseList, Reply, Submission,
    };
    use vsdeploy_server_core::{
        pipeline::{Clock, PipelineError},
        session::{self, Session as ServerSession},
        store::{Store, StoresDir},
    };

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
        fn running(&self, operation: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
            Ok(self.0.borrow().contains(&operation))
        }
    }

    impl Quiescence for Launches {
        fn settle(&self, _: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
            Ok(())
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

    fn serve(stores: &StoresDir, name: &StoreName, stream: std::os::unix::net::UnixStream) {
        let version = Version::new(env!("CARGO_PKG_VERSION")).unwrap();
        let output = stream.try_clone().unwrap();
        let opened = session::open(stores, name, &version, stream, output).unwrap();
        let Some((mut store, connection)) = opened else {
            return;
        };
        let launcher = Launches::default();
        let mut work_for = |_| Ok::<Box<dyn Work>, PipelineError>(Box::new(Notes));
        let session = ServerSession {
            store: &mut store,
            clock: &Clock100,
            version,
            launcher: &launcher,
            quiescence: &launcher,
            work_for: &mut work_for,
            mutations: Ok(()),
            probe: None,
        };
        session::serve(session, connection).unwrap();
    }

    /// Serve one session of a new Store in a thread; returns the client side.
    fn server(home: &Path) -> (StoreId, Connection, std::thread::JoinHandle<()>) {
        let stores = StoresDir::of_home(home);
        let name = StoreName::new("main").unwrap();
        let created = Timestamp::from_unix_millis(1);
        let info = Store::init(&stores, &name, BackendKind::PodmanQuadlet, created).unwrap();
        let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || serve(&stores, &name, server));
        client.set_nonblocking(true).unwrap();
        let client = tokio::net::UnixStream::from_std(client).unwrap();
        let (read, write) = client.into_split();
        let connection = Connection::from_streams(Box::pin(write), Box::pin(read));
        (info.id, connection, thread)
    }

    /// Put a publish's archive, then submit it (D28): the session only checks
    /// the bytes against their announcement and accepts the command.
    async fn publish(session: &mut Session, home: &Path) -> ProjectId {
        let archive = home.join("sources.tar");
        std::fs::write(&archive, b"bytes checked only against their digest").unwrap();
        let project = ProjectId::generate();
        let submission = Submission {
            operation: OperationId::generate(),
            expected_project: Some(project),
            request: ReleasePublish {
                project_name: "fixture".parse().unwrap(),
                package: Payload::of(&std::fs::read(&archive).unwrap()).unwrap(),
                no_cache: false,
            }
            .into(),
        };
        let content = submission.request.info().content().unwrap();
        session.put(project, content, &archive).await.unwrap();
        let body = ClientRequest::Submit(submission.clone());
        let reply = session.request(body).await.unwrap();
        let Reply::Accepted(view) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(view.operation, submission.operation);
        assert_eq!(view.state, OperationState::Accepted);
        project
    }

    #[tokio::test]
    async fn a_client_session_submits_uploads_and_reads_through_the_server_core() {
        let home = tempfile::tempdir().unwrap();
        let (store, connection, thread) = server(home.path());
        let mut session = Session::start(connection, store).await.unwrap();
        assert_eq!(session.server_version().as_str(), env!("CARGO_PKG_VERSION"));
        let project = publish(&mut session, home.path()).await;

        let limit = PageLimit::new(5).unwrap();
        let query = ReleaseList {
            limit,
            before: None,
        }
        .into();
        let reply = session
            .request(ClientRequest::Query {
                project: Some(project),
                query,
            })
            .await
            .unwrap();
        assert!(
            matches!(reply, Reply::Query(QueryResult::Releases(page)) if page.releases.is_empty())
        );

        let operation = OperationId::generate();
        let error = session
            .request(ClientRequest::Status { operation })
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                ClientError::Server {
                    code: ErrorCode::NotFound,
                    ..
                }
            ),
            "{error}"
        );
        drop(session);
        thread.join().unwrap();
    }

    #[tokio::test]
    async fn a_session_with_another_store_is_refused_with_its_code() {
        let home = tempfile::tempdir().unwrap();
        let (_, connection, thread) = server(home.path());
        let error = Session::start(connection, StoreId::generate())
            .await
            .err()
            .unwrap();
        assert!(
            matches!(
                error,
                ClientError::Server {
                    code: ErrorCode::StoreMismatch,
                    ..
                }
            ),
            "{error}"
        );
        thread.join().unwrap();
    }
}
