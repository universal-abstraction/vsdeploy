//! One client session over the byte stream SSH gives the server
//! (docs/contracts/protocol.md): the handshake ([`open`]), which opens the
//! Store and migrates it only for a client it accepts (D42), then requests
//! answered ([`serve`]) in the
//! order they arrive. Content a command consumes is put and stored by its
//! digest first (D28); a submission is then accepted through the pipeline and
//! its worker started through the launcher. Operations never belong to the
//! session: closing it, or losing it, stops nothing that was accepted
//! (invariant 11).
//!
//! The session is synchronous: requests are short Store reads and writes, and
//! one reader thread lets an idle deadline end a silent session. Async I/O
//! joins with log streams (`logs --follow`), where several streams share one session.
mod connection;
mod exec;

use crate::{
    host::STORE_MIN_FREE_BYTES,
    pipeline::{Accepted, Clock, Missing, Pipeline, PipelineError, Recovery, WorkFor},
    queries,
    store::{
        FoundStore, Store, StoreError, StoresDir, content, content::IncomingWriter, installations,
        operations as journal, scoped,
    },
};
pub use connection::Connection;
pub use exec::Commands;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Read, Write},
    time::{Duration, Instant},
};
use vsdeploy_backend::{Launcher, Quiescence};
use vsdeploy_domain::{
    InstallationId, InstallationName, OperationId, ProjectId, Reference, Remedy, StoreName,
    Timestamp, Version, payload::Content,
};
use vsdeploy_protocol::{
    ClientMessage, ClientRequest, CodecError, ErrorCode, ErrorReply, ExecStart, Frame, Hello,
    HelloReply, MAX_CHUNK, OperationView, PROTOCOL, Reply, RequestId, ServerMessage, SessionEnd,
    Submission, decode,
};

/// Why a session ended other than by the client closing it.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Codec(#[from] CodecError),
    #[error("protocol violation: {0}")]
    Protocol(String),
    #[error("no input for {} s", vsdeploy_protocol::IDLE.as_secs())]
    Idle,
    #[error(transparent)]
    Store(#[from] StoreError),
}
impl SessionError {
    /// What the client is told; an error of the stream itself or of the
    /// Store has no words for it.
    fn end(&self) -> Option<SessionEnd> {
        match self {
            Self::Idle => Some(SessionEnd::Idle),
            Self::Codec(_) | Self::Protocol(_) => Some(SessionEnd::Violation),
            Self::Io(_) | Self::Store(_) => None,
        }
    }
}

/// How often a client that waits for an operation makes the session look
/// whether its worker is gone.
#[cfg(not(test))]
const RECOVER_EVERY: Duration = Duration::from_secs(10);
#[cfg(test)]
const RECOVER_EVERY: Duration = Duration::ZERO;

/// What one session serves with.
pub struct Session<'a> {
    pub store: &'a mut Store,
    pub clock: &'a dyn Clock,
    /// This server's version, recorded with every accepted operation.
    pub version: Version,
    pub launcher: &'a dyn Launcher,
    pub quiescence: &'a dyn Quiescence,
    pub work_for: WorkFor<'a>,
    /// Why this host cannot run operations (something its backend needs is
    /// missing), if it cannot: submissions are then refused with the remedy;
    /// reads work.
    pub mutations: Result<(), String>,
    /// Observation and logs of the backend, with a `Work` that writes no
    /// operation log (B8); without it reads report the runtime unavailable.
    pub probe: Option<queries::Probe<'a>>,
    /// Commands inside running services; without it they are refused.
    pub commands: Option<Commands<'a>>,
}

/// A `Put` in progress: received into its own file, or read and dropped
/// after a refusal. Dropping a receiving `Put` removes its file.
enum Upload {
    Receiving {
        writer: Box<IncomingWriter>,
        remaining: u64,
    },
    Discarding {
        remaining: u64,
    },
}

