//! All local state of `vsd` and the commands that keep it in step with a
//! server (D33): the user's directories ([`home`]), Remote profiles and
//! Targets, tickets, the working copy's private `.vsd/` with its
//! configuration copies and the context journal ([`workdir`]), the user's
//! settings, and the one path every mutation takes through the session of
//! `vsdeploy-client` ([`operations`]). A command opens one [`link::Link`]
//! and works through it. Front ends (the CLI, a later TUI) call this crate
//! and never submit through the client directly.
mod catch_up;
pub mod config;
pub mod deploy;
pub mod edition;
pub mod error;
pub mod exec;
pub mod fleet;
pub mod history;
pub mod home;
pub mod installations;
pub mod interrupt;
pub mod link;
pub mod names;
pub mod networks;
pub mod once;
pub mod operations;
mod private_files;
pub mod pruning;
mod recording;
pub mod references;
pub mod releases;
pub mod remote;
pub mod settings;
pub mod status;
pub mod target;
pub mod ticket;
pub mod user;
pub mod workdir;

pub use error::{Result, WorkspaceError};
pub use vsdeploy_client::{
    VERSION,
    transport::{Access, Stage},
};
pub use vsdeploy_domain::{ProjectId, StoreId, StoreName};

#[cfg(test)]
mod testing;
