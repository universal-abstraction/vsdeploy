//! The session with a server (D33): transports that start `vsd-server` and
//! carry its input and output (D38), and the session over them with the
//! protocol's requests in typed form. This crate looks nothing up: no
//! environment, no current directory, no files of the user. What it needs is
//! given to it, and local state belongs to `vsdeploy-workspace`.
pub mod error;
pub mod session;
pub mod transport;

pub use error::{ClientError, Result, SubmitError};

/// The version of this client, which the handshake announces.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