/// Why the server does not go on after `Hello`.
enum Refusal {
    /// The client learns the reason; it is no failure of the server.
    Client(String),
    Store(StoreError),
}
impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
impl Refusal {
    /// What the client is told. An error that may name files of the host
    /// stays in this process's own report.
    /// `full`: the file system of the Store has no space left.
    fn told(&self, name: &StoreName, full: bool) -> String {
        match self {
            Self::Client(reason) => reason.clone(),
            Self::Store(error) => {
                if let StoreError::NotFound(_) | StoreError::Schema { .. } = error {
                    error.to_string()
                } else if full {
                    format!(
                        "Store {name} cannot be opened: the file system it is on is full. What \
                         runs goes on; remove other files there first, a few MiB are enough"
                    )
                } else {
                    format!("Store {name} cannot be opened; the check of the host says why")
                }
            }
        }
    }
}

/// Answer the client's `Hello`: the Store `name`, opened for this session, or
/// `None` if the client was refused. The Store is migrated only when the
/// session goes on, so a refused client leaves it to the server that wrote it
/// (D42).
pub fn open<W: Write>(
    stores: &StoresDir,
    name: &StoreName,
    version: &Version,
    input: impl Read + Send + 'static,
    output: W,
) -> Result<Option<(Store, Connection<W>)>, SessionError> {
    let mut connection = Connection::new(input, output);
    let Some(Frame::Message(body)) = connection.next_frame()? else {
        return Err(SessionError::Protocol(
            "the session must start with Hello".to_owned(),
        ));
    };
    let hello: Hello = decode(&body)?;
    let found = FoundStore::open(stores, name);
    let store = found.as_ref().ok().map(|store| store.info().id);
    let admitted = admit(&hello, version, found);
    let full = stores
        .root(name)
        .available_bytes()
        .is_ok_and(|available| available < STORE_MIN_FREE_BYTES);
    connection.send(&HelloReply {
        protocol: PROTOCOL,
        server_version: version.clone(),
        store,
        refused: admitted
            .as_ref()
            .err()
            .map(|refusal| refusal.told(name, full)),
    })?;
    match admitted {
        Ok(store) => Ok(Some((store, connection))),
        Err(Refusal::Client(_)) => Ok(None),
        Err(Refusal::Store(error)) => Err(error.into()),
    }
}

/// The Store ready to serve the client that sent `hello`. The protocol is
/// compared first: the peers may not even agree on what a Store is.
fn admit(
    hello: &Hello,
    version: &Version,
    found: Result<FoundStore, StoreError>,
) -> Result<Store, Refusal> {
    let client = hello.protocol;
    if client != PROTOCOL {
        let remedy = if client < PROTOCOL {
            // Clients up to 0.8.0 print `vsd server upgrade` under any such
            // refusal, which would put their older server over this one.
            format!(
                "upgrade vsd on the client to {version}. Do not upgrade the server from \
                 the older vsd: its vsd-server may not open this server's Stores"
            )
        } else {
            "install the client's version on the server".to_owned()
        };
        return Err(Refusal::Client(format!(
            "this server speaks protocol {PROTOCOL}, the client {client}; {remedy}"
        )));
    }
    let found = found?;
    let store = found.info().id;
    if let Some(expected) = hello.expected_store.filter(|expected| *expected != store) {
        return Err(Refusal::Client(format!(
            "this is Store {store}, not the expected {expected}"
        )));
    }
    Ok(found.migrate()?)
}

