//! The setup of a server before any session (docs/contracts/transport.md):
//! uploading `vsd-server` and saying what an administrator runs, creating and
//! showing a Store, and the report of `vsd doctor`. It needs a Remote profile
//! and nothing else of this machine's state, which is why it is a crate above
//! `vsdeploy-workspace` and not a part of it.
mod bootstrap;
mod error;
mod server_binary;

pub use bootstrap::*;
pub use error::{Result, SetupError};
pub use server_binary::{INSTALLED, ServerBinary, ServerBinaryError};

#[cfg(test)]
mod testing;
