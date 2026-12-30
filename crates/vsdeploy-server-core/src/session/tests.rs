use super::*;
use crate::{
    store::testing::{Fixture, MANIFEST, PROJECT, name, store_of_080},
    testing::{FakeLauncher, FakeQuiescence, FakeWork, FixedClock, source_archive},
};
use vsdeploy_backend::{BackendError, Work};
use vsdeploy_domain::{
    StoreId,
    operation::{OperationState, command::ReleasePublish},
    payload::{Content, Payload},
};
use vsdeploy_protocol::{
    ChangeCursor, ClientRequest, FrameDecoder, PageLimit, QueryResult, ReleaseList, append_chunk,
    encode,
};

/// Frames a client sends, built up front.
#[derive(Default)]
struct Script(Vec<u8>);
impl Script {
    fn hello(mut self, protocol: u32, expected: Option<StoreId>) -> Self {
        let hello = Hello {
            protocol,
            client_version: Version::new("0.8.0").unwrap(),
            expected_store: expected,
        };
        encode(&hello, &mut self.0).unwrap();
        self
    }
    fn request(mut self, id: u32, body: ClientRequest) -> Self {
        let message = ClientMessage::Request {
            id: RequestId::new(id),
            body,
        };
        encode(&message, &mut self.0).unwrap();
        self
    }
    fn ping(mut self, number: u32) -> Self {
        encode(&ClientMessage::Ping(number), &mut self.0).unwrap();
        self
    }
    /// A `Put` of `content` with `bytes` as its chunks (D28).
    fn put(self, id: u32, content: Content, bytes: &[u8]) -> Self {
        self.request(
            id,
            ClientRequest::Put {
                project: PROJECT,
                content,
            },
        )
        .chunks(id, bytes)
    }
    fn chunks(mut self, id: u32, bytes: &[u8]) -> Self {
        for part in bytes.chunks(1000) {
            append_chunk(RequestId::new(id), part, &mut self.0).unwrap();
        }
        self
    }
}

/// A chunk the server sent: the number of messages before it, its request
/// and its bytes.
type Chunk = (usize, RequestId, Vec<u8>);

/// What the server answered: the handshake reply, then its messages, and the
/// chunks of downloads.
fn replies(bytes: &[u8]) -> (HelloReply, Vec<ServerMessage>, Vec<Chunk>) {
    let mut decoder = FrameDecoder::default();
    decoder.push(bytes);
    let mut frames = std::iter::from_fn(|| decoder.next_frame().unwrap());
    let Some(Frame::Message(first)) = frames.next() else {
        panic!("the server starts with its handshake reply");
    };
    let hello = decode(&first).unwrap();
    let (mut messages, mut chunks) = (Vec::new(), Vec::new());
    for frame in frames {
        match frame {
            Frame::Message(body) => messages.push(decode(&body).unwrap()),
            Frame::Chunk { stream, data } => chunks.push((messages.len(), stream, data)),
        }
    }
    (hello, messages, chunks)
}

/// What a session wrote, while it may still write.
#[derive(Clone, Default)]
struct Output(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Host {
    fixture: Fixture,
    launcher: FakeLauncher,
    quiescence: FakeQuiescence,
    mutations: Result<(), String>,
    /// The chunks of the last session.
    chunks: Vec<Chunk>,
}
impl Host {
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            launcher: FakeLauncher::default(),
            quiescence: FakeQuiescence::default(),
            mutations: Ok(()),
            chunks: Vec::new(),
        }
    }
    fn serve(
        &mut self,
        script: Script,
    ) -> (HelloReply, Vec<ServerMessage>, Result<(), SessionError>) {
        let output = Output::default();
        let stores = self.fixture.stores();
        let mutations = self.mutations.clone();
        let result = session(
            &stores,
            (&self.launcher, &self.quiescence),
            mutations,
            script,
            output.clone(),
        );
        let output = output.0.lock().unwrap();
        let (hello, messages, chunks) = replies(&output);
        self.chunks = chunks;
        (hello, messages, result)
    }
}

