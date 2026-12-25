//! A client session with one Store's server (docs/contracts/protocol.md): the
//! handshake, then requests answered in order, and uploads sent as chunk
//! frames after their command. Server errors become [`ClientError::Server`]
//! with the protocol's code. A command opens one session and asks everything
//! through it: its references in one [`Session::resolve`], its queries with
//! [`Session::ask`], and each submission once with [`Session::submit`]; the
//! session never repeats a request on its own (D33).
use crate::{
    VERSION,
    error::{ClientError, Result},
    transport::{Connection, Transport, Writer},
};
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
    task::JoinHandle,
};
use vsdeploy_domain::{
    OperationId, ProjectId, StoreId, StoreName, Version,
    operation::{OperationKind, Scope, Subject},
    payload::{Content, Payload},
};
use vsdeploy_protocol::{
    Answer, ClientMessage, ClientRequest, ErrorCode, Frame, FrameDecoder, Hello, HelloReply,
    MAX_CHUNK, OperationView, PROTOCOL, Query, QueryRequest, QueryResult, Reply, RequestId,
    ServerMessage, Submission, TransferReceiver, append_chunk, decode, encode,
    selector::{Found, Lookup, Resolve},
};

/// How long the client waits for one reply; requests are short Store reads
/// and writes.
const REPLY_TIMEOUT: Duration = Duration::from_mins(2);

/// How often an open session pings. The server ends a session after a minute
/// without input (`server-core/src/session/connection.rs`, `IDLE`), and a
/// session stays open while a person answers a question or edits a file.
const PING_EVERY: Duration = Duration::from_secs(10);

/// The session's input, shared by its requests and its pings; each writes
/// whole frames under the lock, so frames never interleave.
type Input = Arc<Mutex<Option<Writer>>>;

pub struct Session {
    connection: Connection,
    input: Input,
    pinger: Option<JoinHandle<()>>,
    decoder: FrameDecoder,
    next: u32,
    server_version: Version,
    /// The Store the handshake confirmed; every operation it answers about
    /// must be one of it.
    store: StoreId,
}
impl Session {
    /// Start `vsd-server session --store NAME` over `transport` and complete
    /// the handshake; the server must hold the Store `expected`.
    pub async fn open(
        transport: &dyn Transport,
        store: &StoreName,
        expected: StoreId,
    ) -> Result<Self> {
        let connection = transport.open(&["session", "--store", store.as_str()])?;
        Self::start(connection, expected).await
    }

    /// The handshake over an open connection.
    pub async fn start(connection: Connection, expected: StoreId) -> Result<Self> {
        Self::start_pinging(connection, expected, PING_EVERY).await
    }

    /// [`Session::start`], pinging every `every` once the handshake is done.
    async fn start_pinging(
        mut connection: Connection,
        expected: StoreId,
        every: Duration,
    ) -> Result<Self> {
        let input = Arc::new(Mutex::new(connection.input.take()));
        let mut session = Self {
            connection,
            input,
            pinger: None,
            decoder: FrameDecoder::default(),
            next: 1,
            server_version: Version::new(VERSION)?,
            store: expected,
        };
        let hello = Hello {
            protocol: PROTOCOL,
            client_version: Version::new(VERSION)?,
            expected_store: Some(expected),
        };
        session.send(&hello).await?;
        let reply: HelloReply = decode(&session.message().await?)?;
        if let Some(reason) = reply.refused {
            let code = match reply.store {
                _ if reply.protocol != PROTOCOL => ErrorCode::VersionMismatch,
                Some(_) => ErrorCode::StoreMismatch,
                // It could not open the Store: there is none to compare.
                None => ErrorCode::Refused,
            };
            return Err(ClientError::Server {
                code,
                message: format!("the server refused the session: {reason}"),
                candidates: Vec::new(),
            });
        }
        // A server that does not refuse is still checked: the session goes on
        // only with this protocol and the Store the profile names, whatever
        // the other side concluded.
        accepted(&reply, expected)?;
        session.server_version = reply.server_version;
        session.pinger = Some(tokio::spawn(ping(Arc::downgrade(&session.input), every)));
        Ok(session)
    }

