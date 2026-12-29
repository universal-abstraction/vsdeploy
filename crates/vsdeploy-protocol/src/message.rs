//! Messages after the handshake, and their encoding into frames.
use crate::{
    ChangePage, CodecError, ErrorReply, Frame, Hello, HelloReply, OperationView, PageLimit,
    SessionEnd, Submission, frame::append_message,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use vsdeploy_domain::{OperationId, ProjectId};

/// Names a request within one session; the client chooses it, every answer and
/// every chunk of the request's stream carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(u32);
impl RequestId {
    pub const fn new(value: u32) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMessage {
    Request {
        id: RequestId,
        body: ClientRequest,
    },
    /// Liveness; the server answers with the same number.
    Ping(u32),
    /// About the command that runs since [`ClientRequest::Exec`].
    Exec(crate::ExecControl),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientRequest {
    /// Content a later submission refers to, followed by its chunks (D28).
    /// The server stores it under its digest and answers `Stored`; it is not
    /// an operation and repeating it is harmless.
    Put {
        project: ProjectId,
        content: vsdeploy_domain::payload::Content,
    },
    /// A mutation; its content was put before, it carries no bytes.
    Submit(Box<Submission>),
    Status {
        operation: OperationId,
    },
    Changes {
        project: ProjectId,
        since: crate::ChangeCursor,
        limit: PageLimit,
    },
    /// A read; the server refuses with `project_mismatch` if its subject belongs
    /// to another Project. A query of the Store's own objects needs none.
    Query {
        project: Option<ProjectId>,
        query: crate::QueryRequest,
    },
    /// Run a command inside a running service of `project`; the session is
    /// about it until [`crate::ExecEvent::Ended`].
    Exec {
        project: ProjectId,
        start: Box<crate::ExecStart>,
    },
}

#[allow(
    clippy::large_enum_variant,
    reason = "a message is built once per request and encoded right away; boxing gains nothing"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMessage {
    Reply {
        id: RequestId,
        body: Reply,
    },
    Pong(u32),
    /// About the command that runs since [`Reply::ExecStarted`].
    Exec(crate::ExecEvent),
    /// The last message of a session the server ends by itself.
    Closing(SessionEnd),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    /// The operation is stored (D7); a repeated submission with the same ID and
    /// request returns its current state.
    Accepted(OperationView),
    /// The content of a `Put` is stored; the same answer whether or not the
    /// Store had it before (D28).
    Stored(vsdeploy_domain::payload::Content),
    Status(OperationView),
    Changes(ChangePage),
    Query(crate::QueryResult),
    /// The command runs: its input is taken and its output follows.
    ExecStarted(vsdeploy_domain::ExecId),
    /// A submission refused before anything was recorded (D27b): no
    /// operation, change, worker or log exists for it.
    NotAccepted(ErrorReply),
    /// Any other failure; for a submission its outcome is not known.
    Error(ErrorReply),
}

/// Append `message` as one message frame.
pub fn encode<M: Serialize>(message: &M, out: &mut Vec<u8>) -> Result<(), CodecError> {
    let body =
        postcard::to_allocvec(message).map_err(|error| CodecError::Encode(error.to_string()))?;
    append_message(&body, out)
}

/// The size `value` takes in a message body, for answers that must fit in
/// one frame.
pub fn encoded_len<M: Serialize>(value: &M) -> Result<usize, CodecError> {
    postcard::to_allocvec(value)
        .map(|body| body.len())
        .map_err(|error| CodecError::Encode(error.to_string()))
}

/// Decode the body of a message frame; trailing bytes are an error.
pub fn decode<M: DeserializeOwned>(body: &[u8]) -> Result<M, CodecError> {
    let (message, rest) =
        postcard::take_from_bytes(body).map_err(|error| CodecError::Decode(error.to_string()))?;
    if !rest.is_empty() {
        return Err(CodecError::Decode(format!("{} trailing bytes", rest.len())));
    }
    Ok(message)
}

/// Which side sent a frame, and whether it is that side's first message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    Client { first: bool },
    Server { first: bool },
}

fn render<M: DeserializeOwned + std::fmt::Debug>(body: &[u8]) -> String {
    decode::<M>(body).map_or_else(
        |error| format!("undecodable message bytes={}: {error}", body.len()),
        |message| format!("{message:?}"),
    )
}

/// A readable rendering of a frame, for debugging and logs (D17). The encoding
/// is not self-describing, so the sender decides how a message is read. Chunk
/// data is shown by size only, because it can hold private configuration.
pub fn describe(frame: &Frame, sender: Sender) -> String {
    match frame {
        Frame::Chunk { stream, data } => {
            format!("chunk stream={} bytes={}", stream.get(), data.len())
        }
        Frame::Message(body) => match sender {
            Sender::Client { first: true } => render::<Hello>(body),
            Sender::Client { first: false } => render::<ClientMessage>(body),
            Sender::Server { first: true } => render::<HelloReply>(body),
            Sender::Server { first: false } => render::<ServerMessage>(body),
        },
    }
}