/// What one `vsd-server session` of the Store `main` does.
fn session(
    stores: &StoresDir,
    (launcher, quiescence): (&dyn Launcher, &dyn Quiescence),
    mutations: Result<(), String>,
    script: Script,
    output: Output,
) -> Result<(), SessionError> {
    let version = Version::new("0.9.0").unwrap();
    let input = std::io::Cursor::new(script.0);
    let Some((mut store, connection)) = open(stores, &name(), &version, input, output)? else {
        return Ok(());
    };
    let mut work_for = |_| Ok(Box::new(FakeWork::default()) as Box<dyn Work>);
    let session = Session {
        store: &mut store,
        clock: &FixedClock,
        version,
        launcher,
        quiescence,
        work_for: &mut work_for,
        mutations,
        probe: None,
        commands: None,
    };
    serve(session, connection)
}

fn archive(archive: &[u8]) -> Content {
    Content::SourceArchive(Payload::of(archive).unwrap())
}

fn publish(archive: &[u8]) -> Submission {
    Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(PROJECT),
        request: ReleasePublish {
            project_name: "fixture".parse().unwrap(),
            package: Payload::of(archive).unwrap(),
            no_cache: false,
        }
        .into(),
    }
}

fn body(message: &ServerMessage) -> &Reply {
    match message {
        ServerMessage::Reply { body, .. } => body,
        ServerMessage::Pong(_) | ServerMessage::Closing(_) | ServerMessage::Exec(_) => {
            panic!("expected a reply, got {message:?}")
        }
    }
}

#[test]
fn a_session_with_another_protocol_or_store_is_refused_after_the_reply() {
    let mut host = Host::new();
    let (hello, messages, result) = host.serve(Script::default().hello(PROTOCOL + 1, None).ping(1));
    assert!(hello.refused.unwrap().contains("protocol"));
    let left = messages;
    assert!(left.is_empty(), "{left:?}");
    assert!(result.is_ok());
    let (hello, _, _) = host.serve(Script::default().hello(PROTOCOL, Some(StoreId::generate())));
    assert!(hello.refused.unwrap().contains("not the expected"));
    let store = host.fixture.info().id;
    let (hello, _, _) = host.serve(Script::default().hello(PROTOCOL, Some(store)));
    assert_eq!((hello.refused, hello.store), (None, Some(store)));
}

/// Each side is told which one to upgrade: an older vsd must not be sent to
/// put its server over a newer one.
#[test]
fn a_refused_protocol_names_the_side_to_upgrade() {
    let mut host = Host::new();
    let mut refused = |protocol| {
        let (hello, _, _) = host.serve(Script::default().hello(protocol, None));
        hello.refused.unwrap()
    };
    let older = refused(PROTOCOL - 1);
    assert!(
        older.contains("upgrade vsd on the client to 0.9.0"),
        "{older}"
    );
    let newer = refused(PROTOCOL + 1);
    assert!(
        newer.ends_with("install the client's version on the server"),
        "{newer}"
    );
}

/// D42: the session that a Store of 0.8.0 is migrated for is one that goes on.
#[test]
fn only_an_accepted_session_migrates_the_store() {
    let (_home, stores) = store_of_080();
    let schema = || {
        let store = FoundStore::open(&stores, &name()).unwrap();
        store.schema().unwrap()
    };
    let launcher = FakeLauncher::default();
    for hello in [
        Script::default().hello(PROTOCOL - 1, None),
        Script::default().hello(PROTOCOL, Some(StoreId::generate())),
    ] {
        let output = Output::default();
        session(
            &stores,
            (&launcher, &FakeQuiescence::default()),
            Ok(()),
            hello,
            output.clone(),
        )
        .unwrap();
        let (hello, _, _) = replies(&output.0.lock().unwrap());
        assert!(hello.refused.is_some() && hello.store.is_some());
        assert_eq!(schema(), 11);
    }
    let output = Output::default();
    let hello = Script::default().hello(PROTOCOL, None);
    session(
        &stores,
        (&launcher, &FakeQuiescence::default()),
        Ok(()),
        hello,
        output.clone(),
    )
    .unwrap();
    assert_eq!(replies(&output.0.lock().unwrap()).0.refused, None);
    assert_eq!(schema(), 18);
}