    pub fn server_version(&self) -> &Version {
        &self.server_version
    }

    /// Send one request and wait for its reply; an error reply is an error.
    pub async fn request(&mut self, body: ClientRequest) -> Result<Reply> {
        let id = self.send_request(body).await?;
        self.reply(id).await
    }

    /// Ask a query; the answer is its declared type. A download's bytes come
    /// with it (empty otherwise).
    pub async fn ask<Q: Query>(
        &mut self,
        project: ProjectId,
        query: Q,
    ) -> Result<(<Q as Answer>::Output, Vec<u8>)> {
        let (result, bytes) = self.query(project, query.into()).await?;
        let output = <Q as Answer>::Output::try_from(result)
            .map_err(|_| ClientError::Transport("the server answered another query".into()))?;
        Ok((output, bytes))
    }

    /// Every reference of a command in one read snapshot (D27a, D35): what
    /// each lookup found, in order, with the label a person knows it by.
    pub async fn resolve<const N: usize>(
        &mut self,
        project: ProjectId,
        lookups: [Lookup; N],
    ) -> Result<[Found; N]> {
        let query = Resolve {
            lookups: lookups.into(),
        };
        let (resolved, _) = self.ask(project, query).await?;
        resolved.found.try_into().map_err(|_| {
            ClientError::Transport("the server resolved another number of references".into())
        })
    }

    /// Send a submission, once, and answer what the server said: the view of
    /// the accepted operation, or [`ClientError::NotAccepted`] when it was
    /// refused before anything was recorded (D27b). Any other error leaves
    /// its outcome unknown; whether to send it again is the caller's (D33).
    pub async fn submit(&mut self, submission: Submission) -> Result<OperationView> {
        let expected = Expected::of(&submission, self.store);
        match self.request(ClientRequest::Submit(submission)).await? {
            // The answer must be about what was submitted: another
            // operation, kind or scope is no acceptance of this one, and its
            // outcome stays unknown.
            Reply::Accepted(view) if expected.matches(&view) => Ok(view),
            Reply::Accepted(view) => Err(ClientError::Transport(format!(
                "submitted {:?} {} in {:?}, the server accepted {:?} {} in {:?}",
                expected.kind,
                expected.operation,
                expected.scope,
                view.kind,
                view.operation,
                view.scope
            ))),
            other @ (Reply::Stored(_)
            | Reply::Status(_)
            | Reply::Changes(_)
            | Reply::Query(_)
            | Reply::NotAccepted(_)
            | Reply::Error(_)) => Err(ClientError::unexpected(&other)),
        }
    }

    /// The state of an operation as the server records it now.
    pub async fn status(&mut self, operation: OperationId) -> Result<OperationView> {
        let reply = self.request(ClientRequest::Status { operation }).await?;
        match reply {
            Reply::Status(view)
                if view.operation == operation && view.scope.store_id() == self.store =>
            {
                Ok(view)
            }
            Reply::Status(view) => Err(ClientError::Transport(format!(
                "requested status for {operation} of Store {}, received {} of Store {}",
                self.store,
                view.operation,
                view.scope.store_id()
            ))),
            other @ (Reply::Accepted(_)
            | Reply::Stored(_)
            | Reply::Changes(_)
            | Reply::Query(_)
            | Reply::NotAccepted(_)
            | Reply::Error(_)) => Err(ClientError::unexpected(&other)),
        }
    }

