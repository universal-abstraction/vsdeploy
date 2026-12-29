//! A client session with one Store's server (docs/contracts/protocol.md): the
//! handshake, then requests answered in order, and uploads sent as chunk
//! frames after their command. Server errors become [`ClientError::Server`]
//! with the protocol's code. A command opens one session and asks everything
//! through it: its references in one [`Session::resolve`], its queries with
//! [`Session::ask`], and each submission once with [`Session::submit`]; the
//! session never repeats a request on its own (D33).
pub mod exec;

use crate::{
    VERSION,
    error::{ClientError, Result, SubmitError},
    transport::{Connection, ENDS_WITHIN, Failure, STILL_OPEN, Transport, Writer},
};
use std::{
    path::Path,
    pin::pin,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
    task::JoinHandle,
    time::Instant,
};
use vsdeploy_domain::{
    OperationId, ProjectId, StoreId, StoreName, Version,
    operation::{OperationKind, Subject},
    payload::{Content, Payload},
};
use vsdeploy_protocol::{
    Answer, ClientMessage, ClientRequest, ErrorCode, Frame, FrameDecoder, Hello, HelloReply,
    MAX_CHUNK, OperationView, PING_EVERY, PROTOCOL, Query, QueryRequest, QueryResult, Reply,
    RequestId, ServerMessage, SessionEnd, Submission, TransferReceiver, append_chunk, decode,
    encode,
    selector::{Found, Lookup, Resolve},
};

/// How long the client waits for one reply; requests are short Store reads
/// and writes. The server answers in order, so a `Pong` that arrives instead
/// is no sign that the reply will.
const REPLY_WITHIN: Duration = Duration::from_mins(2);
const NO_REPLY: Failure = Failure::running("the server did not answer within 2 minutes");
/// The session cannot go on: what arrives next may belong to that request.
const UNANSWERED: Failure =
    Failure::running("an earlier request of this session got no complete answer");
const HEARD_NOTHING: Failure = Failure::running(
    "the server heard nothing from this machine for a minute and ended the session",
);
const VIOLATION: Failure =
    Failure::running("the server ended the session: it received what the protocol does not allow");

/// What a wait for a reply takes as progress.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Patience {
    /// Only the reply, within [`REPLY_WITHIN`].
    Reply,
    /// Any message: an upload takes as long as the link needs, and the
    /// `Pong`s between its chunks show that they arrive.
    Messages,
}

/// The session's input, shared by its requests and its pings; each writes
/// whole frames under the lock, so frames never interleave.
type Input = Arc<Mutex<Option<Writer>>>;

