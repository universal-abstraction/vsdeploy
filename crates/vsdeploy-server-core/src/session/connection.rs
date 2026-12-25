//! The framed byte stream of a session: one thread reads the input so a
//! silent client can be dropped after [`IDLE`]; frames are decoded and
//! checked before allocation by the protocol's decoder.
use super::SessionError;
use serde::Serialize;
use std::{
    io::{Read, Write},
    sync::mpsc::{Receiver, RecvTimeoutError, sync_channel},
    time::Duration,
};
use vsdeploy_protocol::{Frame, FrameDecoder, RequestId, append_chunk, encode};

/// A session without any input for this long ends; clients ping every 10 s.
pub(super) const IDLE: Duration = Duration::from_mins(1);
/// Bytes read from the input at a time.
const READ_SIZE: usize = 64 * 1024;
/// Read buffers waiting for the session; the reader stops reading when full.
const QUEUE: usize = 16;

/// A client's byte stream, after its `Hello` was answered.
pub struct Connection<W> {
    inbox: Receiver<Vec<u8>>,
    decoder: FrameDecoder,
    output: W,
}
impl<W: Write> Connection<W> {
    pub(super) fn new(mut input: impl Read + Send + 'static, output: W) -> Self {
        let (sender, inbox) = sync_channel(QUEUE);
        std::thread::spawn(move || {
            let mut buffer = vec![0; READ_SIZE];
            while let Ok(read) = input.read(&mut buffer) {
                if read == 0 || sender.send(buffer[..read].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            inbox,
            decoder: FrameDecoder::default(),
            output,
        }
    }

    /// The next frame; `None` when the client closed its side.
    pub(super) fn next_frame(&mut self) -> Result<Option<Frame>, SessionError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(Some(frame));
            }
            match self.inbox.recv_timeout(IDLE) {
                Ok(bytes) => self.decoder.push(&bytes),
                Err(RecvTimeoutError::Timeout) => return Err(SessionError::Idle),
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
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

    /// Send one chunk of a request's stream (a download).
    pub(super) fn send_chunk(&mut self, id: RequestId, data: &[u8]) -> Result<(), SessionError> {
        let mut bytes = Vec::new();
        append_chunk(id, data, &mut bytes)?;
        self.output.write_all(&bytes)?;
        self.output.flush()?;
        Ok(())
    }
}
