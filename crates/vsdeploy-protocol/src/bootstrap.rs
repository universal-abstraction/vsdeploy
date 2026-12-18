//! What the bootstrap commands of `vsd-server` print (`store init`, `store
//! show`, `store list`): one JSON document on standard output, which the
//! client decodes into these types. They are not session messages, so the
//! protocol number does not cover them; client and server share one version.
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{StoreId, StoreName, manifest::BackendKind};

/// One Store as `store init` and `store show` describe it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreFacts {
    pub name: StoreName,
    pub id: StoreId,
    pub backend: BackendKind,
    /// The Store schema (`PRAGMA user_version`).
    pub schema: u32,
}

/// The Stores of the runtime account, as `store list` prints them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreNames {
    pub stores: Vec<StoreName>,
}

/// What `vsd-server doctor --store NAME` prints: the facts of the
/// host vsd needs, as the backend and the core read them, without changing
/// anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostReport {
    pub server_version: vsdeploy_domain::Version,
    pub findings: Vec<vsdeploy_domain::host::Finding>,
}
