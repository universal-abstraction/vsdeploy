//! The first message in each direction. Their layout never changes and holds no
//! enum that can grow, so two peers of different protocol versions can still
//! tell each other so.
use serde::{Deserialize, Serialize};
use vsdeploy_domain::{StoreId, Version};

/// The client's first message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub client_version: Version,
    /// The Store the Target names; `None` for bootstrap, before the Remote lists it.
    pub expected_store: Option<StoreId>,
}

/// The server's answer to [`Hello`]. The session continues only if `refused`
/// is `None` and both protocol numbers are equal; otherwise the server closes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloReply {
    pub protocol: u32,
    pub server_version: Version,
    /// The server's Store; `None` if its root holds no Store.
    pub store: Option<StoreId>,
    /// Why the server refuses the session: a different protocol, another Store
    /// than expected, or no Store.
    pub refused: Option<String>,
}
