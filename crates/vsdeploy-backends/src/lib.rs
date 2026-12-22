//! The backends this build has. The only crate that names a concrete backend:
//! each function here is one exhaustive `match`, so a new [`BackendKind`]
//! fails to compile until it is wired, and nothing else changes for it.
use std::path::PathBuf;
use vsdeploy_backend::{
    Artifacts, Definitions, Host, Launcher, Lifecycle, Logs, Observation, Plans, Resources,
    RuntimeAccount,
};
use vsdeploy_backend_podman_quadlet::{
    PodmanHost, PodmanQuadlet, PodmanRuntime, UserManagerLauncher,
};
use vsdeploy_domain::{StoreId, StoreName, manifest::BackendKind};

/// The backend of a Store created without naming one, and of a manifest
/// without a `[deployments.*]` section.
pub const DEFAULT: BackendKind = BackendKind::PodmanQuadlet;

/// Everything a server needs of one Store's backend.
pub trait Runtime: Artifacts + Plans + Resources + Lifecycle + Observation + Logs {}
impl<T: Artifacts + Plans + Resources + Lifecycle + Observation + Logs> Runtime for T {}

/// The checks of a definition; they need no host.
pub fn definitions(kind: BackendKind) -> &'static (dyn Definitions + Sync) {
    match kind {
        BackendKind::PodmanQuadlet => &PodmanQuadlet,
    }
}

/// The backend of Store `store`, working as `account`.
pub fn runtime(kind: BackendKind, account: &RuntimeAccount, store: StoreId) -> Box<dyn Runtime> {
    match kind {
        BackendKind::PodmanQuadlet => Box::new(PodmanRuntime::new(account, store)),
    }
}

/// What the backend needs of this host for `account`.
pub fn host(kind: BackendKind, account: &RuntimeAccount) -> Box<dyn Host> {
    match kind {
        BackendKind::PodmanQuadlet => Box::new(PodmanHost::new(account)),
    }
}

/// The launcher of workers of Store `name`; `server` is the absolute path of
/// the running `vsd-server`.
pub fn launcher(
    kind: BackendKind,
    account: &RuntimeAccount,
    server: PathBuf,
    store: StoreId,
    name: StoreName,
) -> Box<dyn Launcher> {
    match kind {
        BackendKind::PodmanQuadlet => {
            Box::new(UserManagerLauncher::new(account, server, store, name))
        }
    }
}

#[cfg(test)]
mod tests;
