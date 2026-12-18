//! The core of the vsdeploy server (docs/server.md): the Store, the operation
//! pipeline and its handlers, intake, queries, sessions and the process
//! runner. It depends on no concrete backend.
pub mod host;
mod intake;
mod operations;
pub mod pipeline;
pub mod process;
pub mod queries;
pub mod session;
pub mod store;

#[cfg(test)]
mod testing;
