//! The threads around a running command: one carries frames to the client,
//! one reads each output, one gives the command its input. Each may wait for
//! its stream as long as it takes; what they have to say goes through the
//! [`Outbox`], and the session is woken when one ends.
use super::super::connection::Waker;
use crate::{
    process::interactive::{self, Output},
    session::SessionError,
};
use std::{
    collections::VecDeque,
    fs::File,
    io::Write,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
};
use vsdeploy_protocol::{ExecEvent, MAX_CHUNK, RequestId, ServerMessage, append_chunk, encode};

/// Output that waits for the client; a command that writes faster waits too.
const OUTPUT_MAX: usize = 512 * 1024;
/// Messages of the session that wait for the client. They are short, and a
/// client that reads nothing for days while it sends pings stays below this.
const SAID_MAX: usize = 256 * 1024;

/// Frames on their way to the client, in order.
#[derive(Default)]
pub(super) struct Outbox {
    queue: Mutex<Queue>,
    changed: Condvar,
}
#[derive(Default)]
struct Queue {
    frames: VecDeque<Queued>,
    /// Bytes of output.
    output: usize,
    /// Bytes of messages.
    said: usize,
    /// Nothing more comes.
    closed: bool,
    /// Nobody takes them any more.
    broken: bool,
}
enum Queued {
    Output(Vec<u8>),
    Said(Vec<u8>),
}
impl Outbox {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.changed
            .wait(queue)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Output of the command: waits while too much of it waits. Whether
    /// anybody still takes it.
    fn output(&self, frame: Vec<u8>) -> bool {
        let mut queue = self.queue();
        while queue.output >= OUTPUT_MAX && !queue.broken && !queue.closed {
            queue = self.wait(queue);
        }
        let taken = !queue.broken && !queue.closed;
        if taken {
            queue.output += frame.len();
            queue.frames.push_back(Queued::Output(frame));
            self.changed.notify_all();
        }
        taken
    }

    /// A message of the session, which never waits: a client that asks and
    /// does not read the answers breaks the protocol.
    pub(super) fn say(&self, message: &ServerMessage) -> Result<(), SessionError> {
        let mut frame = Vec::new();
        encode(message, &mut frame)?;
        let mut queue = self.queue();
        if queue.broken || queue.closed {
            return Ok(());
        }
        if queue.said + frame.len() > SAID_MAX {
            let unread = "answers wait that the client does not read";
            return Err(SessionError::Protocol(unread.to_owned()));
        }
        queue.said += frame.len();
        queue.frames.push_back(Queued::Said(frame));
        self.changed.notify_all();
        Ok(())
    }

    pub(super) fn close(&self) {
        self.queue().closed = true;
        self.changed.notify_all();
    }

    fn give_up(&self) {
        self.queue().broken = true;
        self.changed.notify_all();
    }

    /// The next frame; `None` once there will be none.
    fn next(&self) -> Option<Vec<u8>> {
        let mut queue = self.queue();
        loop {
            if queue.broken {
                return None;
            }
            if let Some(frame) = queue.frames.pop_front() {
                let frame = match frame {
                    Queued::Output(frame) => {
                        queue.output -= frame.len();
                        frame
                    }
                    Queued::Said(frame) => {
                        queue.said -= frame.len();
                        frame
                    }
                };
                self.changed.notify_all();
                return Some(frame);
            }
            if queue.closed {
                return None;
            }
            queue = self.wait(queue);
        }
    }
}

/// Carry the frames to the client until there are no more; `written` is
/// closed then.
pub(super) fn write_out(mut output: impl Write + Send + 'static, shared: &Shared) -> Receiver<()> {
    let (outbox, waker) = (Arc::clone(&shared.outbox), shared.waker.clone());
    let (writing, written) = channel::<()>();
    std::thread::spawn(move || {
        while let Some(frame) = outbox.next() {
            if output.write_all(&frame).is_err() || output.flush().is_err() {
                outbox.give_up();
            }
        }
        drop(writing);
        waker.wake();
    });
    written
}

/// Read one output of the command to its end.
pub(super) fn read_out(mut from: Output, stream: RequestId, shared: &Shared) {
    let Shared {
        outbox,
        waker,
        reading,
        cut,
    } = shared.clone();
    reading.fetch_add(1, Ordering::AcqRel);
    std::thread::spawn(move || {
        let mut buffer = vec![0; MAX_CHUNK];
        loop {
            let Ok(read) = from.read(&mut buffer) else {
                cut.store(true, Ordering::Release);
                break;
            };
            let mut frame = Vec::new();
            if read == 0
                || append_chunk(stream, &buffer[..read], &mut frame).is_err()
                || !outbox.output(frame)
            {
                break;
            }
        }
        reading.fetch_sub(1, Ordering::AcqRel);
        waker.wake();
    });
}

/// What the threads around a command share with the session.
#[derive(Clone)]
pub(super) struct Shared {
    pub(super) outbox: Arc<Outbox>,
    pub(super) waker: Waker,
    /// Outputs of the command that have not ended.
    pub(super) reading: Arc<AtomicUsize>,
    /// An output could not be read to its end.
    pub(super) cut: Arc<AtomicBool>,
}

/// Give the command its input as it takes it, and tell the client how much it
/// took. Dropping the sender ends the input. What a command no longer reads
/// is dropped, as a closed pipe does.
pub(super) fn write_in(
    mut to: File,
    shared: &Shared,
    untaken: &Arc<AtomicUsize>,
) -> Sender<Vec<u8>> {
    let (outbox, untaken) = (Arc::clone(&shared.outbox), Arc::clone(untaken));
    let (sender, input) = channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut open = true;
        for bytes in input {
            open = open && interactive::write(&mut to, &bytes);
            untaken.fetch_sub(bytes.len(), Ordering::AcqRel);
            let taken = ExecEvent::Taken(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
            if outbox.say(&ServerMessage::Exec(taken)).is_err() {
                // The session hears of it at the client's next message.
                break;
            }
        }
    });
    sender
}

/// Whether the thread that writes to the client has ended.
pub(super) fn over(written: &Receiver<()>) -> bool {
    written.try_recv() == Err(TryRecvError::Disconnected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client that sends pings and reads nothing does not fill the memory.
    #[test]
    fn answers_nobody_reads_are_a_breach_of_the_protocol() {
        let outbox = Outbox::default();
        let pong = ServerMessage::Pong(7);
        let mut waiting = 0;
        while outbox.say(&pong).is_ok() {
            waiting += 1;
            assert!(waiting <= SAID_MAX);
        }
        // What a client takes makes room again.
        assert!(outbox.next().is_some());
        outbox.say(&pong).unwrap();
        assert!(outbox.say(&pong).is_err());
    }
}
