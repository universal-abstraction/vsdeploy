//! The session protocol between `vsd` and `vsd-server` (D17,
//! docs/contracts/protocol.md): frames, the handshake, messages, byte
//! transfers and error codes. Sans-I/O: client and server bring their own I/O.
mod bootstrap;
mod detail;
mod error;
mod exec;
mod frame;
mod handshake;
mod message;
mod overview;
mod query;
pub mod selector;
mod session;
mod submission;
mod transfer;
mod view;

pub use bootstrap::{
    HostPreparation, HostReport, PrepareAnswer, ServerBuild, StoreFacts, StoreNames,
};
pub use detail::{
    CancelledOperation, CheckRunsView, CheckView, ManifestChange, OperationDetail, PlanView,
    Reasons, ReplacedPlan,
};
pub use error::{ErrorCode, ErrorReply};
pub use exec::{EXEC_WINDOW, ExecControl, ExecEvent, ExecList, ExecPage, ExecStart};
pub use frame::{CodecError, Frame, FrameDecoder, MAX_CHUNK, MAX_FRAME, append_chunk};
pub use handshake::{Hello, HelloReply};
pub use message::{
    ClientMessage, ClientRequest, Reply, RequestId, Sender, ServerMessage, decode, describe,
    encode, encoded_len,
};
pub use overview::{
    FOUND_MAX, Find, FoundInstallation, FoundProject, FoundProjects, Overview, OverviewCursor,
    OverviewPage, OverviewRow, PUBLISH_MIN_FREE_BYTES, ProjectLabel, StoreDescribe,
    StoreDescription,
};
pub use query::{
    ActiveView, Answer, ArtifactView, COMMAND_STEPS_MAX, CommandView, Condition, ConfigChanges,
    ConfigDownload, ConfigView, Download, ExamplesDownload, InstallationDetail, InstallationEntry,
    InstallationList, InstallationLogs, InstallationPage, InstallationSelector, InstallationShow,
    InstallationSummary, LogLines, LogsDownload, NetworkDetail, NetworkList, NetworkPage,
    NetworkShow, NetworkSummary, OPERATION_LOG_PART_MAX, OperationAbout, OperationEntry,
    OperationList, OperationLog, OperationLogDownload, OperationPage, PlanShow, Query, QueryInfo,
    QueryRequest, QueryResult, ReleaseDetail, ReleaseExamples, ReleaseList, ReleasePage,
    ReleaseShow, ReleaseSummary, ReleaseUse, ReleaseUseKind, ResourceView, RevisionConfigGet,
    RevisionEntry, RevisionList, RevisionPage, RevisionShow, RevisionSummary, RuntimeView,
    ServiceView, SettingsView, WaitingView,
};
pub use session::{IDLE, PING_EVERY, SessionEnd};
pub use submission::Submission;
pub use transfer::{TransferError, TransferReceiver};
pub use view::{ChangeCursor, ChangePage, ChangeRecord, OperationView, PageLimit};

/// The protocol number both sides must share. Raise it with every change of a
/// message after the handshake; the schema test enforces it.
pub const PROTOCOL: u32 = 42;

#[cfg(test)]
mod tests;
