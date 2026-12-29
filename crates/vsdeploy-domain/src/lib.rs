//! Domain of vsdeploy, shared by client and server (docs/domain.md): identities,
//! validated values, the Project manifest parser and the first-release models
//! with their invariants. Pure Rust: no I/O, no async, no persistence.
#![allow(
    clippy::zero_sized_map_values,
    reason = "a resource spec is two one-variant hooks today (docs/extensions.md); maps of them keep the shape later variants fill"
)]
pub mod attachment;
pub mod change;
pub mod check;
pub mod config_set;
pub mod draft;
pub mod effect;
pub mod exec;
pub mod host;
pub mod id;
pub mod installation;
pub mod logs;
pub mod manifest;
pub mod network;
pub mod notice;
pub mod once;
pub mod operation;
pub mod payload;
pub mod plan;
pub mod reference;
pub mod release;
pub mod remedy;
pub mod resource;
pub mod retention;
pub mod revision;
pub mod rule;
pub mod settings;
pub mod source;
pub mod status;
pub mod symptom;
mod text_serde;
pub mod value;

#[cfg(test)]
mod testing;

pub use id::{
    CheckId, DraftId, ExecId, InstallationId, InvalidId, NetworkId, OperationId, PlanId, ProjectId,
    ReleaseId, ResourceId, RevisionId, StoreId,
};
pub use notice::Notice;
pub use reference::{IdPrefix, Reference, ReleaseRef, RevisionRef};
pub use remedy::Remedy;
pub use rule::RuleError;
pub use symptom::Symptom;
pub use value::{
    Argv, ConfigName, ContainerUser, Digest, DraftGeneration, EnvName, Hasher, ImageReference,
    InstallationName, InstanceIndex, LogicalName, MountPath, NetworkName, ProjectName, Reason,
    RelativePath, ReleaseSequence, RevisionNumber, StoreKey, StoreName, Timestamp, ValueError,
    Version,
};
