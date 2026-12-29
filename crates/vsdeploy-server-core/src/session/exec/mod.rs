//! A session that runs one command inside a service (docs/contracts/protocol.md,
//! "Exec"). It holds on to four things:
//!
//! - Nothing of the command outlives the session. Whatever ends it first, also
//!   a closed or silent connection or a breach of the protocol, ends the
//!   command and what it started, inside the container too.
//! - The exit code follows the last byte of output, through the same queue.
//! - Nothing blocks the thread that reads the client: input waits for the
//!   command and output for the client on threads of their own, so a ping is
//!   always heard. A thread that hangs on a stream is left to the end of the
//!   process.
//! - Who ran a command is recorded before it starts, or it does not start.
mod streams;

use super::{
    Session, SessionError,
    connection::{Connection, Inbox, Next},
};
use crate::{
    pipeline::{Clock, Missing, PipelineError, WorkspaceLock, check_project},
    process::{
        ProcessWork,
        interactive::{Interactive, Output, Process, Streams},
    },
    queries,
    store::{Store, StoreError, execs, installations, payloads},
};
use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};
use streams::{Shared, over, read_out, write_in, write_out};
use vsdeploy_backend::{EnterRequest, Execution, Inside, Work};
use vsdeploy_domain::{
    ExecId, OperationId, ProjectId, RuleError,
    exec::{Caller, CommandLine, Ended, Exec, ExecEnd},
};
use vsdeploy_protocol::{
    ClientMessage, EXEC_WINDOW, ErrorCode, ErrorReply, ExecControl, ExecEvent, ExecStart, Frame,
    IDLE, Reply, RequestId, ServerMessage, decode,
};

/// How long a native command has to end once what it ran was ended.
const ENDS_WITHIN: Duration = Duration::from_secs(5);

/// What commands inside services need.
pub struct Commands<'a> {
    pub execution: &'a dyn Execution,
    /// Runs the native commands; it writes no log, for their words may hold
    /// secrets.
    pub work: ProcessWork<'a>,
    /// The account the client logged in with, for the record.
    pub login: String,
}

/// Its lock says that a session watches over the command. Commands share the
/// place of these locks with operations.
fn lock_id(exec: ExecId) -> OperationId {
    OperationId::from_uuid(exec.as_uuid())
}

/// End the commands whose session died without ending them. One that cannot
/// be ended is left to the next session.
pub(super) fn recover(session: &mut Session<'_>) {
    let Some(commands) = &mut session.commands else {
        return;
    };
    let unfinished = session.store.read().and_then(|db| execs::unfinished(&db));
    for id in unfinished.unwrap_or_default() {
        let root = session.store.root().clone();
        let Ok(Some(lock)) = WorkspaceLock::try_acquire(&root, lock_id(id)) else {
            continue;
        };
        if commands.execution.end(id, &mut commands.work).is_ok() {
            let record = Record {
                store: session.store,
                clock: session.clock,
                id,
                lock,
            };
            let _ = record.end(ExecEnd::ServerGone);
        }
    }
}

/// The record of a command that has started or is about to.
struct Record<'a> {
    store: &'a mut Store,
    clock: &'a dyn Clock,
    id: ExecId,
    /// Held as long as this session watches over the command.
    lock: WorkspaceLock,
}
impl Record<'_> {
    /// Without a call the record stays open, and the next session ends the
    /// command.
    fn end(self, how: ExecEnd) -> Result<(), StoreError> {
        let Self {
            store,
            clock,
            id,
            lock,
        } = self;
        let at = clock.now();
        let mut tx = store.write()?;
        execs::end(&mut tx, id, Ended { at, how })?;
        tx.commit()?;
        payloads::remove_workspace(store.root(), lock_id(id))?;
        drop(lock);
        Ok(())
    }
}

/// A command that is recorded and may start.
struct Admitted {
    id: ExecId,
    inside: Inside,
    command: CommandLine,
    lock: WorkspaceLock,
}

