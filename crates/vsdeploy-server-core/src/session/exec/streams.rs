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
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
};
use vsdeploy_protocol::{ExecEvent, MAX_CHUNK, RequestId, ServerMessage, append_chunk, encode};

/// Output that waits for the client; a command that writes faster waits too.
const OUTPUT_MAX: usize = 512 * 1024;

/// Frames on their way to the client, in order.
#[derive(Default)]
pub(super) struct Outbox {
    queue: Mutex<Queue>,
    changed: Condvar,
}
#[derive(Default)]
struct Queue {
    frames: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Nothing more comes.
    closed: bool,
    /// Nobody takes them any more.
    broken: bool,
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

    fn put(&self, mut queue: MutexGuard<'_, Queue>, frame: Vec<u8>) {
        queue.bytes += frame.len();
        queue.frames.push_back(frame);
        self.changed.notify_all();
    }

    /// Output of the command: waits while too much of it waits. Whether
    /// anybody still takes it.
    fn output(&self, frame: Vec<u8>) -> bool {
        let mut queue = self.queue();
        while queue.bytes >= OUTPUT_MAX && !queue.broken && !queue.closed {
            queue = self.wait(queue);
        }
        let taken = !queue.broken && !queue.closed;
        if taken {
            self.put(queue, frame);
        }
        taken
    }

    /// A message of the session, which never waits.
    pub(super) fn say(&self, message: &ServerMessage) -> Result<(), SessionError> {
        let mut frame = Vec::new();
        encode(message, &mut frame)?;
        let queue = self.queue();
        if !queue.broken && !queue.closed {
            self.put(queue, frame);
        }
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
                queue.bytes -= frame.len();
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
    } = shared.clone();
    reading.fetch_add(1, Ordering::AcqRel);
    std::thread::spawn(move || {
        let mut buffer = vec![0; MAX_CHUNK];
        loop {
            let read = from.read(&mut buffer);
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
