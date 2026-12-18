//! Frames: a big-endian u32 length, a kind byte and a body. The decoder is fed
//! with bytes as they arrive and never allocates more than one frame.
use crate::RequestId;

/// Largest frame, kind byte and body included.
pub const MAX_FRAME: usize = 1024 * 1024;
/// Largest data part of a chunk frame.
pub const MAX_CHUNK: usize = 64 * 1024;

const MESSAGE: u8 = 1;
const CHUNK: u8 = 2;
const LENGTH: usize = 4;
const STREAM: usize = 4;

/// A frame or message that cannot be encoded or decoded.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("frame length {0} is outside 1 to {MAX_FRAME} bytes")]
    Length(u64),
    #[error("unknown frame kind {0}")]
    Kind(u8),
    #[error("chunk data must be 1 to {MAX_CHUNK} bytes")]
    Chunk,
    #[error("message cannot be encoded: {0}")]
    Encode(String),
    #[error("message cannot be decoded: {0}")]
    Decode(String),
}

/// One decoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// The postcard encoding of one message.
    Message(Vec<u8>),
    /// Raw bytes of the stream that request `stream` opened.
    Chunk { stream: RequestId, data: Vec<u8> },
}

fn append(kind: u8, parts: &[&[u8]], out: &mut Vec<u8>) -> Result<(), CodecError> {
    let length = 1 + parts.iter().map(|part| part.len()).sum::<usize>();
    let header = u32::try_from(length)
        .ok()
        .filter(|_| length <= MAX_FRAME)
        .ok_or(CodecError::Length(length as u64))?;
    out.extend_from_slice(&header.to_be_bytes());
    out.push(kind);
    for part in parts {
        out.extend_from_slice(part);
    }
    Ok(())
}

/// Append one message frame with already encoded message bytes.
pub(crate) fn append_message(body: &[u8], out: &mut Vec<u8>) -> Result<(), CodecError> {
    append(MESSAGE, &[body], out)
}

/// Append one chunk frame of `stream`.
pub fn append_chunk(stream: RequestId, data: &[u8], out: &mut Vec<u8>) -> Result<(), CodecError> {
    if data.is_empty() || data.len() > MAX_CHUNK {
        return Err(CodecError::Chunk);
    }
    append(CHUNK, &[&stream.get().to_be_bytes(), data], out)
}

/// Splits a byte stream into frames. Push bytes as they arrive, then take
/// frames until `next` returns `None`.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
    /// Bytes before `start` belong to frames already returned; they are
    /// dropped on the next push, so each byte is moved at most once.
    start: usize,
}
impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.drain(..self.start);
        self.start = 0;
        self.buffer.extend_from_slice(bytes);
    }

    /// No bytes of an unfinished frame are held.
    pub fn is_empty(&self) -> bool {
        self.start >= self.buffer.len()
    }

    /// The next complete frame. A malformed frame is an error; the session
    /// must then be closed, because the byte stream has lost its framing.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, CodecError> {
        let pending = &self.buffer[self.start..];
        let Some(header) = pending.first_chunk::<LENGTH>() else {
            return Ok(None);
        };
        let length = u32::from_be_bytes(*header) as usize;
        if length == 0 || length > MAX_FRAME {
            return Err(CodecError::Length(length as u64));
        }
        let Some(frame) = pending.get(LENGTH..LENGTH + length) else {
            return Ok(None);
        };
        let Some((kind, body)) = frame.split_first() else {
            return Err(CodecError::Length(0));
        };
        let decoded = match *kind {
            MESSAGE => Frame::Message(body.to_vec()),
            CHUNK => chunk(body)?,
            other => return Err(CodecError::Kind(other)),
        };
        self.start += LENGTH + length;
        Ok(Some(decoded))
    }
}

fn chunk(body: &[u8]) -> Result<Frame, CodecError> {
    let Some((stream, data)) = body.split_first_chunk::<STREAM>() else {
        return Err(CodecError::Chunk);
    };
    if data.is_empty() || data.len() > MAX_CHUNK {
        return Err(CodecError::Chunk);
    }
    Ok(Frame::Chunk {
        stream: RequestId::new(u32::from_be_bytes(*stream)),
        data: data.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_arbitrary_splits() {
        let mut bytes = Vec::new();
        append_message(b"hello", &mut bytes).unwrap();
        append_chunk(RequestId::new(7), &[0, 1, 2, 255], &mut bytes).unwrap();
        let mut decoder = FrameDecoder::default();
        let mut frames = Vec::new();
        for byte in bytes {
            decoder.push(&[byte]);
            while let Some(frame) = decoder.next_frame().unwrap() {
                frames.push(frame);
            }
        }
        assert_eq!(
            frames,
            [
                Frame::Message(b"hello".to_vec()),
                Frame::Chunk {
                    stream: RequestId::new(7),
                    data: vec![0, 1, 2, 255]
                }
            ]
        );
    }

    #[test]
    fn many_frames_in_one_push_are_returned_in_order() {
        let mut bytes = Vec::new();
        for index in 0..1000_u32 {
            append_chunk(RequestId::new(index), &index.to_be_bytes(), &mut bytes).unwrap();
        }
        let mut decoder = FrameDecoder::default();
        decoder.push(&bytes);
        let mut count = 0_u32;
        while let Some(Frame::Chunk { stream, data }) = decoder.next_frame().unwrap() {
            assert_eq!((stream.get(), data), (count, count.to_be_bytes().to_vec()));
            count += 1;
        }
        assert_eq!(count, 1000);
        decoder.push(&[0, 0]);
        assert_eq!(
            decoder.next_frame().unwrap(),
            None,
            "a partial header waits for more bytes"
        );
    }

    #[test]
    fn lengths_are_checked_before_allocation() {
        for length in [0_u32, u32::try_from(MAX_FRAME + 1).unwrap(), u32::MAX] {
            let mut decoder = FrameDecoder::default();
            decoder.push(&length.to_be_bytes());
            assert_eq!(
                decoder.next_frame().unwrap_err(),
                CodecError::Length(u64::from(length))
            );
        }
        let mut out = Vec::new();
        let large = vec![0; MAX_FRAME];
        assert!(matches!(
            append_message(&large, &mut out),
            Err(CodecError::Length(_))
        ));
        assert!(out.is_empty(), "a refused frame writes nothing");
    }

    #[test]
    fn unknown_kinds_and_empty_or_large_chunks_are_refused() {
        let mut decoder = FrameDecoder::default();
        decoder.push(&[0, 0, 0, 2, 9, 0]);
        assert_eq!(decoder.next_frame().unwrap_err(), CodecError::Kind(9));
        let mut out = Vec::new();
        assert_eq!(
            append_chunk(RequestId::new(1), &[], &mut out),
            Err(CodecError::Chunk)
        );
        let large = vec![0; MAX_CHUNK + 1];
        assert_eq!(
            append_chunk(RequestId::new(1), &large, &mut out),
            Err(CodecError::Chunk)
        );
        let mut decoder = FrameDecoder::default();
        decoder.push(&[0, 0, 0, 5, CHUNK, 0, 0, 0, 1]);
        assert_eq!(
            decoder.next_frame().unwrap_err(),
            CodecError::Chunk,
            "chunk without data"
        );
    }
}
