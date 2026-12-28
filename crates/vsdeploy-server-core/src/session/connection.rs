//! The framed byte stream of a session: one thread reads the input so a
//! silent client can be dropped after [`IDLE`]; frames are decoded and
//! checked before allocation by the protocol's decoder.
use super::SessionError;
use serde::Serialize;
use std::{
    io::{Read, Write},
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    time::Duration,
};
use vsdeploy_protocol::{
    CodecError, ErrorCode, ErrorReply, Frame, FrameDecoder, IDLE, MAX_FRAME, Reply, RequestId,
    ServerMessage, append_chunk, encode,
};

/// Bytes read from the input at a time.
const READ_SIZE: usize = 64 * 1024;
/// Read buffers waiting for the session; the reader stops reading when full.
const QUEUE: usize = 16;

/// What reached the session's side of a connection.
enum Arrival {
    Bytes(Vec<u8>),
    /// The client closed its side.
    End,
    /// Another thread of the session has something to say ([`Waker`]).
    Woken,
}

/// Ends a wait of the session's [`Inbox`] from another thread.
#[derive(Clone)]
pub(super) struct Waker(SyncSender<Arrival>);
impl Waker {
    pub(super) fn wake(&self) {
        // A full queue wakes the session as well.
        let _ = self.0.try_send(Arrival::Woken);
    }
}

/// What the client sends.
pub(super) struct Inbox {
    arrivals: Receiver<Arrival>,
    decoder: FrameDecoder,
    waker: Waker,
}
/// What a wait of an [`Inbox`] ended with.
pub(super) enum Next {
    Frame(Frame),
    End,
    Woken,
}
impl Inbox {
    pub(super) fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// The next thing that happens, within `patience`.
    pub(super) fn next(&mut self, patience: Duration) -> Result<Next, SessionError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(Next::Frame(frame));
            }
            match self.arrivals.recv_timeout(patience) {
                Ok(Arrival::Bytes(bytes)) => self.decoder.push(&bytes),
                Ok(Arrival::Woken) => return Ok(Next::Woken),
                Err(RecvTimeoutError::Timeout) => return Err(SessionError::Idle),
                Ok(Arrival::End) | Err(RecvTimeoutError::Disconnected) => return Ok(Next::End),
            }
        }
    }
}

/// A client's byte stream, after its `Hello` was answered.
pub struct Connection<W> {
    inbox: Inbox,
    output: W,
}
impl<W: Write> Connection<W> {
    pub(super) fn new(mut input: impl Read + Send + 'static, output: W) -> Self {
        let (sender, arrivals) = sync_channel(QUEUE);
        let waker = Waker(sender.clone());
        std::thread::spawn(move || {
            let mut buffer = vec![0; READ_SIZE];
            while let Ok(read) = input.read(&mut buffer) {
                if read == 0
                    || sender
                        .send(Arrival::Bytes(buffer[..read].to_vec()))
                        .is_err()
                {
                    break;
                }
            }
            let _ = sender.send(Arrival::End);
        });
        Self {
            inbox: Inbox {
                arrivals,
                decoder: FrameDecoder::default(),
                waker,
            },
            output,
        }
    }

    /// Its two directions, for a session that goes on with a thread for each.
    pub(super) fn split(self) -> (Inbox, W) {
        (self.inbox, self.output)
    }

    /// The next frame; `None` when the client closed its side.
    pub(super) fn next_frame(&mut self) -> Result<Option<Frame>, SessionError> {
        loop {
            match self.inbox.next(IDLE)? {
                Next::Frame(frame) => return Ok(Some(frame)),
                Next::End => return Ok(None),
                Next::Woken => {}
            }
        }
    }

    pub(super) fn send(&mut self, message: &impl Serialize) -> Result<(), SessionError> {
        let mut bytes = Vec::new();
        encode(message, &mut bytes)?;
        self.output.write_all(&bytes)?;
        self.output.flush()?;
        Ok(())
    }

    /// Answer a request. An answer larger than a message ends the request with
    /// an error, not the session.
    pub(super) fn reply(&mut self, id: RequestId, body: Reply) -> Result<(), SessionError> {
        match self.send(&ServerMessage::Reply { id, body }) {
            Err(SessionError::Codec(CodecError::Length(size))) => {
                let message = format!(
                    "the answer has {size} bytes, more than the {MAX_FRAME} a message can carry"
                );
                let body = Reply::Error(ErrorReply::new(ErrorCode::Internal, message));
                self.send(&ServerMessage::Reply { id, body })
            }
            sent => sent,
        }
    }

    /// Send one chunk of a request's stream (a download).
    pub(super) fn send_chunk(&mut self, id: RequestId, data: &[u8]) -> Result<(), SessionError> {
        let mut bytes = Vec::new();
        append_chunk(id, data, &mut bytes)?;
        self.output.write_all(&bytes)?;
        self.output.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_protocol::decode;

    #[test]
    fn an_answer_too_large_for_a_message_is_an_error_of_its_request() {
        let mut output = Vec::new();
        let id = RequestId::new(7);
        let mut connection = Connection::new(std::io::empty(), &mut output);
        let large = ErrorReply {
            message: "x".repeat(MAX_FRAME),
            ..ErrorReply::new(ErrorCode::Refused, "")
        };
        connection.reply(id, Reply::Error(large)).unwrap();
        let mut decoder = FrameDecoder::default();
        decoder.push(&output);
        let Some(Frame::Message(body)) = decoder.next_frame().unwrap() else {
            panic!("the request is answered");
        };
        let ServerMessage::Reply {
            id: answered,
            body: Reply::Error(error),
        } = decode(&body).unwrap()
        else {
            panic!("the answer is an error");
        };
        assert_eq!((answered, error.code), (id, ErrorCode::Internal));
        assert!(error.message.contains("more than"), "{}", error.message);
    }
}
