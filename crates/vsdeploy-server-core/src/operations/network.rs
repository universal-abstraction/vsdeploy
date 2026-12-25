//! Handlers of the Store's networks: create and remove.
use crate::{
    pipeline::{Ports, StepError, Steps},
    store::{StoreError, networks, operations},
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use vsdeploy_domain::{
    NetworkId, NetworkName, OperationId, RuleError,
    attachment::Named,
    installation::Lifecycle,
    network::Network,
    operation::{
        RemovalPhase, RemovedNetwork,
        command::{NetworkCreate, NetworkRemove},
    },
    settings::InstallationSettings,
};

/// Create a network under a name no other network of the Store has (the
/// unique index backs the check). It is a record only: the host's network is
/// made when the first member starts.
pub(super) fn create(
    command: &NetworkCreate,
    steps: Steps<'_, '_, NetworkCreate>,
) -> Result<(), StepError> {
    let id = NetworkId::generate();
    let by = steps.operation();
    steps.record(|tx| {
        if networks::by_name(tx, &command.name)?.is_some() {
            return Err(RuleError::NetworkNameTaken(command.name.clone()).into());
        }
        networks::insert(tx, &Network::create(id, command.name.clone(), by))?;
        Ok(id)
    })
}

/// The networks these settings name, which must exist; the inner error
/// refuses one that does not or is being removed.
pub(super) fn named(
    db: &Connection,
    settings: &InstallationSettings,
) -> Result<Result<BTreeMap<NetworkName, NetworkId>, RuleError>, StoreError> {
    let mut found = BTreeMap::new();
    for name in settings.network_names() {
        let Some(network) = networks::by_name(db, name)? else {
            return Ok(Err(RuleError::NetworkMissing(name.clone())));
        };
        if let Err(error) = network.ensure_active() {
            return Ok(Err(error));
        }
        found.insert(name.clone(), network.id());
    }
    Ok(Ok(found))
}

/// Remove a network no active or prepared Plan has: `Deleting` is recorded
/// first, so that no Plan takes it any more, then the host's network goes,
/// then the network is `Removed` and its name is free. Repeating the removal finishes an
/// interrupted one (invariant 7).
pub(super) fn remove(
    command: &NetworkRemove,
    mut steps: Steps<'_, '_, NetworkRemove>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = command.network;
    let by = steps.operation();
    steps.enter_with(RemovalPhase::RemovingNetwork, |tx| {
        let mut network = load(tx, id)?;
        if let Some(other) = removing(tx, &network)? {
            return Err(StepError::Refused(format!(
                "operation {other} is removing network {}",
                network.name()
            )));
        }
        let members = networks::members(tx, id)?;
        network.begin_removal(members.into_iter().map(named_member).collect(), by)?;
        networks::update(tx, &network)?;
        Ok(())
    })?;
    // A backend without deploy capabilities never made one.
    if let Some(deploy) = ports.deploy {
        deploy.lifecycle.remove_network(id, ports.work)?;
    }
    let now = steps.now();
    steps.record(|tx| {
        let mut network = load(tx, id)?;
        network.complete_removal(now, by)?;
        networks::update(tx, &network)?;
        Ok(RemovedNetwork {
            network: id,
            name: network.name().clone(),
        })
    })
}

fn named_member(member: vsdeploy_protocol::NetworkMember) -> Named {
    Named {
        service: member.service,
        of: Some((member.installation_name, member.project)),
        network: None,
    }
}

/// The unfinished operation that removes the network, if one does. The Store
/// lets one operation of an Installation run at a time; a network has no such
/// index, because only its removal takes time.
fn removing(db: &Connection, network: &Network) -> Result<Option<OperationId>, StoreError> {
    match network.lifecycle() {
        Lifecycle::Deleting { operation } => {
            let unfinished = operations::unfinished_ids(db)?.contains(operation);
            Ok(unfinished.then_some(*operation))
        }
        Lifecycle::Active | Lifecycle::Removed { .. } => Ok(None),
    }
}

fn load(db: &Connection, id: NetworkId) -> Result<Network, StoreError> {
    networks::get(db, id)?.ok_or_else(|| StoreError::Record {
        record: "network",
        reason: format!("network {id} disappeared"),
    })
}

#[cfg(test)]
#[path = "network_tests.rs"]
mod tests;