/// The client hears why there is no session, and never a path of the host.
#[test]
fn a_store_that_does_not_open_is_named_in_the_handshake() {
    let refused = |stores: &StoresDir| {
        let output = Output::default();
        let hello = Script::default().hello(PROTOCOL, None);
        let launcher = FakeLauncher::default();
        let result = session(
            stores,
            (&launcher, &FakeQuiescence::default()),
            Ok(()),
            hello,
            output.clone(),
        );
        assert!(matches!(result, Err(SessionError::Store(_))), "{result:?}");
        let (hello, _, _) = replies(&output.0.lock().unwrap());
        assert_eq!(hello.store, None);
        hello.refused.unwrap()
    };
    let empty = tempfile::tempdir().unwrap();
    let missing = refused(&StoresDir::of_home(empty.path()));
    assert_eq!(missing, "Store main does not exist");
    let fixture = Fixture::new();
    let root = fixture.store.root().path().to_path_buf();
    let database = rusqlite::Connection::open(root.join("store.sqlite3")).unwrap();
    database.pragma_update(None, "user_version", 19).unwrap();
    let newer = refused(&fixture.stores());
    assert!(
        newer.starts_with("Store schema 19, this server needs 18"),
        "{newer}"
    );
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o750);
    std::fs::set_permissions(&root, open).unwrap();
    let unsafe_directory = refused(&fixture.stores());
    assert_eq!(
        unsafe_directory,
        "Store main cannot be opened; the check of the host says why"
    );
    let broken = Refusal::Store(StoreError::Unsafe {
        path: root,
        reason: "is no directory",
    });
    assert_eq!(
        broken.told(&name(), true),
        "Store main cannot be opened: the file system it is on is full. What runs goes on; remove \
         other files there first, a few MiB are enough"
    );
}

#[test]
fn a_publish_is_put_then_accepted_and_launched() {
    let mut host = Host::new();
    let bytes = source_archive(PROJECT, MANIFEST);
    let submission = publish(&bytes);
    let id = submission.operation;
    let script = Script::default()
        .hello(PROTOCOL, None)
        .ping(7)
        .put(9, archive(&bytes), &bytes)
        .request(1, ClientRequest::Submit(submission.clone().into()))
        .request(2, ClientRequest::Status { operation: id })
        .request(3, ClientRequest::Submit(submission.into()))
        .request(
            4,
            ClientRequest::Changes {
                project: PROJECT,
                since: ChangeCursor::START,
                limit: PageLimit::new(10).unwrap(),
            },
        )
        .request(
            5,
            ClientRequest::Query {
                project: Some(PROJECT),
                query: ReleaseList {
                    limit: PageLimit::new(10).unwrap(),
                    before: None,
                }
                .into(),
            },
        );
    let (_, mut messages, result) = host.serve(script);
    result.unwrap();
    assert_eq!(messages[0], ServerMessage::Pong(7));
    assert_eq!(body(&messages[1]), &Reply::Stored(archive(&bytes)));
    messages.remove(1);
    let Reply::Accepted(view) = body(&messages[1]) else {
        panic!("{:?}", messages[1]);
    };
    assert_eq!(
        (view.operation, &view.state),
        (id, &OperationState::Accepted)
    );
    assert_eq!(*host.launcher.running.borrow(), [id]);
    assert!(matches!(body(&messages[2]), Reply::Status(view) if view.operation == id));
    assert!(matches!(body(&messages[3]), Reply::Accepted(view) if view.operation == id));
    assert_eq!(host.launcher.running.borrow().len(), 1);
    assert!(matches!(body(&messages[4]), Reply::Changes(page) if page.records.len() == 1));
    assert!(
        matches!(body(&messages[5]), Reply::Query(QueryResult::Releases(page)) if page.releases.is_empty())
    );
    let package = Payload::of(&bytes).unwrap().digest();
    assert!(host.fixture.store.root().source(package).is_file());
}