pub struct Session {
    connection: Connection,
    input: Input,
    pinger: Option<JoinHandle<()>>,
    decoder: FrameDecoder,
    next: u32,
    /// A request was sent, or partly, and its answer has not arrived whole.
    unanswered: bool,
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
            unanswered: false,
            server_version: Version::new(VERSION)?,
            store: expected,
        };
        let hello = Hello {
            protocol: PROTOCOL,
            client_version: Version::new(VERSION)?,
            expected_store: Some(expected),
        };
        session.send(&hello).await?;
        let reply = session.greeting().await?;
        if let Some(reason) = reply.refused {
            if reply.protocol != PROTOCOL {
                return Err(ClientError::OtherVersion {
                    server: reply.server_version,
                    protocol: reply.protocol,
                    message: format!("the server refused the session: {reason}"),
                });
            }
            let code = match reply.store {
                Some(_) => ErrorCode::StoreMismatch,
                // It could not open the Store: there is none to compare.
                None => ErrorCode::Refused,
            };
            return Err(ClientError::Server {
                code,
                message: format!("the server refused the session: {reason}"),
                candidates: Vec::new(),
                remedy: None,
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

    /// The server's answer to `Hello`. Whatever else comes first was not
    /// written by `vsd-server`.
    async fn greeting(&mut self) -> Result<HelloReply> {
        let frame = match self.frame(Instant::now() + REPLY_WITHIN).await {
            Err(ClientError::Transport(_)) => None,
            answered => Some(answered?),
        };
        if let Some(Frame::Message(body)) = frame
            && let Ok(reply) = decode(&body)
        {
            return Ok(reply);
        }
        Err(ClientError::Transport(
            "something else than vsd-server answered first; a login shell on the server that \
             prints text in its startup file (such as ~/.bashrc) does that"
                .into(),
        ))
    }

    /// Send one request and wait for its reply; an error reply is an error.
    async fn request(&mut self, body: ClientRequest) -> Result<Reply> {
        let id = self.send_request(body).await?;
        self.reply(id, Patience::Reply).await
    }

    /// Ask a query; the answer is its declared type. A download's bytes come
    /// with it (empty otherwise).
    pub async fn ask<Q: Query>(
        &mut self,
        project: Option<ProjectId>,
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
        project: Option<ProjectId>,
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
    /// the accepted operation, or how far the submission is known to have
    /// come. Whether to send it again is the caller's (D33).
    pub async fn submit(
        &mut self,
        submission: Submission,
    ) -> std::result::Result<OperationView, SubmitError> {
        let expected = Expected::of(&submission, self.store);
        // The server runs nothing of a frame that did not leave whole.
        let id = self
            .send_request(ClientRequest::Submit(submission.into()))
            .await
            .map_err(SubmitError::NotSent)?;
        let reply = self
            .reply(id, Patience::Reply)
            .await
            .map_err(SubmitError::Unknown)?;
        match reply {
            // The answer must be about what was submitted: another
            // operation, kind or scope is no acceptance of this one, and its
            // outcome stays unknown.
            Reply::Accepted(view) if expected.matches(&view) => Ok(view),
            Reply::Accepted(view) => Err(SubmitError::Unknown(expected.mismatch(&view))),
            Reply::NotAccepted(error) => Err(SubmitError::Refused(Box::new(error))),
            other @ (Reply::Stored(_)
            | Reply::Status(_)
            | Reply::Changes(_)
            | Reply::Query(_)
            | Reply::ExecStarted(_)
            | Reply::Error(_)) => Err(SubmitError::Unknown(ClientError::unexpected(&other))),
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
            | Reply::ExecStarted(_)
            | Reply::Error(_)) => Err(ClientError::unexpected(&other)),
        }
    }

    /// Put content a later submission refers to (D28): the request, then the
    /// file's bytes as its chunks; answers once the server has stored them.
    /// A refusal ends it at once, whatever is still to be sent.
    pub async fn put(&mut self, project: ProjectId, content: Content, file: &Path) -> Result<()> {
        let file = tokio::fs::File::open(file).await?;
        let id = self
            .send_request(ClientRequest::Put { project, content })
            .await?;
        let input = Arc::clone(&self.input);
        let mut sending = pin!(send_file(&input, id, file, content.payload().size()));
        let (reply, whole) = {
            let mut reply = pin!(self.reply(id, Patience::Messages));
            tokio::select! {
                reply = &mut reply => (reply, false),
                // A link that takes no more bytes is lost: the reply says why.
                sent = &mut sending => {
                    let whole = sent?;
                    (reply.await, whole)
                }
            }
        };
        // What was left out may have ended inside a frame. Stored content did
        // arrive whole, even if its sender had not seen the file's end yet.
        self.unanswered |= !whole && !matches!(reply, Ok(Reply::Stored(_)));
        match reply? {
            Reply::Stored(stored) if stored == content => Ok(()),
            Reply::Stored(_) => Err(ClientError::Transport(
                "the server stored other content than was sent".into(),
            )),
            other @ (Reply::Accepted(_)
            | Reply::Status(_)
            | Reply::Changes(_)
            | Reply::Query(_)
            | Reply::NotAccepted(_)
            | Reply::ExecStarted(_)
            | Reply::Error(_)) => Err(ClientError::unexpected(&other)),
        }
    }

    /// Send a query; a download answer is followed by its bytes, which are
    /// checked against the announced size and SHA-256 before they are returned.
    async fn query(
        &mut self,
        project: Option<ProjectId>,
        query: QueryRequest,
    ) -> Result<(QueryResult, Vec<u8>)> {
        let id = self
            .send_request(ClientRequest::Query { project, query })
            .await?;
        let result = match self.reply(id, Patience::Reply).await? {
            Reply::Query(result) => result,
            other @ (Reply::Accepted(_)
            | Reply::Stored(_)
            | Reply::Status(_)
            | Reply::Changes(_)
            | Reply::NotAccepted(_)
            | Reply::ExecStarted(_)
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
        self.unanswered = true;
        let mut receiver = TransferReceiver::new(payload);
        let mut bytes = Vec::new();
        while !receiver.is_complete() {
            match self.frame(Instant::now() + REPLY_WITHIN).await? {
                Frame::Chunk { stream, data } if stream == id => {
                    receiver.accept(&data).map_err(|error| transfer(&error))?;
                    bytes.extend_from_slice(&data);
                }
                Frame::Message(body) => match decode(&body)? {
                    ServerMessage::Pong(_) => {}
                    ServerMessage::Closing(end) => return Err(ended(end)),
                    ServerMessage::Reply { .. } | ServerMessage::Exec(_) => {
                        return Err(interrupted_download());
                    }
                },
                Frame::Chunk { .. } => return Err(interrupted_download()),
            }
        }
        receiver.finish().map_err(|error| transfer(&error))?;
        self.unanswered = false;
        Ok(bytes)
    }

    /// Close the session and check that the server ended cleanly.
    pub async fn close(mut self) -> Result<()> {
        // Dropping the input is the end of the session for the server.
        self.end_input().await;
        tokio::time::timeout(ENDS_WITHIN, self.drain())
            .await
            .map_err(|_| ClientError::Lost(STILL_OPEN))??;
        self.connection.finish().await
    }

    /// Read what the server still sends until it ends the session: the
    /// answer to a ping sent after the last request is no error, and neither
    /// is the one nobody waits for any more; anything else is.
    async fn drain(&mut self) -> Result<()> {
        let mut buffer = vec![0; 4096];
        loop {
            while let Some(frame) = self.decoder.next_frame()? {
                let message = match &frame {
                    Frame::Message(body) => decode(body).ok(),
                    Frame::Chunk { .. } => None,
                };
                if let Some(ServerMessage::Closing(end)) = message {
                    return Err(ended(end));
                }
                if !matches!(message, Some(ServerMessage::Pong(_))) && !self.unanswered {
                    return Err(ClientError::Transport(
                        "trailing bytes after response".into(),
                    ));
                }
            }
            match self.connection.output.read(&mut buffer).await {
                Ok(0) if self.decoder.is_empty() => return Ok(()),
                Ok(0) | Err(_) => return Err(self.lost().await),
                Ok(read) => self.decoder.push(&buffer[..read]),
            }
        }
    }

    /// The far end is gone: why, in the server's own words if it still said
    /// so, otherwise as far as the transport can tell.
    async fn lost(&mut self) -> ClientError {
        self.end_input().await;
        match tokio::time::timeout(ENDS_WITHIN, self.closing()).await {
            Ok(Some(end)) => ended(end),
            Ok(None) | Err(_) => ClientError::Lost(self.connection.failure().await),
        }
    }

    /// The reason the server ended the session, from what it sent before a
    /// write to it failed.
    async fn closing(&mut self) -> Option<SessionEnd> {
        let mut buffer = vec![0; 4096];
        loop {
            while let Some(frame) = self.decoder.next_frame().ok()? {
                if let Frame::Message(body) = frame
                    && let Ok(ServerMessage::Closing(end)) = decode(&body)
                {
                    return Some(end);
                }
            }
            let read = self.connection.output.read(&mut buffer).await.ok()?;
            if read == 0 {
                return None;
            }
            self.decoder.push(&buffer[..read]);
        }
    }

    /// Close the input, unless a write that does not end still holds it: it
    /// then closes with the session.
    async fn end_input(&mut self) {
        self.stop_pinging();
        if let Ok(mut input) = tokio::time::timeout(ENDS_WITHIN, self.input.lock()).await {
            input.take();
        }
    }

    fn stop_pinging(&mut self) {
        if let Some(pinger) = self.pinger.take() {
            pinger.abort();
        }
    }

    async fn send_request(&mut self, body: ClientRequest) -> Result<RequestId> {
        if self.unanswered {
            return Err(ClientError::Lost(UNANSWERED));
        }
        let id = RequestId::new(self.next);
        self.next = self.next.wrapping_add(1);
        self.unanswered = true;
        self.send(&ClientMessage::Request { id, body }).await?;
        Ok(id)
    }

    async fn reply(&mut self, id: RequestId, patience: Patience) -> Result<Reply> {
        let mut deadline = Instant::now() + REPLY_WITHIN;
        loop {
            let Frame::Message(body) = self.frame(deadline).await? else {
                return Err(ClientError::Transport(
                    "the server sent a chunk nothing asked for".into(),
                ));
            };
            match decode(&body)? {
                ServerMessage::Pong(_) => {
                    if patience == Patience::Messages {
                        deadline = Instant::now() + REPLY_WITHIN;
                    }
                }
                ServerMessage::Closing(end) => return Err(ended(end)),
                ServerMessage::Reply { id: answered, body } if answered == id => {
                    self.unanswered = false;
                    return match body {
                        Reply::Error(error) => Err(ClientError::Server {
                            code: error.code,
                            message: error.message,
                            candidates: error.candidates,
                            remedy: error.remedy,
                        }),
                        Reply::Accepted(_)
                        | Reply::Stored(_)
                        | Reply::Status(_)
                        | Reply::Changes(_)
                        | Reply::Query(_)
                        | Reply::ExecStarted(_)
                        | Reply::NotAccepted(_) => Ok(body),
                    };
                }
                ServerMessage::Exec(_) => {
                    return Err(ClientError::Transport(
                        "the server speaks of a command that does not run".into(),
                    ));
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
        if write(&self.input, &frame).await {
            return Ok(());
        }
        Err(self.lost().await)
    }

    /// The next frame, which must arrive whole before `deadline`.
    async fn frame(&mut self, deadline: Instant) -> Result<Frame> {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(frame);
            }
            let reading = self.connection.output.read(&mut buffer);
            match tokio::time::timeout_at(deadline, reading).await {
                Ok(Ok(read @ 1..)) => self.decoder.push(&buffer[..read]),
                Ok(Ok(0) | Err(_)) => return Err(self.lost().await),
                Err(_) => return Err(ClientError::Lost(NO_REPLY)),
            }
        }
    }
}

/// Write whole frames; whether the link took every byte. A failed flush does
/// not count: the bytes may arrive, and the missing answer tells if not.
async fn write(input: &Mutex<Option<Writer>>, frames: &[u8]) -> bool {
    let mut input = input.lock().await;
    let Some(writer) = input.as_mut() else {
        return false;
    };
    let written = writer.write_all(frames).await.is_ok();
    if written {
        let _ = writer.flush().await;
    }
    written
}

/// Send the `size` bytes of `file` as the chunks of request `id`; whether the
/// link took them all. A file of another size is an error here: the server
/// would wait for the rest, or refuse what is too much.
async fn send_file(
    input: &Mutex<Option<Writer>>,
    id: RequestId,
    mut file: tokio::fs::File,
    size: u64,
) -> Result<bool> {
    let mut buffer = vec![0; MAX_CHUNK];
    let mut sent: u64 = 0;
    loop {
        let read = file.read(&mut buffer).await?;
        sent = sent.saturating_add(read as u64);
        if sent > size || (read == 0 && sent < size) {
            return Err(std::io::Error::other("the file to send changed while it was read").into());
        }
        if read == 0 {
            return Ok(true);
        }
        let mut frame = Vec::new();
        append_chunk(id, &buffer[..read], &mut frame)?;
        if !write(input, &frame).await {
            return Ok(false);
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
/// so all of it but a cancel's, which takes the scope of the operation it
/// stops, is known before the answer.
struct Expected {
    operation: OperationId,
    kind: OperationKind,
    store: StoreId,
    project: Option<ProjectId>,
    subject: Subject,
}
impl Expected {
    fn of(submission: &Submission, store: StoreId) -> Self {
        let info = submission.request.info();
        Self {
            operation: submission.operation,
            kind: info.kind(),
            store,
            project: submission.expected_project,
            subject: info.subject(),
        }
    }
    fn matches(&self, view: &OperationView) -> bool {
        view.operation == self.operation
            && view.kind == self.kind
            && view.scope.store_id() == self.store
            && view.scope.open_to(self.project)
            && self.subject.lies_in(view.scope)
    }
    fn mismatch(&self, view: &OperationView) -> ClientError {
        ClientError::Transport(format!(
            "submitted {:?} {} on {:?}, the server accepted {:?} {} in {:?}",
            self.kind, self.operation, self.subject, view.kind, view.operation, view.scope
        ))
    }
}

/// Whether a handshake that was not refused may go on.
fn accepted(reply: &HelloReply, expected: StoreId) -> Result<()> {
    let refuse = |code, message: String| {
        Err(ClientError::Server {
            code,
            message,
            candidates: Vec::new(),
            remedy: None,
        })
    };
    if reply.protocol != PROTOCOL {
        return Err(ClientError::OtherVersion {
            server: reply.server_version.clone(),
            protocol: reply.protocol,
            message: format!(
                "the server speaks protocol {}, this client {PROTOCOL}; upgrade the {}",
                reply.protocol,
                if reply.protocol > PROTOCOL {
                    "client"
                } else {
                    "server"
                }
            ),
        });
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
        if !write(&input, &frame).await {
            return;
        }
    }
}

/// The server ended the session by itself.
fn ended(end: SessionEnd) -> ClientError {
    ClientError::Lost(match end {
        SessionEnd::Idle => HEARD_NOTHING,
        SessionEnd::Violation => VIOLATION,
    })
}

fn interrupted_download() -> ClientError {
    ClientError::Transport("the server sent something else in the middle of a download".into())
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
    use vsdeploy_domain::operation::Scope;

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
                other @ (ClientMessage::Request { .. } | ClientMessage::Exec(_)) => {
                    panic!("{other:?}")
                }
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
        ] {
            let refused = Session::start(fake_server(reply.clone(), never), expected).await;
            let Err(ClientError::Server { code: found, .. }) = refused else {
                panic!("{reply:?} must be refused");
            };
            assert_eq!(found, code, "{reply:?}");
        }
        for (store, protocol, code) in [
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
        // A server of another version says which, refused or not.
        for refused in [None, Some("the reason".to_owned())] {
            let reply = HelloReply {
                refused,
                ..greeting(Some(expected), PROTOCOL + 1)
            };
            let other = Session::start(fake_server(reply, never), expected).await;
            let Err(ClientError::OtherVersion { protocol, .. }) = other else {
                panic!("another protocol must end the session");
            };
            assert_eq!(protocol, PROTOCOL + 1);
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
                step_of: None,
                expected_project: Some(project),
                request: Start { installation }.into(),
            };
            let view = OperationView {
                operation: submission.operation,
                kind: OperationKind::Start,
                access: AccessClass::Mutation,
                scope: Scope::installation(store, project, installation),
                state: OperationState::Accepted,
                cancel: None,
                notices: Vec::new(),
                server_version: Version::new(VERSION).unwrap(),
                accepted_at: Timestamp::from_unix_millis(1),
                finished_at: None,
                installation_name: None,
                project_name: None,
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
                matches!(
                    refused,
                    Err(SubmitError::Unknown(ClientError::Transport(_)))
                ),
                "{answered:?}"
            );
        }
        let mut session = a.answering(Reply::Accepted(a.view.clone())).await;
        assert_eq!(session.submit(a.submission.clone()).await.unwrap(), a.view);
    }

    /// A cancel takes the scope of what it stops: any Installation of this
    /// Store and Project or the Store itself, no other Store or Project.
    #[tokio::test]
    async fn a_cancel_is_accepted_in_its_store_and_project() {
        let a = Accepting::new();
        let (store, project, installation) = (a.store, a.project, a.installation);
        let cancel = Submission {
            operation: OperationId::generate(),
            step_of: None,
            expected_project: Some(project),
            request: Cancel {
                operation: OperationId::generate(),
            }
            .into(),
        };
        for (scope, accepted) in [
            (Scope::installation(store, project, installation), true),
            (Scope::project(store, project), true),
            (Scope::store(store), true),
            (Scope::store(StoreId::generate()), false),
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

    /// A client connected to pipes the test holds: the far input and output.
    fn piped() -> (Connection, tokio::io::DuplexStream, tokio::io::DuplexStream) {
        let (client_write, far_input) = tokio::io::duplex(64 * 1024);
        let (far_output, client_read) = tokio::io::duplex(64 * 1024);
        let connection = Connection::from_streams(Box::pin(client_write), Box::pin(client_read));
        (connection, far_input, far_output)
    }

    /// Greet the client and answer the pipes of an open session.
    async fn greeted(
        store: StoreId,
    ) -> (Session, tokio::io::DuplexStream, tokio::io::DuplexStream) {
        let (connection, input, mut output) = piped();
        let mut frame = Vec::new();
        encode(&greeting(Some(store), PROTOCOL), &mut frame).unwrap();
        output.write_all(&frame).await.unwrap();
        let session = Session::start(connection, store).await.unwrap();
        (session, input, output)
    }

    /// What did not leave whole was not submitted; what left without an
    /// answer may have been, and nothing else goes through that session.
    #[tokio::test]
    async fn a_lost_link_tells_an_unsent_submission_from_an_unknown_one() {
        let a = Accepting::new();
        let (mut session, input, output) = greeted(a.store).await;
        drop(input);
        let answer = session.submit(a.submission.clone()).await;
        assert!(
            matches!(answer, Err(SubmitError::NotSent(ClientError::Lost(_)))),
            "{answer:?}"
        );
        drop(output);

        let (mut session, _input, output) = greeted(a.store).await;
        drop(output);
        let answer = session.submit(a.submission.clone()).await;
        assert!(
            matches!(answer, Err(SubmitError::Unknown(ClientError::Lost(_)))),
            "{answer:?}"
        );
        let answer = session.submit(a.submission.clone()).await;
        assert!(
            matches!(
                &answer,
                Err(SubmitError::NotSent(ClientError::Lost(failure))) if *failure == UNANSWERED
            ),
            "{answer:?}"
        );
    }

    /// The server's own reason reaches the person, whether the client finds
    /// it instead of an answer, only when a write fails, or at the close.
    #[tokio::test]
    async fn a_session_the_server_ended_says_why() {
        let a = Accepting::new();
        for (end, reason) in [
            (SessionEnd::Idle, HEARD_NOTHING),
            (SessionEnd::Violation, VIOLATION),
        ] {
            for reads_input in [true, false] {
                let (mut session, input, mut output) = greeted(a.store).await;
                let mut last = Vec::new();
                encode(&ServerMessage::Pong(1), &mut last).unwrap();
                encode(&ServerMessage::Closing(end), &mut last).unwrap();
                output.write_all(&last).await.unwrap();
                drop(output);
                let input = reads_input.then_some(input);
                let answer = session.submit(a.submission.clone()).await;
                let found = match answer {
                    Err(SubmitError::Unknown(ClientError::Lost(found))) if reads_input => found,
                    Err(SubmitError::NotSent(ClientError::Lost(found))) if !reads_input => found,
                    other => panic!("{other:?}"),
                };
                assert_eq!(found, reason);
                drop(input);
            }
            let (session, _input, mut output) = greeted(a.store).await;
            let mut last = Vec::new();
            encode(&ServerMessage::Closing(end), &mut last).unwrap();
            output.write_all(&last).await.unwrap();
            let closed = session.close().await;
            assert!(matches!(closed, Err(ClientError::Lost(found)) if found == reason));
        }
    }

    /// The server answers in order: one that only answers pings has lost the
    /// request, and the wait for it ends.
    #[tokio::test(start_paused = true)]
    async fn pongs_do_not_prolong_the_wait_for_a_reply() {
        let a = Accepting::new();
        let (mut session, _input, mut output) = greeted(a.store).await;
        tokio::spawn(async move {
            let mut pong = Vec::new();
            encode(&ServerMessage::Pong(1), &mut pong).unwrap();
            while output.write_all(&pong).await.is_ok() {
                tokio::time::sleep(PING_EVERY).await;
            }
        });
        let started = Instant::now();
        let status = session.status(a.view.operation).await;
        assert!(matches!(status, Err(ClientError::Lost(failure)) if failure == NO_REPLY));
        assert!(started.elapsed() <= REPLY_WITHIN + Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_does_not_wait_for_a_server_that_never_ends() {
        let (session, _input, _output) = greeted(StoreId::generate()).await;
        let started = Instant::now();
        let closed = session.close().await;
        assert!(matches!(closed, Err(ClientError::Lost(failure)) if failure == STILL_OPEN));
        assert!(started.elapsed() <= ENDS_WITHIN + Duration::from_secs(1));
    }

    /// Text of a login shell arrives before the server's first byte.
    #[tokio::test]
    async fn text_before_the_handshake_names_the_login_shell() {
        let (connection, _input, mut output) = piped();
        output.write_all(b"Welcome to box!\n").await.unwrap();
        let refused = Session::start(connection, StoreId::generate()).await;
        let Err(ClientError::Transport(message)) = refused else {
            panic!("no session starts with text");
        };
        assert!(message.contains(".bashrc"), "{message}");
    }

    /// A refused upload ends with the refusal, not after every byte was
    /// sent; and a file that is not what was announced leaves no server
    /// waiting for the rest.
    #[tokio::test]
    async fn an_upload_ends_early_on_a_refusal_or_a_changed_file() {
        let a = Accepting::new();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("sources.tar");
        let bytes = vec![7; 1024 * 1024];
        std::fs::write(&file, &bytes).unwrap();
        let content = Content::SourceArchive(Payload::of(&bytes).unwrap());

        // It reads nothing, so the pipe is full long before the end.
        let (mut session, _input, mut output) = greeted(a.store).await;
        let mut frame = Vec::new();
        let refusal = Reply::Error(vsdeploy_protocol::ErrorReply::new(
            ErrorCode::Refused,
            "no space",
        ));
        let reply = ServerMessage::Reply {
            id: RequestId::new(1),
            body: refusal,
        };
        encode(&reply, &mut frame).unwrap();
        output.write_all(&frame).await.unwrap();
        let answer = session.put(a.project, content, &file).await;
        assert!(
            matches!(&answer, Err(ClientError::Server { message, .. }) if message == "no space"),
            "{answer:?}"
        );
        assert!(session.unanswered, "a frame may have been left unfinished");

        std::fs::write(&file, b"shorter").unwrap();
        let (mut session, _input, _output) = greeted(a.store).await;
        let answer = session.put(a.project, content, &file).await;
        assert!(matches!(answer, Err(ClientError::Io(_))), "{answer:?}");
    }

    /// The server can answer `Stored` before the sender has seen the end of
    /// the file: the answer says that every byte arrived, so the session goes
    /// on.
    #[tokio::test]
    async fn a_stored_upload_leaves_the_session_usable() {
        let a = Accepting::new();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("sources.tar");
        std::fs::write(&file, b"small").unwrap();
        let content = Content::SourceArchive(Payload::of(b"small").unwrap());

        let (mut session, _input, mut output) = greeted(a.store).await;
        let mut frame = Vec::new();
        let reply = ServerMessage::Reply {
            id: RequestId::new(1),
            body: Reply::Stored(content),
        };
        encode(&reply, &mut frame).unwrap();
        output.write_all(&frame).await.unwrap();
        session.put(a.project, content, &file).await.unwrap();
        assert!(!session.unanswered);
    }
}
