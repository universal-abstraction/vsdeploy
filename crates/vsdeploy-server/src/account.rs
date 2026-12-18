//! The runtime account the server runs as, from the account database (D18):
//! never from the environment or working directory that SSH or sudo passed.
use crate::commands::Error;
use std::path::PathBuf;
use vsdeploy_backend::RuntimeAccount;
use vsdeploy_server_core::store::StoresDir;

/// The account, its Stores and the server's own binary.
pub(crate) struct RuntimeHost {
    pub(crate) account: RuntimeAccount,
    pub(crate) stores: StoresDir,
    pub(crate) binary: PathBuf,
}
impl RuntimeHost {
    /// Resolve the effective user, refuse root, and change into its home so
    /// no inherited working directory is used (A1: sudo keeps the caller's).
    pub(crate) fn resolve() -> Result<Self, Error> {
        let uid = nix::unistd::Uid::effective();
        if uid.is_root() {
            return Err(Error::Host("vsd-server never runs as root".to_owned()));
        }
        let user = nix::unistd::User::from_uid(uid)
            .map_err(|error| Error::Host(format!("cannot read the account database: {error}")))?
            .ok_or_else(|| Error::Host(format!("user {uid} is not in the account database")))?;
        std::env::set_current_dir(&user.dir).map_err(|error| {
            Error::Host(format!(
                "cannot change into {}: {error}",
                user.dir.display()
            ))
        })?;
        let binary = std::env::current_exe()
            .map_err(|error| Error::Host(format!("cannot find the server binary: {error}")))?;
        Ok(Self {
            stores: StoresDir::of_home(&user.dir),
            account: RuntimeAccount {
                name: user.name,
                uid: uid.as_raw(),
                home: user.dir,
            },
            binary,
        })
    }
}