#[test]
fn an_unprepared_host_refuses_submissions_but_answers_reads() {
    let mut host = Host::new();
    host.mutations = Err("example is not ready for vsd".to_owned());
    let bytes = source_archive(PROJECT, MANIFEST);
    let submission = publish(&bytes);
    let id = submission.operation;
    let script = Script::default()
        .hello(PROTOCOL, None)
        .put(9, archive(&bytes), &bytes)
        .request(1, ClientRequest::Submit(submission.into()))
        .request(2, ClientRequest::Status { operation: id });
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    let refused = (ErrorCode::Refused, "example is not ready for vsd");
    let Reply::Error(put) = body(&messages[0]) else {
        panic!("{:?}", messages[0]);
    };
    assert_eq!((put.code, put.message.as_str()), refused);
    let Reply::NotAccepted(error) = body(&messages[1]) else {
        panic!("{:?}", messages[1]);
    };
    assert_eq!((error.code, error.message.as_str()), refused);
    assert!(matches!(body(&messages[2]), Reply::Error(error) if error.code == ErrorCode::NotFound));
    assert!(host.launcher.running.borrow().is_empty());
}

#[test]
fn an_unprepared_host_answers_a_replay_with_its_stored_state() {
    let mut host = Host::new();
    let bytes = source_archive(PROJECT, MANIFEST);
    let submission = publish(&bytes);
    let id = submission.operation;
    let first = Script::default()
        .hello(PROTOCOL, None)
        .put(9, archive(&bytes), &bytes)
        .request(1, ClientRequest::Submit(submission.clone().into()));
    let (_, messages, result) = host.serve(first);
    result.unwrap();
    assert!(matches!(body(&messages[1]), Reply::Accepted(view) if view.operation == id));
    host.mutations = Err("example is not ready for vsd".to_owned());
    let mut changed = submission.clone();
    changed.expected_project = Some(vsdeploy_domain::ProjectId::generate());
    let again = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(submission.into()))
        .request(2, ClientRequest::Submit(changed.into()))
        .request(3, ClientRequest::Submit(publish(&bytes).into()));
    let (_, messages, result) = host.serve(again);
    result.unwrap();
    assert!(
        matches!(body(&messages[0]), Reply::Accepted(view) if view.operation == id),
        "{messages:?}"
    );
    assert!(
        matches!(body(&messages[1]), Reply::NotAccepted(error) if error.code == ErrorCode::RequestMismatch),
        "{messages:?}"
    );
    assert!(
        matches!(body(&messages[2]), Reply::NotAccepted(error) if error.code == ErrorCode::Refused),
        "{messages:?}"
    );
    assert_eq!(*host.launcher.running.borrow(), [id]);
}

#[test]
fn content_that_differs_from_its_announcement_is_refused_and_dropped() {
    let mut host = Host::new();
    let bytes = source_archive(PROJECT, MANIFEST);
    let mut changed = bytes.clone();
    changed[600] ^= 1;
    let script = Script::default()
        .hello(PROTOCOL, None)
        .put(1, archive(&bytes), &changed)
        .request(2, ClientRequest::Submit(publish(&bytes).into()));
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(
        matches!(body(&messages[0]), Reply::Error(error) if error.code == ErrorCode::InvalidRequest),
        "{messages:?}"
    );
    assert!(
        matches!(body(&messages[1]), Reply::NotAccepted(error) if error.code == ErrorCode::NotFound),
        "a submission needs content put in its session"
    );
    let root = host.fixture.store.root();
    assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);
    assert!(!root.source(Payload::of(&bytes).unwrap().digest()).exists());
}

