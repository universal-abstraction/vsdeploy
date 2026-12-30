//! What an Installation shares with the others of its Store: the ports of the
//! host and the names on the networks. Checked when a Revision is made, so a
//! change that cannot run leaves nothing behind, and again when it is
//! prepared, because the others go on meanwhile.
use super::network;
use crate::store::{StoreError, plans};
use rusqlite::Connection;
use std::collections::BTreeMap;
use vsdeploy_domain::{
    InstallationId, NetworkId, NetworkName, RuleError, attachment::check_names,
    manifest::ProjectDefinition, settings::InstallationSettings,
};

/// The networks `settings` join, by name. The ports must be free, the
/// networks exist and every name on them stay clear, next to the active and
/// prepared Plans of the other Installations; the inner error refuses.
pub(super) fn check(
    db: &Connection,
    installation: InstallationId,
    settings: &InstallationSettings,
    definition: &ProjectDefinition,
) -> Result<Result<BTreeMap<NetworkName, NetworkId>, RuleError>, StoreError> {
    if let Some(taken) = port_taken(db, installation, settings)? {
        return Ok(Err(taken));
    }
    let candidate = settings.membership(definition);
    let names = candidate.networks.values().flat_map(BTreeMap::keys);
    let networks = match network::named(db, names)? {
        Ok(networks) if !networks.is_empty() => networks,
        none_or_refused => return Ok(none_or_refused),
    };
    let others = plans::neighbours(db, installation)?;
    Ok(check_names(&candidate, &others).map(|()| networks))
}

/// Why these ports cannot be published: the active or prepared Plan of another
/// Installation of the Store has one that conflicts.
fn port_taken(
    db: &Connection,
    installation: InstallationId,
    settings: &InstallationSettings,
) -> Result<Option<RuleError>, StoreError> {
    let own: Vec<_> = settings
        .ports()
        .values()
        .flat_map(BTreeMap::values)
        .collect();
    let mut others = plans::bindings_of_others(db, installation)?.into_iter();
    Ok(others
        .find(|other| own.iter().any(|own| own.conflicts_with(&other.binding)))
        .map(|other| {
            let plans::OthersBinding {
                by,
                project,
                id,
                binding,
                installed,
            } = other;
            if installed {
                RuleError::PortTaken {
                    binding,
                    by,
                    project,
                }
            } else {
                RuleError::PortKept {
                    binding,
                    by,
                    project,
                    id,
                }
            }
        }))
}
