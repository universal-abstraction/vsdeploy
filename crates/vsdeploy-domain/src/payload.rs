//! Payloads that travel apart from their command: size and SHA-256 are part of
//! the command, the bytes are put before it and checked against them (D28).
use crate::{
    id::InstallationId,
    source::ARCHIVE_MAX_BYTES,
    value::{Digest, ValueError},
};
use serde::{Deserialize, Serialize};

/// Largest payload: the size limit of a source archive.
pub const PAYLOAD_MAX_BYTES: u64 = ARCHIVE_MAX_BYTES;

/// Size and SHA-256 of bytes a command refers to; an empty payload has no bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "PayloadDocument")]
pub struct Payload {
    size: u64,
    digest: Digest,
}
impl Payload {
    pub fn new(size: u64, digest: Digest) -> Result<Self, ValueError> {
        if size > PAYLOAD_MAX_BYTES {
            return Err(ValueError::new("payload", "at most 128 MiB"));
        }
        Ok(Self { size, digest })
    }
    pub fn of(data: &[u8]) -> Result<Self, ValueError> {
        Self::new(data.len() as u64, Digest::of(data))
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
}

/// Content a command consumes (D28): put and stored under its digest before
/// the command is submitted, so the command only refers to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Content {
    /// A source archive (`release publish`), stored once per Store.
    SourceArchive(Payload),
    /// An encoded configuration set (`config apply`), stored for one
    /// Installation only, because it holds its secrets.
    ConfigSet {
        installation: InstallationId,
        payload: Payload,
    },
}
impl Content {
    pub fn payload(&self) -> Payload {
        match self {
            Self::SourceArchive(payload) | Self::ConfigSet { payload, .. } => *payload,
        }
    }

    /// The largest content of this kind; a larger announcement is refused
    /// before any byte is read.
    pub fn max_bytes(&self) -> u64 {
        match self {
            Self::SourceArchive(_) => PAYLOAD_MAX_BYTES,
            Self::ConfigSet { .. } => crate::config_set::CONFIG_SET_MAX_BYTES,
        }
    }

    /// What the content is, for people.
    pub fn describe(&self) -> String {
        match self {
            Self::SourceArchive(payload) => format!("source archive {}", payload.digest()),
            Self::ConfigSet {
                installation,
                payload,
            } => format!(
                "configuration set {} of Installation {installation}",
                payload.digest()
            ),
        }
    }
}

#[derive(Deserialize)]
struct PayloadDocument {
    size: u64,
    digest: Digest,
}
impl TryFrom<PayloadDocument> for Payload {
    type Error = ValueError;
    fn try_from(document: PayloadDocument) -> Result<Self, ValueError> {
        Self::new(document.size, document.digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_are_bounded_also_when_decoded() {
        let digest = Digest::of(b"");
        assert_eq!(Payload::of(b"abc").unwrap().size(), 3);
        assert!(Payload::new(PAYLOAD_MAX_BYTES, digest).is_ok());
        assert!(Payload::new(PAYLOAD_MAX_BYTES + 1, digest).is_err());
        let document = serde_json::json!({ "size": PAYLOAD_MAX_BYTES + 1, "digest": digest });
        assert!(serde_json::from_value::<Payload>(document).is_err());
    }
}
