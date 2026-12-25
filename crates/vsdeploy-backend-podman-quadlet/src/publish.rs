//! Whether a host binding can be published: Podman's port forwarder listens on
//! it as the runtime account, so trying the same tells before anything stops.
use std::{io::ErrorKind, net::SocketAddr};
use vsdeploy_backend::{BackendError, Work};
use vsdeploy_domain::settings::HostBinding;

pub(crate) fn publishable(
    bindings: &[HostBinding],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    for binding in bindings {
        let address = SocketAddr::new(binding.address(), binding.port());
        let Err(error) = work.try_listen(address) else {
            continue;
        };
        if let Some(reason) = refusal(binding, error.kind()) {
            return Err(BackendError::refused(reason));
        }
        work.note(&format!("cannot tell whether {binding} is free: {error}"));
    }
    Ok(())
}

/// Why a start would fail on this binding too, with the way out; `None` when
/// the answer does not tell, such as for `[::]` on a host without IPv6.
fn refusal(binding: &HostBinding, error: ErrorKind) -> Option<String> {
    let address = binding.address();
    if error == ErrorKind::AddrInUse {
        Some(format!(
            "{binding} is in use by another program on the host (`ss -ltnp` names it); stop it or publish another port"
        ))
    } else if error == ErrorKind::PermissionDenied {
        Some(format!(
            "the runtime account may not listen on {binding}: allow ports this low with `net.ipv4.ip_unprivileged_port_start` or publish a higher one"
        ))
    } else if error == ErrorKind::AddrNotAvailable && !address.is_unspecified() {
        Some(format!(
            "the host has no address {address}; publish on one it has"
        ))
    } else {
        None
    }
}