#[test]
fn a_chunk_without_an_open_upload_ends_the_session() {
    let mut host = Host::new();
    let script = Script::default().hello(PROTOCOL, None).chunks(9, b"x");
    let (_, messages, result) = host.serve(script);
    assert!(
        matches!(result, Err(SessionError::Protocol(_))),
        "{result:?}"
    );
    assert_eq!(
        messages,
        [ServerMessage::Closing(SessionEnd::Violation)],
        "the client is told why"
    );
}

struct BrokenLauncher;
impl Launcher for BrokenLauncher {
    fn launch(&self, _: OperationId, _: &mut dyn Work) -> Result<(), BackendError> {
        Err(BackendError::failed("starting the worker"))
    }
    fn running(&self, _: OperationId, _: &mut dyn Work) -> Result<bool, BackendError> {
        Ok(false)
    }
}

#[test]
fn an_operation_whose_worker_cannot_start_fails_with_the_reason() {
    let fixture = Fixture::new();
    let bytes = source_archive(PROJECT, MANIFEST);
    let submission = publish(&bytes);
    let script = Script::default()
        .hello(PROTOCOL, None)
        .put(9, archive(&bytes), &bytes)
        .request(1, ClientRequest::Submit(submission.into()));
    let output = Output::default();
    let stores = fixture.stores();
    session(
        &stores,
        (&BrokenLauncher, &FakeQuiescence::default()),
        Ok(()),
        script,
        output.clone(),
    )
    .unwrap();
    let (_, messages, _) = replies(&output.0.lock().unwrap());
    let Reply::Accepted(view) = body(&messages[1]) else {
        panic!("{:?}", messages[1]);
    };
    let OperationState::Failed { error, .. } = &view.state else {
        panic!("{view:?}");
    };
    assert!(
        error.as_str().starts_with("cannot start the worker"),
        "{error:?}"
    );
}

#[test]
fn a_terminal_acceptance_and_status_include_the_same_release_detail() {
    let mut host = Host::new();
    let archive = crate::testing::configured_archive();
    let mut submission = publish(&archive);
    let (id, _) = crate::testing::run_command(
        &mut host.fixture.store,
        submission.request.clone(),
        Some(&archive),
        &crate::testing::FakeArtifacts::default(),
    );
    submission.operation = id;
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(submission.into()))
        .request(2, ClientRequest::Status { operation: id });
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    let (Reply::Accepted(accepted), Reply::Status(status)) =
        (body(&messages[0]), body(&messages[1]))
    else {
        panic!("expected acceptance followed by status");
    };
    assert_eq!(accepted, status);
    assert!(matches!(
        accepted.detail.as_deref(),
        Some(vsdeploy_protocol::OperationDetail::Published(_))
    ));
    assert!(host.launcher.running.borrow().is_empty());
}