/// Check the request and record it.
fn admit(
    session: &mut Session<'_>,
    id: RequestId,
    project: ProjectId,
    start: &ExecStart,
) -> Result<Admitted, PipelineError> {
    if let Err(reason) = &session.mutations {
        return Err(PipelineError::Refused(reason.clone()));
    }
    let Some(commands) = &mut session.commands else {
        return Err(PipelineError::Refused(
            "this server cannot run commands inside services".to_owned(),
        ));
    };
    let command = CommandLine::new(start.command.clone())
        .map_err(|error| PipelineError::Invalid(error.to_string()))?;
    if id == start.errors {
        let same = "both outputs of the command have one stream";
        return Err(PipelineError::Invalid(same.to_owned()));
    }
    let plan = {
        let db = session.store.read()?;
        let id = start.installation;
        let installation = installations::get(&db, id)?
            .ok_or(PipelineError::NotFound(Missing::Installation(id)))?;
        check_project(Some(project), Some(installation.project_id()))?;
        installation.ensure_active()?;
        queries::running_plan(&db, &installation)?
    };
    let service = &start.service;
    if !plan.services().contains_key(service) {
        return Err(RuleError::ServiceUnknown {
            service: service.clone(),
            has: plan.services().keys().cloned().collect(),
        }
        .into());
    }
    let inside = commands
        .execution
        .inside(&plan, service, &mut commands.work)
        .map_err(|error| PipelineError::Refused(error.to_string()))?
        .ok_or_else(|| RuleError::ServiceNotRunning(service.clone()))?;
    let id = ExecId::generate();
    // The lock first: a record without one would be taken for abandoned.
    let lock = WorkspaceLock::acquire(session.store.root(), lock_id(id))?;
    let exec = Exec {
        id,
        installation: start.installation,
        service: service.clone(),
        caller: Caller::new(&commands.login, start.client.as_deref()),
        terminal: start.terminal.is_some(),
        started_at: session.clock.now(),
        ended: None,
    };
    let mut tx = session.store.write()?;
    execs::insert(&mut tx, &exec)?;
    tx.commit()?;
    Ok(Admitted {
        id,
        inside,
        command,
        lock,
    })
}

/// Run the command of request `id` to its end, or refuse it. The session is
/// over afterwards.
pub(super) fn serve<W: Write + Send + 'static>(
    mut session: Session<'_>,
    mut connection: Connection<W>,
    id: RequestId,
    project: ProjectId,
    start: &ExecStart,
) -> Result<(), SessionError> {
    let admitted = match admit(&mut session, id, project, start) {
        Ok(admitted) => admitted,
        Err(error) => return connection.reply(id, Reply::Error(error.reply())),
    };
    let Session {
        store,
        clock,
        commands: Some(mut commands),
        ..
    } = session
    else {
        return Ok(());
    };
    let record = Record {
        store,
        clock,
        id: admitted.id,
        lock: admitted.lock,
    };
    let native = commands.execution.enter(&EnterRequest {
        exec: admitted.id,
        inside: &admitted.inside,
        command: &admitted.command,
        terminal: start.terminal.is_some(),
        input: start.terminal.is_some() || start.input,
    });
    let streams = Streams {
        terminal: start.terminal,
        input: start.input,
    };
    let running = match commands.work.interact(&native, streams) {
        Ok(running) => running,
        Err(error) => {
            record.end(ExecEnd::Failed)?;
            let reply = ErrorReply::new(ErrorCode::Internal, error.to_string());
            return connection.reply(id, Reply::Error(reply));
        }
    };
    let watch = Watch {
        exec: admitted.id,
        inside: admitted.inside,
        execution: commands.execution,
        work: &mut commands.work,
    };
    follow(connection, (id, start.errors), running, watch, record)
}

/// Carry the streams of a command that runs until both it and the client's
/// interest in it are over.
fn follow<W: Write + Send + 'static>(
    connection: Connection<W>,
    streams: (RequestId, RequestId),
    running: Interactive,
    mut watch: Watch<'_>,
    record: Record<'_>,
) -> Result<(), SessionError> {
    let (inbox, output) = connection.split();
    let (mut carrier, process, outputs) = Carrier::new(inbox, streams, running);
    let outbox = Arc::clone(&carrier.shared.outbox);
    let body = Reply::ExecStarted(record.id);
    // The first frame, so nothing the command writes overtakes it.
    let id = streams.0;
    let started = outbox.say(&ServerMessage::Reply { id, body });
    let written = write_out(output, &carrier.shared);
    for (stream, from) in outputs {
        read_out(from, stream, &carrier.shared);
    }
    match started.and_then(|()| carrier.until_exit(&process, &written)) {
        Ok(true) => {
            let code = process.finish();
            let how = if carrier.shared.cut.load(Ordering::Acquire) {
                ExecEnd::Failed
            } else {
                watch.outcome(code)
            };
            // What it left in the background ends with it. When that fails,
            // the open record has the next session try again.
            let left = watch.execution.end(watch.exec, watch.work);
            let recorded = left.map_or(Ok(()), |()| record.end(how));
            outbox.say(&ServerMessage::Exec(ExecEvent::Ended(how)))?;
            outbox.close();
            carrier.until_written(&written)?;
            Ok(recorded?)
        }
        gone => {
            if let Some(end) = gone.as_ref().err().and_then(SessionError::end) {
                let _ = outbox.say(&ServerMessage::Closing(end));
            }
            outbox.close();
            if watch.end(process).is_ok() {
                record.end(ExecEnd::ClientGone)?;
            }
            // The client may never take the rest.
            let _ = written.recv_timeout(ENDS_WITHIN);
            gone.map(|_| ())
        }
    }
}

