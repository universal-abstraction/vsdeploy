//! Byte transfers in chunk frames. The command that opens a transfer announces
//! its [`Payload`]; the receiver checks size and digest before any byte is used.
use vsdeploy_domain::{Hasher, payload::Payload};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    #[error("more bytes arrived than the command announced")]
    TooLarge,
    #[error("the transfer ended after {received} of {expected} bytes")]
    Incomplete { received: u64, expected: u64 },
    #[error("the transferred bytes do not match the announced SHA-256")]
    Digest,
}

/// Checks the chunks of one announced payload.
pub struct TransferReceiver {
    expected: Payload,
    received: u64,
    hasher: Hasher,
}
impl TransferReceiver {
    pub fn new(expected: Payload) -> Self {
        Self {
            expected,
            received: 0,
            hasher: Hasher::default(),
        }
    }
    /// Account for one chunk; more bytes than announced is an error.
    pub fn accept(&mut self, data: &[u8]) -> Result<(), TransferError> {
        let received = self.received.saturating_add(data.len() as u64);
        if received > self.expected.size() {
            return Err(TransferError::TooLarge);
        }
        self.received = received;
        self.hasher.update(data);
        Ok(())
    }
    pub fn is_complete(&self) -> bool {
        self.received == self.expected.size()
    }
    /// Succeeds only if every announced byte arrived with the announced digest.
    pub fn finish(self) -> Result<Payload, TransferError> {
        if !self.is_complete() {
            return Err(TransferError::Incomplete {
                received: self.received,
                expected: self.expected.size(),
            });
        }
        if self.hasher.finish() != self.expected.digest() {
            return Err(TransferError::Digest);
        }
        Ok(self.expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transfer_is_checked_for_size_and_digest() {
        let payload = Payload::of(b"abcdef").unwrap();
        let mut receiver = TransferReceiver::new(payload);
        receiver.accept(b"abc").unwrap();
        assert!(!receiver.is_complete());
        receiver.accept(b"def").unwrap();
        assert_eq!(receiver.finish().unwrap(), payload);

        let mut short = TransferReceiver::new(payload);
        short.accept(b"abc").unwrap();
        assert_eq!(
            short.finish().unwrap_err(),
            TransferError::Incomplete {
                received: 3,
                expected: 6
            }
        );
        let mut long = TransferReceiver::new(payload);
        assert_eq!(
            long.accept(b"abcdefg").unwrap_err(),
            TransferError::TooLarge
        );
        let mut changed = TransferReceiver::new(payload);
        changed.accept(b"abcdeX").unwrap();
        assert_eq!(changed.finish().unwrap_err(), TransferError::Digest);
    }

    #[test]
    fn an_empty_payload_needs_no_chunks() {
        let empty = Payload::of(b"").unwrap();
        assert!(TransferReceiver::new(empty).finish().is_ok());
    }
}