    /// Put content a later submission refers to (D28): the request, then the
    /// file's bytes as its chunks; answers once the server has stored them.
    pub async fn put(&mut self, project: ProjectId, content: Content, file: &Path) -> Result<()> {
        let id = self
            .send_request(ClientRequest::Put { project, content })
            .await?;
        let mut file = tokio::fs::File::open(file).await?;
        let mut buffer = vec![0; MAX_CHUNK];
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            let mut frame = Vec::new();
            append_chunk(id, &buffer[..read], &mut frame)?;
            self.write(&frame).await?;
        }
        let reply = self.reply(id).await?;
        if let Reply::Stored(stored) = &reply
            && *stored == content
        {
            return Ok(());
        }
        Err(ClientError::Transport(format!(
            "unexpected answer to a put: {reply:?}"
        )))
    }

    /// Send a query; a download answer is followed by its bytes, which are
    /// checked against the announced size and SHA-256 before they are returned.
    pub async fn query(
        &mut self,
        project: ProjectId,
        query: QueryRequest,
    ) -> Result<(QueryResult, Vec<u8>)> {
        let id = self
            .send_request(ClientRequest::Query { project, query })
            .await?;
        let result = match self.reply(id).await? {
            Reply::Query(result) => result,
            other @ (Reply::Accepted(_)
            | Reply::Stored(_)
            | Reply::Status(_)
            | Reply::Changes(_)
            | Reply::NotAccepted(_)
            | Reply::Error(_)) => return Err(ClientError::unexpected(&other)),
        };
        let bytes = match result.download() {
            Some(payload) => self.download(id, payload).await?,
            None => Vec::new(),
        };
        Ok((result, bytes))
    }

    /// The chunks of a download, which follow its answer before anything else.
    async fn download(&mut self, id: RequestId, payload: Payload) -> Result<Vec<u8>> {
        let mut receiver = TransferReceiver::new(payload);
        let mut bytes = Vec::new();
        while !receiver.is_complete() {
            let frame = tokio::time::timeout(REPLY_TIMEOUT, self.frame())
                .await
                .map_err(|_| ClientError::Lost("the download stalled".into()))??;
            match frame {
                Frame::Chunk { stream, data } if stream == id => {
                    receiver.accept(&data).map_err(|error| transfer(&error))?;
                    bytes.extend_from_slice(&data);
                }
                Frame::Message(body) if matches!(decode(&body), Ok(ServerMessage::Pong(_))) => {}
                Frame::Chunk { .. } | Frame::Message(_) => {
                    return Err(ClientError::Transport(
                        "the server sent something else in the middle of a download".into(),
                    ));
                }
            }
        }
        receiver.finish().map_err(|error| transfer(&error))?;
        Ok(bytes)
    }

    /// Close the session and check that the server ended cleanly.
    pub async fn close(mut self) -> Result<()> {
        self.stop_pinging();
        // Dropping the input is the end of the session for the server.
        self.input.lock().await.take();
        tokio::time::timeout(REPLY_TIMEOUT, self.drain())
            .await
            .map_err(|_| ClientError::Lost("the server did not end the session".into()))??;
        self.connection.finish().await
    }

    /// Read what the server still sends until it ends the session: the
    /// answer to a ping sent after the last request is no error, anything
    /// else is.
    async fn drain(&mut self) -> Result<()> {
        let mut buffer = vec![0; 4096];
        loop {
            while let Some(frame) = self.decoder.next_frame()? {
                let pong = matches!(&frame, Frame::Message(body)
                    if matches!(decode(body), Ok(ServerMessage::Pong(_))));
                if !pong {
                    return Err(ClientError::Transport(
                        "trailing bytes after response".into(),
                    ));
                }
            }
            let read = self.connection.output.read(&mut buffer).await?;
            if read == 0 {
                return if self.decoder.is_empty() {
                    Ok(())
                } else {
                    Err(ClientError::Transport(
                        "the session ended inside a frame".into(),
                    ))
                };
            }
            self.decoder.push(&buffer[..read]);
        }
    }

    fn stop_pinging(&mut self) {
        if let Some(pinger) = self.pinger.take() {
            pinger.abort();
        }
    }

    async fn send_request(&mut self, body: ClientRequest) -> Result<RequestId> {
        let id = RequestId::new(self.next);
        self.next = self.next.wrapping_add(1);
        self.send(&ClientMessage::Request { id, body }).await?;
        Ok(id)
    }

    async fn reply(&mut self, id: RequestId) -> Result<Reply> {
        loop {
            let message: ServerMessage = decode(&self.message().await?)?;
            match message {
                ServerMessage::Pong(_) => {}
                ServerMessage::Reply { id: answered, body } if answered == id => {
                    return match body {
                        Reply::Error(error) => Err(ClientError::Server {
                            code: error.code,
                            message: error.message,
                            candidates: error.candidates,
                        }),
                        Reply::NotAccepted(error) => Err(ClientError::NotAccepted {
                            code: error.code,
                            message: error.message,
                        }),
                        Reply::Accepted(_)
                        | Reply::Stored(_)
                        | Reply::Status(_)
                        | Reply::Changes(_)
                        | Reply::Query(_) => Ok(body),
                    };
                }
                ServerMessage::Reply { id: other, .. } => {
                    return Err(ClientError::Transport(format!(
                        "the server answered request {} while {} was open",
                        other.get(),
                        id.get()
                    )));
                }
            }
        }
    }

    async fn send(&mut self, message: &impl serde::Serialize) -> Result<()> {
        let mut frame = Vec::new();
        encode(message, &mut frame)?;
        self.write(&frame).await
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let mut input = self.input.lock().await;
        let input = input
            .as_mut()
            .ok_or_else(|| ClientError::Lost("the session input is closed".into()))?;
        input.write_all(bytes).await?;
        input.flush().await?;
        Ok(())
    }

    /// The body of the next message frame.
    async fn message(&mut self) -> Result<Vec<u8>> {
        let frame = tokio::time::timeout(REPLY_TIMEOUT, self.frame())
            .await
            .map_err(|_| ClientError::Lost("the server did not answer in time".into()))??;
        match frame {
            Frame::Message(body) => Ok(body),
            Frame::Chunk { .. } => Err(ClientError::Transport(
                "the server sent a chunk nothing asked for".into(),
            )),
        }
    }

    async fn frame(&mut self) -> Result<Frame> {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(frame);
            }
            let read = self.connection.output.read(&mut buffer).await?;
            if read == 0 {
                let diagnostic = self.connection.diagnostic().await;
                return Err(ClientError::Lost(format!(
                    "the server closed the session: {diagnostic}"
                )));
            }
            self.decoder.push(&buffer[..read]);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop_pinging();
    }
}