#[test]
fn a_download_follows_its_answer_in_chunks() {
    let mut host = Host::new();
    let archive = crate::testing::configured_archive();
    let request = ReleasePublish {
        project_name: "fixture".parse().unwrap(),
        package: Payload::of(&archive).unwrap(),
        no_cache: false,
    };
    let artifacts = crate::testing::FakeArtifacts::default();
    let (_, state) = crate::testing::run_command(
        &mut host.fixture.store,
        request.into(),
        Some(&archive),
        &artifacts,
    );
    let OperationState::Succeeded {
        result: vsdeploy_domain::operation::OperationResult::Release(release),
    } = state
    else {
        panic!("expected a Release, got {state:?}");
    };
    let query = ClientRequest::Query {
        project: Some(PROJECT),
        query: vsdeploy_protocol::ReleaseExamples { release }.into(),
    };
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, query)
        .ping(7);
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    let Reply::Query(QueryResult::Examples(answer)) = body(&messages[0]) else {
        panic!("expected the examples, got {messages:?}");
    };
    assert!(matches!(messages[1], ServerMessage::Pong(7)));
    let bytes: Vec<u8> = host
        .chunks
        .iter()
        .inspect(|(before, stream, _)| {
            assert_eq!(
                (*before, *stream),
                (1, RequestId::new(1)),
                "right after the answer"
            );
        })
        .flat_map(|(_, _, data)| data.clone())
        .collect();
    assert_eq!(Payload::of(&bytes).unwrap(), answer.payload);
    assert_eq!(
        vsdeploy_domain::config_set::ConfigSet::decode(&bytes)
            .unwrap()
            .files()
            .len(),
        2
    );
}

#[test]
fn content_above_its_limit_is_refused_before_it_is_read() {
    let (mut host, installation) = host_with_installation();
    let limit = vsdeploy_domain::config_set::CONFIG_SET_MAX_BYTES;
    let content = Content::ConfigSet {
        installation,
        payload: Payload::new(limit + 1, vsdeploy_domain::Digest::of(b"")).unwrap(),
    };
    let script = Script::default().hello(PROTOCOL, None).request(
        1,
        ClientRequest::Put {
            project: PROJECT,
            content,
        },
    );
    let (_, messages, _) = host.serve(script);
    let Reply::Error(error) = body(&messages[0]) else {
        panic!("expected a refusal, got {messages:?}");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.contains("at most"), "{}", error.message);
}

/// A Host with an Installation, after the session that recovers the
/// fixture's unfinished create, so later changes are the test's own.
fn host_with_installation() -> (Host, vsdeploy_domain::InstallationId) {
    let mut host = Host::new();
    let installation = crate::store::testing::installed(&mut host.fixture, "main");
    host.serve(Script::default().hello(PROTOCOL, None))
        .2
        .unwrap();
    (host, installation)
}

fn change_count(host: &Host) -> usize {
    let db = host.fixture.store.read().unwrap();
    crate::store::changes::page(&db, PROJECT, 0, 500)
        .unwrap()
        .len()
}

/// D27b: a refusal before the commit is `NotAccepted` and leaves nothing of
/// the submission: no operation, change, worker, log or workspace.
#[test]
fn a_refused_submission_is_not_accepted_and_leaves_no_trace() {
    use vsdeploy_domain::operation::command::Prepare;
    let (mut host, installation) = host_with_installation();
    let before = change_count(&host);
    let unknown_revision = Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(PROJECT),
        request: Prepare {
            installation,
            revision: vsdeploy_domain::RevisionId::generate(),
            strategy: vsdeploy_domain::plan::Strategy::replace(std::collections::BTreeSet::new()),
            allow_rolled_back: false,
        }
        .into(),
    };
    let id = unknown_revision.operation;
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(unknown_revision.into()));
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    let Reply::NotAccepted(error) = body(&messages[0]) else {
        panic!("expected NotAccepted, got {messages:?}");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message.starts_with("Revision "), "{}", error.message);
    let root = host.fixture.store.root().clone();
    let db = host.fixture.store.read().unwrap();
    let store = host.fixture.store.info().id;
    assert!(journal::get(&db, store, id).unwrap().is_none());
    drop(db);
    assert_eq!(change_count(&host), before);
    assert!(host.launcher.running.borrow().is_empty());
    assert!(!root.log(id).exists());
    assert!(!root.workspace(id).exists());
}