/// Serve an opened session until the client closes its side, or until the
/// command it ran inside a service is over.
pub fn serve<W: Write + Send + 'static>(
    session: Session<'_>,
    connection: Connection<W>,
) -> Result<(), SessionError> {
    let mut server = Server {
        session,
        connection,
        uploads: HashMap::new(),
        stored: HashSet::new(),
        left: BTreeMap::new(),
        looked: None,
    };
    // Uploads still open when the session ends go with their files.
    let ended = match server.run() {
        Ok(Some((id, project, start))) => {
            return exec::serve(server.session, server.connection, id, project, &start);
        }
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Some(end) = ended.as_ref().err().and_then(SessionError::end) {
        // The client may be gone; this process still reports the reason.
        let _ = server.connection.send(&ServerMessage::Closing(end));
    }
    ended
}

/// A request to run a command inside a service.
type ExecRequest = (RequestId, ProjectId, Box<ExecStart>);

struct Server<'a, W> {
    session: Session<'a>,
    connection: Connection<W>,
    uploads: HashMap<RequestId, Upload>,
    /// The content this session put: a submission may refer only to it, so
    /// acceptance never tells whether the Store had some content (D28).
    stored: HashSet<Content>,
    /// The operations the last recovery could not end, and why.
    left: BTreeMap<OperationId, String>,
    /// When a waiting client last made the session recover.
    looked: Option<Instant>,
}

