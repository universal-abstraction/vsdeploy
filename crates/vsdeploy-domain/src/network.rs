//! A named network of the Store, which services of different Installations
//! join. The Store owns it: no Installation creates or removes it, and
//! removing an Installation leaves it. Its name never changes, because the
//! settings of its members name it.
use crate::{
    attachment::Named,
    id::{InstallationId, NetworkId, OperationId},
    installation::Lifecycle,
    rule::RuleError,
    value::{InstallationName, LogicalName, NetworkName, ProjectName, Timestamp},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A service whose Installation's active or prepared Plan joins a network,
/// whether it runs or not: what keeps the network from being removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkMember {
    pub project: ProjectName,
    pub installation: InstallationId,
    pub installation_name: InstallationName,
    pub service: LogicalName,
    /// What other members call it.
    pub aliases: BTreeSet<LogicalName>,
    /// It joins, or has these aliases, only after the Promote of a prepared
    /// Plan.
    pub prepared: bool,
}
impl From<NetworkMember> for Named {
    fn from(member: NetworkMember) -> Self {
        Self {
            service: member.service,
            of: Some((member.installation_name, member.project)),
            network: None,
        }
    }
}

/// The persisted form of a [`Network`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkRecord {
    pub id: NetworkId,
    pub name: NetworkName,
    pub lifecycle: Lifecycle,
    pub created_by: OperationId,
    pub updated_by: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network(NetworkRecord);
impl Network {
    pub fn create(id: NetworkId, name: NetworkName, operation: OperationId) -> Self {
        Self(NetworkRecord {
            id,
            name,
            lifecycle: Lifecycle::Active,
            created_by: operation,
            updated_by: operation,
        })
    }
    /// Load a stored network; every record is a reachable state.
    pub fn restore(record: NetworkRecord) -> Self {
        Self(record)
    }
    pub fn to_record(&self) -> NetworkRecord {
        self.0.clone()
    }
    pub fn id(&self) -> NetworkId {
        self.0.id
    }
    pub fn name(&self) -> &NetworkName {
        &self.0.name
    }
    pub fn lifecycle(&self) -> &Lifecycle {
        &self.0.lifecycle
    }
    pub fn created_by(&self) -> OperationId {
        self.0.created_by
    }
    pub fn updated_by(&self) -> OperationId {
        self.0.updated_by
    }

    /// A service can join only a network that stays.
    pub fn ensure_active(&self) -> Result<(), RuleError> {
        let name = || self.0.name.clone();
        match self.0.lifecycle {
            Lifecycle::Active => Ok(()),
            Lifecycle::Deleting { .. } => Err(RuleError::NetworkDeleting(name())),
            Lifecycle::Removed { .. } => Err(RuleError::NetworkRemoved(name())),
        }
    }

    /// Start removal, or continue one that did not finish; `members` are the
    /// services whose active or prepared Plan has it, running or not.
    pub fn begin_removal(
        &mut self,
        members: Vec<Named>,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        if !members.is_empty() {
            return Err(RuleError::NetworkInUse {
                network: self.0.name.clone(),
                members,
            });
        }
        match self.0.lifecycle {
            Lifecycle::Active | Lifecycle::Deleting { .. } => {
                self.0.lifecycle = Lifecycle::Deleting { operation };
                self.0.updated_by = operation;
                Ok(())
            }
            Lifecycle::Removed { .. } => Err(RuleError::NetworkRemoved(self.0.name.clone())),
        }
    }

    /// Finish the removal `operation` began; its name is free again.
    pub fn complete_removal(
        &mut self,
        at: Timestamp,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        if self.0.lifecycle != (Lifecycle::Deleting { operation }) {
            return Err(RuleError::NetworkNotDeleting(self.0.name.clone()));
        }
        self.0.lifecycle = Lifecycle::Removed { at };
        self.0.updated_by = operation;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::at;

    fn network() -> Network {
        Network::create(
            NetworkId::generate(),
            "edge".parse().unwrap(),
            OperationId::generate(),
        )
    }

    #[test]
    fn a_removal_is_completed_by_the_operation_that_took_it_over() {
        let (first, second) = (OperationId::generate(), OperationId::generate());
        let mut network = network();
        assert!(network.complete_removal(at(1), first).is_err());
        network.begin_removal(Vec::new(), first).unwrap();
        network.begin_removal(Vec::new(), second).unwrap();
        assert_eq!(
            network.complete_removal(at(2), first),
            Err(RuleError::NetworkNotDeleting("edge".parse().unwrap()))
        );
        network.complete_removal(at(3), second).unwrap();
        assert_eq!(network.lifecycle(), &Lifecycle::Removed { at: at(3) });
        assert_eq!(
            network.begin_removal(Vec::new(), second),
            Err(RuleError::NetworkRemoved("edge".parse().unwrap()))
        );
    }
}