/// The session's side of a running command.
struct Carrier {
    inbox: Inbox,
    /// The stream of the request: input one way, output the other.
    stream: RequestId,
    shared: Shared,
    /// Where input goes until it ends.
    input: Option<Sender<Vec<u8>>>,
    /// Bytes of input the command has not taken yet.
    untaken: Arc<AtomicUsize>,
    /// When the client was last heard.
    heard: Instant,
}
impl Carrier {
    /// With the process and its outputs, each with its stream.
    fn new(
        inbox: Inbox,
        (stream, errors): (RequestId, RequestId),
        running: Interactive,
    ) -> (Self, Process, Vec<(RequestId, Output)>) {
        let waker = inbox.waker();
        let shared = Shared {
            outbox: Arc::default(),
            waker: waker.clone(),
            reading: Arc::default(),
            cut: Arc::default(),
        };
        let Interactive {
            input,
            output,
            errors: error_output,
            process,
        } = running;
        process.when_ended(move || waker.wake());
        let untaken = Arc::default();
        let input = input.map(|to| write_in(to, &shared, &untaken));
        let outputs = output.map(|output| (stream, output)).into_iter();
        let outputs = outputs.chain(error_output.map(|output| (errors, output)));
        let carrier = Self {
            inbox,
            stream,
            shared,
            input,
            untaken,
            heard: Instant::now(),
        };
        (carrier, process, outputs.collect())
    }

    /// Carry both ways until the command ended and all its output was read
    /// (`true`), or the client is gone.
    fn until_exit(
        &mut self,
        process: &Process,
        written: &Receiver<()>,
    ) -> Result<bool, SessionError> {
        loop {
            if process.exited() && self.shared.reading.load(Ordering::Acquire) == 0 {
                return Ok(true);
            }
            if over(written) {
                return Ok(false);
            }
            match self.next()? {
                Next::End => return Ok(false),
                Next::Woken => {}
                Next::Frame(Frame::Chunk { stream, data }) => self.input(stream, data)?,
                Next::Frame(Frame::Message(body)) => self.message(&decode(&body)?, process)?,
            }
        }
    }

    /// Wait until the client was given everything. It may still send what it
    /// sent before it heard of the end.
    fn until_written(&mut self, written: &Receiver<()>) -> Result<(), SessionError> {
        while !over(written) {
            match self.next()? {
                Next::End => return Ok(()),
                Next::Woken | Next::Frame(_) => {}
            }
        }
        Ok(())
    }

    fn next(&mut self) -> Result<Next, SessionError> {
        // Waking up by itself does not make the session hear a client.
        let next = self.inbox.next(IDLE.saturating_sub(self.heard.elapsed()))?;
        if let Next::Frame(_) = next {
            self.heard = Instant::now();
        }
        Ok(next)
    }

    fn input(&mut self, id: RequestId, data: Vec<u8>) -> Result<(), SessionError> {
        let violation = |what: &str| Err(SessionError::Protocol(what.to_owned()));
        let Some(input) = self.input.as_ref().filter(|_| id == self.stream) else {
            return violation("bytes for no input of the command");
        };
        let before = self.untaken.fetch_add(data.len(), Ordering::AcqRel);
        if before + data.len() > EXEC_WINDOW {
            return violation("more input than the command has room for");
        }
        // The thread behind it ends only with the outbox.
        let _ = input.send(data);
        Ok(())
    }

    fn message(&mut self, message: &ClientMessage, process: &Process) -> Result<(), SessionError> {
        match message {
            ClientMessage::Ping(number) => {
                self.shared.outbox.say(&ServerMessage::Pong(*number))?;
            }
            ClientMessage::Exec(ExecControl::EndOfInput) => self.input = None,
            ClientMessage::Exec(ExecControl::Resize(size)) => process.resize(*size),
            ClientMessage::Request { .. } => {
                return Err(SessionError::Protocol("a command runs".to_owned()));
            }
        }
        Ok(())
    }
}

/// The command inside its container.
struct Watch<'a> {
    exec: ExecId,
    inside: Inside,
    execution: &'a dyn Execution,
    work: &'a mut dyn Work,
}
impl Watch<'_> {
    /// How a native command that ended by itself with `code` ended. A
    /// container that stops takes the command with it, and what the native
    /// command says then is no exit code of it.
    fn outcome(&mut self, code: Option<i32>) -> ExecEnd {
        let code = code.and_then(|code| u8::try_from(code).ok());
        if code == Some(0) {
            return ExecEnd::Exited(0);
        }
        match (self.execution.still_runs(&self.inside, self.work), code) {
            (Ok(false), _) => ExecEnd::ServiceStopped,
            (Ok(true) | Err(_), Some(code)) => ExecEnd::Exited(code),
            (Ok(true) | Err(_), None) => ExecEnd::Failed,
        }
    }

    /// End the command, wherever it is.
    fn end(&mut self, process: Process) -> Result<(), vsdeploy_backend::BackendError> {
        let first = self.execution.end(self.exec, self.work);
        let until = Instant::now() + ENDS_WITHIN;
        while first.is_ok() && !process.exited() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        process.kill();
        process.finish();
        // It may have been about to start when it was first looked for.
        self.execution.end(self.exec, self.work)
    }
}
