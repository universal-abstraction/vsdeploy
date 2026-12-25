//! Handlers of the Store's networks: create and remove.
use crate::{
    pipeline::{StepError, Steps},
    store::{StoreError, networks, operations},
};
use rusqlite::Connection;
use vsdeploy_domain::{
    NetworkId, OperationId, RuleError,
    installation::Lifecycle,
    network::Network,
    operation::{
        RemovalPhase, RemovedNetwork,
        command::{NetworkCreate, NetworkRemove},
    },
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

/// Remove a network: `Deleting` is recorded first, then the network is
/// `Removed` and its name is free. Repeating the removal finishes an
/// interrupted one (invariant 7).
pub(super) fn remove(
    command: &NetworkRemove,
    mut steps: Steps<'_, '_, NetworkRemove>,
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
        network.begin_removal(by)?;
        networks::update(tx, &network)?;
        Ok(())
    })?;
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