/// What the acceptance of a submission must name: the server derives the
/// scope from the command's subject (`server-core/src/pipeline/accept.rs`),
/// so all of it but a cancel's is known before the answer.
struct Expected {
    operation: OperationId,
    kind: OperationKind,
    scope: ExpectedScope,
}
#[derive(Debug)]
enum ExpectedScope {
    /// Store, Project and Installation.
    Exactly(Scope),
    /// A cancel takes the scope of the operation it stops: of this Store and
    /// Project, with any Installation.
    InStoreAndProject(StoreId, ProjectId),
}
impl Expected {
    fn of(submission: &Submission, store: StoreId) -> Self {
        let info = submission.request.info();
        let project = submission.expected_project;
        let scope = match info.subject() {
            Subject::Project | Subject::Release(_) => {
                ExpectedScope::Exactly(Scope::project(store, project))
            }
            Subject::Installation(installation) => {
                ExpectedScope::Exactly(Scope::installation(store, project, installation))
            }
            Subject::Operation(_) => ExpectedScope::InStoreAndProject(store, project),
        };
        Self {
            operation: submission.operation,
            kind: info.kind(),
            scope,
        }
    }
    fn matches(&self, view: &OperationView) -> bool {
        let scope = match self.scope {
            ExpectedScope::Exactly(scope) => view.scope == scope,
            ExpectedScope::InStoreAndProject(store, project) => {
                view.scope.store_id() == store && view.scope.project_id() == project
            }
        };
        view.operation == self.operation && view.kind == self.kind && scope
    }
}

/// Whether a handshake that was not refused may go on.
fn accepted(reply: &HelloReply, expected: StoreId) -> Result<()> {
    let refuse = |code, message: String| {
        Err(ClientError::Server {
            code,
            message,
            candidates: Vec::new(),
        })
    };
    if reply.protocol != PROTOCOL {
        return refuse(
            ErrorCode::VersionMismatch,
            format!(
                "the server speaks protocol {}, this client {PROTOCOL}; upgrade the {}",
                reply.protocol,
                if reply.protocol > PROTOCOL {
                    "client"
                } else {
                    "server"
                }
            ),
        );
    }
    match reply.store {
        Some(store) if store == expected => Ok(()),
        Some(store) => refuse(
            ErrorCode::StoreMismatch,
            format!("the server holds Store {store}, the profile names {expected}"),
        ),
        None => refuse(
            ErrorCode::StoreMismatch,
            format!("the server names no Store, the profile names {expected}"),
        ),
    }
}