/// D27b: a second operation on a busy Installation is refused the same way.
#[test]
fn a_busy_installation_refuses_without_recording() {
    use vsdeploy_domain::operation::command::Start;
    let (mut host, installation) = host_with_installation();
    let start = || Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(PROJECT),
        request: Start { installation }.into(),
    };
    let second = start();
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(start().into()))
        .request(2, ClientRequest::Submit(second.clone().into()));
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(
        matches!(body(&messages[0]), Reply::Accepted(_)),
        "{messages:?}"
    );
    assert!(
        matches!(body(&messages[1]), Reply::NotAccepted(error) if error.code == ErrorCode::Busy
            && error.message.contains("is busy with another operation, started ")
            && matches!(error.remedy.as_deref(), Some(vsdeploy_domain::Remedy::WaitFor(_)))),
        "{messages:?}"
    );
    let db = host.fixture.store.read().unwrap();
    let store = host.fixture.store.info().id;
    assert!(
        journal::get(&db, store, second.operation)
            .unwrap()
            .is_none()
    );
}

fn start(installation: InstallationId) -> Submission {
    Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(PROJECT),
        request: vsdeploy_domain::operation::command::Start { installation }.into(),
    }
}

/// An Installation kept busy by an operation whose worker died and that
/// recovery cannot end: the refusal names the operation and the reason.
#[test]
fn a_busy_refusal_says_why_the_running_operation_does_not_end() {
    let (mut host, installation) = host_with_installation();
    let first = start(installation);
    let submit = |submission: Submission| {
        Script::default()
            .hello(PROTOCOL, None)
            .request(1, ClientRequest::Submit(submission.into()))
    };
    host.serve(submit(first.clone())).2.unwrap();
    host.launcher.running.borrow_mut().clear();
    host.quiescence.stuck.borrow_mut().push(first.operation);
    let (_, messages, result) = host.serve(submit(start(installation)));
    result.unwrap();
    let Reply::NotAccepted(refused) = body(&messages[0]) else {
        panic!("{messages:?}");
    };
    assert_eq!(refused.code, ErrorCode::Busy);
    let named = refused.message.contains(&first.operation.to_string());
    assert!(
        named && refused.message.contains("ending the build"),
        "{}",
        refused.message
    );
}

/// A client waits with `Status` in one session: when the worker dies, the
/// answer is the outcome, without a new session.
#[test]
fn a_status_ends_an_operation_whose_worker_died() {
    let (mut host, installation) = host_with_installation();
    let submission = start(installation);
    let status = ClientRequest::Status {
        operation: submission.operation,
    };
    // The launcher of this session starts a worker that dies at once.
    host.launcher.dies.set(true);
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(submission.into()))
        .request(2, status);
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    let (Reply::Accepted(accepted), Reply::Status(status)) =
        (body(&messages[0]), body(&messages[1]))
    else {
        panic!("{messages:?}");
    };
    assert_eq!(accepted.state, OperationState::Accepted);
    assert_eq!(status.state, OperationState::Interrupted { phase: None });
}

/// A worker that died and an operation that cannot be ended: the client that
/// waits is told once a second look finds the same, and does not wait forever.
#[test]
fn a_status_says_why_an_abandoned_operation_does_not_end() {
    let (mut host, installation) = host_with_installation();
    let submission = start(installation);
    let id = submission.operation;
    host.launcher.dies.set(true);
    host.quiescence.stuck.borrow_mut().push(id);
    let status = || ClientRequest::Status { operation: id };
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(submission.into()))
        .request(2, status())
        .request(3, status());
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(
        matches!(body(&messages[1]), Reply::Status(_)),
        "{messages:?}"
    );
    let Reply::Error(error) = body(&messages[2]) else {
        panic!("{messages:?}");
    };
    assert_eq!(error.code, ErrorCode::Internal);
    assert_eq!(
        error.message,
        "its worker on the server is gone, and the server cannot record how it ended: ending what \
         the operation left running: ending the build failed"
    );
}