impl<W: Write> Server<'_, W> {
    /// Answer requests until the client closes its side (`None`) or runs a
    /// command inside a service, which the rest of the session is about.
    fn run(&mut self) -> Result<Option<ExecRequest>, SessionError> {
        self.recover();
        while let Some(frame) = self.connection.next_frame()? {
            match frame {
                Frame::Message(body) => match decode::<ClientMessage>(&body)? {
                    ClientMessage::Ping(number) => {
                        self.connection.send(&ServerMessage::Pong(number))?;
                    }
                    ClientMessage::Request {
                        id,
                        body: ClientRequest::Exec { project, start },
                    } => return Ok(Some((id, project, start))),
                    ClientMessage::Request { id, body } => self.request(id, body)?,
                    ClientMessage::Exec(_) => {
                        return Err(SessionError::Protocol("no command runs".to_owned()));
                    }
                },
                Frame::Chunk { stream, data } => self.chunk(stream, &data)?,
            }
        }
        Ok(None)
    }

    /// Recover before serving, then collect the content nothing refers to
    /// (D28); a failed collection leaves files for the next session and blocks
    /// nothing.
    fn recover(&mut self) {
        if self.session.mutations.is_ok()
            && let Err(error) = self.interrupt_abandoned()
        {
            self.session.mutations =
                Err(format!("recovery of abandoned operations failed: {error}"));
        }
        if self.session.mutations.is_ok() {
            let _ = content::collect(self.session.store, std::time::SystemTime::now());
            exec::recover(&mut self.session);
        }
    }

    /// Interrupt abandoned operations. One that cannot be ended keeps its own
    /// Installation busy; if the Store does not even list them, a session that
    /// starts keeps reads available and refuses submissions with the reason.
    fn interrupt_abandoned(&mut self) -> Result<(), PipelineError> {
        let session = &mut self.session;
        let mut pipeline = Pipeline::new(session.store, session.clock, session.version.clone());
        let recovered = pipeline.recover(&mut Recovery {
            launcher: session.launcher,
            quiescence: session.quiescence,
            work_for: &mut *session.work_for,
        })?;
        self.left = recovered.left;
        Ok(())
    }

    /// The state of an operation. A client that waits asks again and again: an
    /// operation whose worker died gets its outcome then, not only when the
    /// next session starts. One that cannot be ended (a full disk) keeps its
    /// state, which would be waited for without end: when a second look finds
    /// it so again, the client is told why.
    fn status(&mut self, id: OperationId) -> Result<OperationView, PipelineError> {
        let view = self.operation_view(id)?;
        let due = self.looked.is_none_or(|at| at.elapsed() >= RECOVER_EVERY);
        if view.finished_at.is_some() || !due || self.session.mutations.is_err() {
            return Ok(view);
        }
        let again = self.looked.is_some() && self.left.contains_key(&id);
        self.looked = Some(Instant::now());
        // What keeps the Store from being read fails the next lines too.
        let _ = self.interrupt_abandoned();
        match self.left.get(&id) {
            Some(reason) if again => Err(PipelineError::Abandoned(reason.clone())),
            Some(_) | None => self.operation_view(id),
        }
    }

    /// The refusal of a submission; one for an Installation that an operation
    /// keeps busy says so when recovery could not end that operation.
    fn refusal(&self, error: &PipelineError) -> Reply {
        let mut reply = error.reply();
        if let PipelineError::Store(StoreError::Busy(installation)) = error
            && let Some((name, since, operation)) = self.occupied(*installation)
        {
            let now = self.session.clock.now().unix_millis();
            reply.message = format!(
                "{name} is busy with another operation, started {}s ago",
                now.saturating_sub(since.unix_millis()) / 1000
            );
            reply.remedy = Some(Box::new(Remedy::WaitFor(operation)));
        }
        if let PipelineError::Store(StoreError::Busy(installation)) = error
            && let Some((operation, reason)) = self.stuck(*installation)
        {
            reply.remedy = None;
            reply.message = format!(
                "Installation {installation} waits for operation {operation}, whose worker is gone and which could not be ended: {reason}"
            );
        }
        Reply::NotAccepted(reply)
    }

    /// The name of a busy Installation, and since when which operation runs.
    fn occupied(
        &self,
        installation: InstallationId,
    ) -> Option<(InstallationName, Timestamp, OperationId)> {
        let db = self.session.store.read().ok()?;
        let id = journal::unfinished_of(&db, installation).ok()??;
        let operation = journal::get(&db, self.session.store.info().id, id).ok()??;
        let name = installations::get(&db, installation).ok()??.name().clone();
        Some((name, operation.accepted_at(), id))
    }

    /// The operation of `installation` that the last recovery left, and why.
    fn stuck(&self, installation: InstallationId) -> Option<(OperationId, &String)> {
        let db = self.session.store.read().ok()?;
        let operation = journal::unfinished_of(&db, installation).ok()??;
        Some((operation, self.left.get(&operation)?))
    }

    fn request(&mut self, id: RequestId, body: ClientRequest) -> Result<(), SessionError> {
        let reply = match body {
            ClientRequest::Put { project, content } => match self.put(id, project, content) {
                Some(reply) => reply,
                None => return Ok(()),
            },
            ClientRequest::Submit(submission) => self.submit(&submission),
            ClientRequest::Exec { .. } => {
                return Err(SessionError::Protocol("a command already runs".to_owned()));
            }
            ClientRequest::Status { operation } => self
                .status(operation)
                .map_or_else(|error| failure(&error), Reply::Status),
            ClientRequest::Changes {
                project,
                since,
                limit,
            } => self
                .session
                .store
                .read()
                .and_then(|db| queries::changes(&db, project, since, limit))
                .map_or_else(
                    |error| failure(&PipelineError::Store(error)),
                    Reply::Changes,
                ),
            ClientRequest::Query { project, query } => {
                match queries::answer(
                    self.session.store,
                    project,
                    &query,
                    self.session.probe.as_mut(),
                ) {
                    Ok(answered) => return self.answer(id, answered),
                    Err(error) => failure(&error),
                }
            }
        };
        self.reply(id, reply)
    }

    /// Send an answer, and the bytes of a download as the request's chunks
    /// right after it, before anything else of the session.
    fn answer(&mut self, id: RequestId, answered: queries::Answered) -> Result<(), SessionError> {
        let announced = answered.result.download();
        let expected = announced.map_or(0, |payload| payload.size());
        if expected != answered.download.len() as u64 {
            return self.reply(
                id,
                error(
                    ErrorCode::Internal,
                    "a download does not match its announcement".to_owned(),
                ),
            );
        }
        self.reply(id, Reply::Query(answered.result))?;
        for chunk in answered.download.chunks(MAX_CHUNK) {
            self.connection.send_chunk(id, chunk)?;
        }
        Ok(())
    }

    /// Start receiving the content of a `Put` (`None`: the answer follows the
    /// last chunk), or refuse it and drop its chunks.
    fn put(&mut self, id: RequestId, project: ProjectId, content: Content) -> Option<Reply> {
        let size = content.payload().size();
        let writer = match self.put_refusal(project, &content) {
            Some(refusal) => Err(refusal),
            None => IncomingWriter::create(self.session.store.root(), content)
                .map_err(|error| failure(&PipelineError::Store(error))),
        };
        let writer = match writer {
            Ok(writer) => writer,
            Err(reply) => {
                if size > 0 {
                    let discarding = Upload::Discarding { remaining: size };
                    self.uploads.insert(id, discarding);
                }
                return Some(reply);
            }
        };
        if size == 0 {
            return Some(self.store(writer));
        }
        let receiving = Upload::Receiving {
            writer: Box::new(writer),
            remaining: size,
        };
        self.uploads.insert(id, receiving);
        None
    }

    /// Why a `Put` is refused before its bytes are read, if it is.
    fn put_refusal(&self, project: ProjectId, content: &Content) -> Option<Reply> {
        if let Err(reason) = &self.session.mutations {
            return Some(error(ErrorCode::Refused, reason.clone()));
        }
        let size = content.payload().size();
        if size > content.max_bytes() {
            return Some(error(
                ErrorCode::InvalidRequest,
                format!(
                    "the content has {size} bytes; a {} is at most {}",
                    kind(content),
                    content.max_bytes()
                ),
            ));
        }
        if let Content::ConfigSet { installation, .. } = content {
            let store = &self.session.store;
            let reference = Reference::Installation(*installation);
            let found = store
                .read()
                .and_then(|db| scoped::exists(&db, store.info().id, Some(project), reference));
            match found {
                Ok(true) => {}
                Ok(false) => {
                    let missing = PipelineError::NotFound(Missing::Reference(reference));
                    return Some(failure(&missing));
                }
                Err(error) => return Some(failure(&PipelineError::Store(error))),
            }
        }
        None
    }

    /// The bytes of a `Put` arrived: store them under their digest.
    fn store(&mut self, writer: IncomingWriter) -> Reply {
        let content = writer.content();
        match writer.store(self.session.store) {
            Ok(()) => {
                self.stored.insert(content);
                Reply::Stored(content)
            }
            Err(failed) => put_failed(failed),
        }
    }

    /// Accept a submission, which carries no bytes: its content, if any, must
    /// have been put in this session.
    /// A repeated submission goes straight to acceptance, which answers it
    /// with the stored operation: it needs neither its content nor a host
    /// that allows mutations. Only a new operation is checked for both.
    fn submit(&mut self, submission: &Submission) -> Reply {
        // A store that cannot be read is an error, not an absent operation.
        match self.known(submission.operation) {
            Ok(true) => return self.accept(submission),
            Ok(false) => {}
            Err(error) => return failure(&error),
        }
        if let Err(reason) = &self.session.mutations {
            return not_accepted(ErrorCode::Refused, reason.clone());
        }
        if let Some(content) = submission.request.info().content()
            && !self.stored.contains(&content)
        {
            return not_accepted(
                ErrorCode::NotFound,
                format!(
                    "the {} was not put in this session; put it before the command",
                    content.describe()
                ),
            );
        }
        self.accept(submission)
    }

    /// Whether an operation with this ID is stored.
    fn known(&self, operation: OperationId) -> Result<bool, PipelineError> {
        let store = &self.session.store;
        let db = store.read()?;
        Ok(journal::get(&db, store.info().id, operation)?.is_some())
    }

    fn chunk(&mut self, stream: RequestId, data: &[u8]) -> Result<(), SessionError> {
        let Some(upload) = self.uploads.remove(&stream) else {
            return Err(SessionError::Protocol(format!(
                "a chunk for request {} that has no open upload",
                stream.get()
            )));
        };
        let length = data.len() as u64;
        match upload {
            Upload::Discarding { remaining } => {
                let remaining = remaining.checked_sub(length).ok_or_else(too_many)?;
                if remaining > 0 {
                    self.uploads
                        .insert(stream, Upload::Discarding { remaining });
                }
                Ok(())
            }
            Upload::Receiving {
                mut writer,
                remaining,
            } => {
                let remaining = remaining.checked_sub(length).ok_or_else(too_many)?;
                if let Err(failed) = writer.write(data) {
                    let reply = put_failed(failed);
                    if remaining > 0 {
                        self.uploads
                            .insert(stream, Upload::Discarding { remaining });
                    }
                    return self.reply(stream, reply);
                }
                if remaining > 0 {
                    let upload = Upload::Receiving { writer, remaining };
                    self.uploads.insert(stream, upload);
                    return Ok(());
                }
                let reply = self.store(*writer);
                self.reply(stream, reply)
            }
        }
    }

    /// Accept through the pipeline and start the worker while the operation's
    /// lock is held.
    fn accept(&mut self, submission: &Submission) -> Reply {
        let session = &mut self.session;
        let mut pipeline = Pipeline::new(session.store, session.clock, session.version.clone());
        match pipeline.accept(submission) {
            Err(crate::pipeline::NotAccepted::Refused(refusal)) => {
                return self.refusal(refusal.error());
            }
            Err(crate::pipeline::NotAccepted::Failed(error)) => return failure(&error),
            Ok(Accepted::Existing(_) | Accepted::Done(_)) => {}
            Ok(Accepted::Launch { operation, lock }) => {
                if let Err(error) = launch(
                    &mut pipeline,
                    session.launcher,
                    &mut *session.work_for,
                    operation.id(),
                ) {
                    return failure(&error);
                }
                drop(lock);
            }
        }
        self.operation_view(submission.operation)
            .map_or_else(|error| failure(&error), Reply::Accepted)
    }

    /// Read the state and its detail in one snapshot, including on replay.
    fn operation_view(&self, id: OperationId) -> Result<OperationView, PipelineError> {
        let store = &self.session.store;
        let db = store.read()?;
        let store_id = store.info().id;
        let operation = journal::get(&db, store_id, id)?.ok_or(PipelineError::NotFound(
            crate::pipeline::Missing::Operation(id),
        ))?;
        crate::queries::operation_view(&db, store_id, &operation, true)
    }

    fn reply(&mut self, id: RequestId, body: Reply) -> Result<(), SessionError> {
        self.connection.reply(id, body)
    }
}