/// Ping every `every` until the session is gone or its input fails; the
/// server answers with a `Pong`, which the reader skips. The pinger holds the
/// input weakly, so dropping the session closes it at once and the server
/// sees the end of its input.
async fn ping(input: Weak<Mutex<Option<Writer>>>, every: Duration) {
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    let mut number: u32 = 0;
    loop {
        ticks.tick().await;
        number = number.wrapping_add(1);
        let mut frame = Vec::new();
        if encode(&ClientMessage::Ping(number), &mut frame).is_err() {
            return;
        }
        let Some(input) = input.upgrade() else {
            return;
        };
        let mut input = input.lock().await;
        let Some(writer) = input.as_mut() else {
            return;
        };
        if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
}

fn transfer(error: &vsdeploy_protocol::TransferError) -> ClientError {
    ClientError::Transport(format!("download: {error}"))
}

impl From<vsdeploy_protocol::CodecError> for ClientError {
    fn from(error: vsdeploy_protocol::CodecError) -> Self {
        Self::Transport(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session left idle keeps pinging, so the server's idle limit never
    /// ends it while a person answers a question.
    #[tokio::test]
    async fn an_idle_session_pings_until_it_is_closed() {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client);
        let (mut server_read, mut server_write) = tokio::io::split(server);
        let connection = Connection::from_streams(Box::pin(client_write), Box::pin(client_read));
        let store = StoreId::generate();
        let fake = tokio::spawn(async move {
            let mut decoder = FrameDecoder::default();
            let mut buffer = vec![0; 4096];
            let mut messages = Vec::new();
            loop {
                while let Some(frame) = decoder.next_frame().unwrap() {
                    let Frame::Message(body) = frame else {
                        panic!("a chunk");
                    };
                    messages.push(body);
                    if messages.len() == 1 {
                        let reply = HelloReply {
                            protocol: PROTOCOL,
                            server_version: Version::new(VERSION).unwrap(),
                            store: Some(store),
                            refused: None,
                        };
                        let mut frame = Vec::new();
                        encode(&reply, &mut frame).unwrap();
                        server_write.write_all(&frame).await.unwrap();
                    }
                }
                let read = server_read.read(&mut buffer).await.unwrap();
                if read == 0 {
                    return messages;
                }
                decoder.push(&buffer[..read]);
            }
        });
        let session = Session::start_pinging(connection, store, Duration::from_millis(20))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(110)).await;
        drop(session);
        let messages = fake.await.unwrap();
        let pings: Vec<u32> = messages[1..]
            .iter()
            .map(|body| match decode::<ClientMessage>(body).unwrap() {
                ClientMessage::Ping(number) => number,
                other @ ClientMessage::Request { .. } => panic!("{other:?}"),
            })
            .collect();
        assert!(pings.len() >= 3, "{pings:?}");
        assert_eq!(pings[..3], [1, 2, 3]);
    }

    /// A ping answered after the last request does not make the close fail;
    /// anything else the server sends then still does.
    #[tokio::test]
    async fn a_late_pong_is_no_trailing_output() {
        for (pong, closes) in [(true, true), (false, false)] {
            // One pipe per direction, as an SSH child's stdin and stdout.
            let (client_write, mut server_read) = tokio::io::duplex(64 * 1024);
            let (mut server_write, client_read) = tokio::io::duplex(64 * 1024);
            let connection =
                Connection::from_streams(Box::pin(client_write), Box::pin(client_read));
            let store = StoreId::generate();
            let fake = tokio::spawn(async move {
                let mut buffer = vec![0; 4096];
                let _ = server_read.read(&mut buffer).await.unwrap();
                let reply = HelloReply {
                    protocol: PROTOCOL,
                    server_version: Version::new(VERSION).unwrap(),
                    store: Some(store),
                    refused: None,
                };
                let mut frame = Vec::new();
                encode(&reply, &mut frame).unwrap();
                if pong {
                    encode(&ServerMessage::Pong(7), &mut frame).unwrap();
                } else {
                    append_chunk(RequestId::new(1), b"unasked", &mut frame).unwrap();
                }
                server_write.write_all(&frame).await.unwrap();
                // The server ends when the client's input ends.
                while server_read.read(&mut buffer).await.unwrap() > 0 {}
                drop(server_write);
            });
            let session = Session::start_pinging(connection, store, Duration::from_mins(1))
                .await
                .unwrap();
            assert_eq!(session.close().await.is_ok(), closes);
            fake.await.unwrap();
        }
    }

    /// A server that answers the handshake with `reply`, then each request
    /// with what `answer` makes of it.
    fn fake_server(
        reply: HelloReply,
        answer: impl Fn(&ClientRequest) -> Reply + Send + 'static,
    ) -> Connection {
        let (client_write, mut server_read) = tokio::io::duplex(64 * 1024);
        let (mut server_write, client_read) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut decoder = FrameDecoder::default();
            let mut buffer = vec![0; 4096];
            let mut greeted = false;
            loop {
                while let Some(Frame::Message(body)) = decoder.next_frame().unwrap() {
                    let mut frame = Vec::new();
                    if !greeted {
                        greeted = true;
                        encode(&reply, &mut frame).unwrap();
                    } else if let ClientMessage::Request { id, body } = decode(&body).unwrap() {
                        let body = answer(&body);
                        encode(&ServerMessage::Reply { id, body }, &mut frame).unwrap();
                    }
                    server_write.write_all(&frame).await.unwrap();
                }
                let read = server_read.read(&mut buffer).await.unwrap();
                if read == 0 {
                    return;
                }
                decoder.push(&buffer[..read]);
            }
        });
        Connection::from_streams(Box::pin(client_write), Box::pin(client_read))
    }

    fn greeting(store: Option<StoreId>, protocol: u32) -> HelloReply {
        HelloReply {
            protocol,
            server_version: Version::new(VERSION).unwrap(),
            store,
            refused: None,
        }
    }

    /// The client checks the handshake itself: a server that does not refuse
    /// but names another Store, none, or another protocol gets no session.
    #[tokio::test]
    async fn a_session_starts_only_with_the_expected_store_and_protocol() {
        let expected = StoreId::generate();
        let never = |_: &ClientRequest| -> Reply { panic!("no request is sent") };
        for (reply, code) in [
            (
                greeting(Some(StoreId::generate()), PROTOCOL),
                ErrorCode::StoreMismatch,
            ),
            (greeting(None, PROTOCOL), ErrorCode::StoreMismatch),
            (
                greeting(Some(expected), PROTOCOL + 1),
                ErrorCode::VersionMismatch,
            ),
        ] {
            let refused = Session::start(fake_server(reply.clone(), never), expected).await;
            let Err(ClientError::Server { code: found, .. }) = refused else {
                panic!("{reply:?} must be refused");
            };
            assert_eq!(found, code, "{reply:?}");
        }
        for (store, protocol, code) in [
            (Some(expected), PROTOCOL + 1, ErrorCode::VersionMismatch),
            (
                Some(StoreId::generate()),
                PROTOCOL,
                ErrorCode::StoreMismatch,
            ),
            (None, PROTOCOL, ErrorCode::Refused),
        ] {
            let reply = HelloReply {
                refused: Some("the reason".to_owned()),
                ..greeting(store, protocol)
            };
            let refused = Session::start(fake_server(reply, never), expected).await;
            let Err(ClientError::Server {
                code: found,
                message,
                ..
            }) = refused
            else {
                panic!("a refusal must end the session");
            };
            assert_eq!(found, code);
            assert!(message.ends_with("the reason"), "{message}");
        }
        let session = Session::start(
            fake_server(greeting(Some(expected), PROTOCOL), never),
            expected,
        );
        assert!(session.await.is_ok());
    }

    use vsdeploy_domain::{
        InstallationId, Timestamp,
        operation::{
            AccessClass, OperationState,
            command::{Cancel, Start},
        },
    };

    /// A Start of one Installation and the view of its acceptance.
    struct Accepting {
        store: StoreId,
        project: ProjectId,
        installation: InstallationId,
        submission: Submission,
        view: OperationView,
    }
    impl Accepting {
        fn new() -> Self {
            let (store, project) = (StoreId::generate(), ProjectId::generate());
            let installation = InstallationId::generate();
            let submission = Submission {
                operation: OperationId::generate(),
                expected_project: project,
                request: Start { installation }.into(),
            };
            let view = OperationView {
                operation: submission.operation,
                kind: OperationKind::Start,
                access: AccessClass::Mutation,
                scope: Scope::installation(store, project, installation),
                state: OperationState::Accepted,
                cancel: None,
                server_version: Version::new(VERSION).unwrap(),
                accepted_at: Timestamp::from_unix_millis(1),
                finished_at: None,
                installation_name: None,
                detail: None,
            };
            Self {
                store,
                project,
                installation,
                submission,
                view,
            }
        }
        /// A session with a server that answers every request with `reply`.
        async fn answering(&self, reply: Reply) -> Session {
            let server = fake_server(greeting(Some(self.store), PROTOCOL), move |_| reply.clone());
            Session::start(server, self.store).await.unwrap()
        }
    }

    /// `Accepted` counts only for the operation that was submitted: another
    /// operation, kind, Store, Project or Installation leaves the outcome
    /// unknown.
    #[tokio::test]
    async fn an_acceptance_of_something_else_is_no_acceptance() {
        let a = Accepting::new();
        let (store, project, installation) = (a.store, a.project, a.installation);
        let scopes = [
            Scope::installation(store, ProjectId::generate(), installation),
            Scope::installation(StoreId::generate(), project, installation),
            Scope::installation(store, project, InstallationId::generate()),
            Scope::project(store, project),
        ];
        let wrong = scopes
            .into_iter()
            .map(|scope| OperationView {
                scope,
                ..a.view.clone()
            })
            .chain([
                OperationView {
                    operation: OperationId::generate(),
                    ..a.view.clone()
                },
                OperationView {
                    kind: OperationKind::Stop,
                    ..a.view.clone()
                },
            ]);
        for answered in wrong {
            let mut session = a.answering(Reply::Accepted(answered.clone())).await;
            let refused = session.submit(a.submission.clone()).await;
            assert!(
                matches!(refused, Err(ClientError::Transport(_))),
                "{answered:?}"
            );
        }
        let mut session = a.answering(Reply::Accepted(a.view.clone())).await;
        assert_eq!(session.submit(a.submission.clone()).await.unwrap(), a.view);
    }

    /// A cancel takes the scope of what it stops: any Installation of this
    /// Store and Project, no other Store or Project.
    #[tokio::test]
    async fn a_cancel_is_accepted_in_its_store_and_project() {
        let a = Accepting::new();
        let (store, project, installation) = (a.store, a.project, a.installation);
        let cancel = Submission {
            operation: OperationId::generate(),
            expected_project: project,
            request: Cancel {
                operation: OperationId::generate(),
            }
            .into(),
        };
        for (scope, accepted) in [
            (Scope::installation(store, project, installation), true),
            (Scope::project(store, project), true),
            (Scope::project(StoreId::generate(), project), false),
            (Scope::project(store, ProjectId::generate()), false),
        ] {
            let view = OperationView {
                operation: cancel.operation,
                kind: OperationKind::Cancel,
                scope,
                ..a.view.clone()
            };
            let mut session = a.answering(Reply::Accepted(view)).await;
            let answer = session.submit(cancel.clone()).await;
            assert_eq!(answer.is_ok(), accepted, "{scope:?}: {answer:?}");
        }
    }

    /// A status is of the asked operation in this session's Store.
    #[tokio::test]
    async fn a_status_is_of_the_asked_operation_in_this_store() {
        let a = Accepting::new();
        let other_store = Scope::installation(StoreId::generate(), a.project, a.installation);
        for (scope, answered) in [(a.view.scope, true), (other_store, false)] {
            let view = OperationView {
                scope,
                ..a.view.clone()
            };
            let mut session = a.answering(Reply::Status(view)).await;
            let status = session.status(a.view.operation).await;
            assert_eq!(status.is_ok(), answered, "{scope:?}: {status:?}");
        }
    }
}