/// D28: a `Put` that ends with its session takes its file with it, and a
/// submission refers only to content put in its own session, so its answer
/// never tells whether the Store had the content.
#[test]
fn content_belongs_to_its_put_and_a_submission_to_its_session() {
    let mut host = Host::new();
    let bytes = source_archive(PROJECT, MANIFEST);
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(
            1,
            ClientRequest::Put {
                project: PROJECT,
                content: archive(&bytes),
            },
        )
        .chunks(1, &bytes[..100]);
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(messages.is_empty(), "{messages:?}");
    let root = host.fixture.store.root().clone();
    assert_eq!(std::fs::read_dir(root.incoming()).unwrap().count(), 0);
    assert!(!root.content(&archive(&bytes)).exists());

    let stored = Script::default()
        .hello(PROTOCOL, None)
        .put(1, archive(&bytes), &bytes);
    let (_, messages, _) = host.serve(stored);
    assert_eq!(body(&messages[0]), &Reply::Stored(archive(&bytes)));
    let elsewhere = publish(&bytes);
    let script = Script::default()
        .hello(PROTOCOL, None)
        .request(1, ClientRequest::Submit(elsewhere.clone().into()));
    let (_, messages, _) = host.serve(script);
    assert!(
        matches!(body(&messages[0]), Reply::NotAccepted(error) if error.code == ErrorCode::NotFound),
        "{messages:?}"
    );
    assert!(host.launcher.running.borrow().is_empty());
}

/// D28: a configuration set is put for an Installation of the session's
/// Project only.
#[test]
fn a_configuration_set_is_put_only_for_an_installation_of_the_project() {
    let (mut host, installation) = host_with_installation();
    let set = |installation| Content::ConfigSet {
        installation,
        payload: Payload::of(b"set").unwrap(),
    };
    // A real Installation, of another Project of the same Store.
    let foreign = crate::store::testing::installed_in(
        &mut host.fixture,
        vsdeploy_domain::ProjectId::generate(),
        "main",
    );
    let script = Script::default()
        .hello(PROTOCOL, None)
        .put(1, set(foreign), b"set")
        .put(2, set(installation), b"set");
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(
        matches!(body(&messages[0]), Reply::Error(error) if error.code == ErrorCode::NotFound),
        "{messages:?}"
    );
    assert_eq!(body(&messages[1]), &Reply::Stored(set(installation)));
    let root = host.fixture.store.root();
    assert!(root.content(&set(installation)).is_file());
    assert!(!root.content(&set(foreign)).exists());

    // One that is being removed takes no more secrets.
    let db = host.fixture.store.read().unwrap();
    let mut removing = crate::store::installations::get(&db, installation)
        .unwrap()
        .unwrap();
    drop(db);
    removing.begin_removal(removing.created_by()).unwrap();
    let mut tx = host.fixture.store.write().unwrap();
    crate::store::installations::update(&mut tx, &removing).unwrap();
    tx.commit().unwrap();
    let script = Script::default()
        .hello(PROTOCOL, None)
        .put(1, set(installation), b"set");
    let (_, messages, result) = host.serve(script);
    result.unwrap();
    assert!(
        matches!(body(&messages[0]), Reply::Error(error) if error.code == ErrorCode::Refused),
        "{messages:?}"
    );
}

/// D28: a session collects what nothing owns when it starts, such as the
/// file of a `Put` whose session was killed.
#[test]
fn a_session_collects_files_left_by_a_killed_one() {
    let mut host = Host::new();
    let root = host.fixture.store.root().clone();
    std::fs::create_dir_all(root.incoming()).unwrap();
    let left = root.incoming().join("killed.part");
    std::fs::write(&left, b"partial").unwrap();
    let past = std::time::SystemTime::now()
        - crate::store::content::GRACE
        - std::time::Duration::from_mins(1);
    std::fs::File::open(&left)
        .unwrap()
        .set_modified(past)
        .unwrap();
    host.serve(Script::default().hello(PROTOCOL, None))
        .2
        .unwrap();
    assert!(!left.exists());
}