/// Start the worker of an accepted operation; if it cannot start, the
/// operation fails with the reason.
fn launch(
    pipeline: &mut Pipeline<'_>,
    launcher: &dyn Launcher,
    work_for: WorkFor<'_>,
    id: OperationId,
) -> Result<(), PipelineError> {
    let started = work_for(id).and_then(|mut work| {
        let started = launcher.launch(id, work.as_mut());
        started.map_err(PipelineError::Launcher)
    });
    if let Err(error) = started {
        pipeline.fail_unlaunched(id, &format!("cannot start the worker: {error}"))?;
    }
    Ok(())
}

fn too_many() -> SessionError {
    SessionError::Protocol("more upload bytes than the request announced".to_owned())
}

fn failure(error: &PipelineError) -> Reply {
    Reply::Error(error.reply())
}

/// A submission refused before acceptance, when nothing was recorded.
fn not_accepted(code: ErrorCode, message: String) -> Reply {
    Reply::NotAccepted(ErrorReply::new(code, message))
}

fn error(code: ErrorCode, message: String) -> Reply {
    Reply::Error(ErrorReply::new(code, message))
}

#[cfg(test)]
mod tests;

/// Bytes that differ from their announcement are the client's error; any
/// other failure is the server's.
fn put_failed(failed: StoreError) -> Reply {
    if let StoreError::PayloadMismatch(reason) = failed {
        error(
            ErrorCode::InvalidRequest,
            format!("the content differs from its announcement: {reason}"),
        )
    } else if let StoreError::Rule(rule) = failed {
        failure(&PipelineError::Rule(rule))
    } else {
        failure(&PipelineError::Store(failed))
    }
}

/// The kind of content, for people.
fn kind(content: &Content) -> &'static str {
    match content {
        Content::SourceArchive(_) => "source archive",
        Content::ConfigSet { .. } => "configuration set",
    }
}
