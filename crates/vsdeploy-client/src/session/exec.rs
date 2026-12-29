//! A command inside a service over a session (docs/contracts/protocol.md,
//! "Exec"): what the caller reads goes to the command, what the command
//! writes comes back, and its end is known only from the server's own word.
//! A stream that stops before it is an error, whatever arrived.
use super::{NO_REPLY, Patience, REPLY_WITHIN, Session, ended, write};
use crate::error::{ClientError, Result};
use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc::Receiver,
    time::Instant,
};
use vsdeploy_domain::{
    InstallationId, LogicalName, ProjectId,
    exec::{CommandLine, ExecEnd, TerminalSize},
};
use vsdeploy_protocol::{
    ClientMessage, ClientRequest, EXEC_WINDOW, ExecControl, ExecEvent, ExecStart, Frame, MAX_CHUNK,
    Reply, RequestId, ServerMessage, append_chunk, decode, encode,
};

/// The largest piece of input [`Streams::input`] may carry.
pub const INPUT_MAX: usize = MAX_CHUNK;
const READ_SIZE: usize = 64 * 1024;

/// What to run, and where.
#[derive(Clone, Debug)]
pub struct Command {
    pub project: ProjectId,
    pub installation: InstallationId,
    pub service: LogicalName,
    pub words: CommandLine,
    /// The size of the caller's terminal, if the command gets one.
    pub terminal: Option<TerminalSize>,
    /// What this machine calls the person: `user@machine`.
    pub caller: Option<String>,
}

/// The caller's ends of the command's streams.
pub struct Streams<'a> {
    /// What the command reads; it ends when the sender is dropped. Without
    /// one the command reads an empty input. Each piece has 1 to
    /// [`INPUT_MAX`] bytes. An error ends the command: what it read so far
    /// is not all there was.
    pub input: Option<Receiver<std::io::Result<Vec<u8>>>>,
    /// New sizes of the caller's terminal.
    pub sizes: Option<Receiver<TerminalSize>>,
    pub output: &'a mut (dyn AsyncWrite + Send + Unpin),
    pub errors: &'a mut (dyn AsyncWrite + Send + Unpin),
}

/// What happened next.
enum Event {
    Frame(Frame),
    Input(Option<std::io::Result<Vec<u8>>>),
    Size(Option<TerminalSize>),
}

/// The next value of a stream that may be missing: then none ever comes.
async fn next<T>(from: Option<&mut Receiver<T>>) -> Option<T> {
    match from {
        Some(from) => from.recv().await,
        None => std::future::pending().await,
    }
}

impl Session {
    /// Run `command` to its end and carry its streams; the session is good
    /// for nothing but [`Session::close`] afterwards. `started` is called
    /// once the command runs, before anything it wrote is passed on. An
    /// error of the caller's streams is a [`ClientError::Io`].
    ///
    /// Whoever drops this ends the command: the server ends what a lost
    /// client ran.
    pub async fn exec(
        &mut self,
        command: Command,
        mut streams: Streams<'_>,
        started: impl FnOnce(),
    ) -> Result<ExecEnd> {
        let errors = RequestId::new(self.next.wrapping_add(1));
        let start = ExecStart {
            installation: command.installation,
            service: command.service,
            command: command.words.into_words(),
            terminal: command.terminal,
            input: streams.input.is_some(),
            errors,
            client: command.caller,
        };
        let request = ClientRequest::Exec {
            project: command.project,
            start: Box::new(start),
        };
        let id = self.send_request(request).await?;
        let reply = self.reply(id, Patience::Reply).await?;
        // Nothing else is answered on this session.
        self.unanswered = true;
        let Reply::ExecStarted(_) = reply else {
            return Err(ClientError::unexpected(&reply));
        };
        started();
        let end = self.carry(id, errors, &mut streams).await?;
        streams.output.flush().await?;
        streams.errors.flush().await?;
        Ok(end)
    }

    async fn carry(
        &mut self,
        id: RequestId,
        errors: RequestId,
        streams: &mut Streams<'_>,
    ) -> Result<ExecEnd> {
        // What the command has room for.
        let mut room = EXEC_WINDOW;
        loop {
            match self.event(streams, room).await? {
                Event::Input(Some(bytes)) => {
                    let bytes = bytes?;
                    // The server has room for all of it: see `event`.
                    room = room.saturating_sub(bytes.len());
                    let mut frame = Vec::new();
                    append_chunk(id, &bytes, &mut frame)?;
                    self.pass(&frame).await;
                }
                Event::Input(None) => {
                    streams.input = None;
                    self.tell(ExecControl::EndOfInput).await?;
                }
                Event::Size(Some(size)) => self.tell(ExecControl::Resize(size)).await?,
                Event::Size(None) => streams.sizes = None,
                Event::Frame(Frame::Chunk { stream, data }) => {
                    let to = if stream == id {
                        &mut *streams.output
                    } else if stream == errors {
                        &mut *streams.errors
                    } else {
                        return Err(ClientError::Transport(
                            "the server sent a chunk nothing asked for".into(),
                        ));
                    };
                    to.write_all(&data).await?;
                    to.flush().await?;
                }
                Event::Frame(Frame::Message(body)) => match decode(&body)? {
                    ServerMessage::Pong(_) => {}
                    ServerMessage::Closing(end) => return Err(ended(end)),
                    ServerMessage::Exec(ExecEvent::Taken(bytes)) => {
                        room = room.saturating_add(bytes as usize).min(EXEC_WINDOW);
                    }
                    ServerMessage::Exec(ExecEvent::Ended(end)) => return Ok(end),
                    ServerMessage::Reply { body, .. } => {
                        return Err(ClientError::unexpected(&body));
                    }
                },
            }
        }
    }

    /// Wait for whatever comes first. Input is taken only while the server
    /// has room for the largest piece of it. A server that lives answers the
    /// pings, so one that is silent for as long as a reply may take is gone.
    async fn event(&mut self, streams: &mut Streams<'_>, room: usize) -> Result<Event> {
        let deadline = Instant::now() + REPLY_WITHIN;
        let mut buffer = vec![0; READ_SIZE];
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(Event::Frame(frame));
            }
            let input = streams.input.as_mut().filter(|_| room >= INPUT_MAX);
            // Only waits that lose nothing when another one wins.
            let read = tokio::select! {
                read = self.connection.output.read(&mut buffer) => read,
                bytes = next(input) => return Ok(Event::Input(bytes)),
                size = next(streams.sizes.as_mut()) => return Ok(Event::Size(size)),
                () = tokio::time::sleep_until(deadline) => {
                    return Err(ClientError::Lost(NO_REPLY));
                }
            };
            match read {
                Ok(read @ 1..) => self.decoder.push(&buffer[..read]),
                Ok(0) | Err(_) => return Err(self.lost().await),
            }
        }
    }

    async fn tell(&mut self, control: ExecControl) -> Result<()> {
        let mut frame = Vec::new();
        encode(&ClientMessage::Exec(control), &mut frame)?;
        self.pass(&frame).await;
        Ok(())
    }

    /// Send whole frames. When the server is gone, what it sent before says
    /// why; it is read next.
    async fn pass(&mut self, frames: &[u8]) {
        write(&self.input, frames).await;
    }
}
