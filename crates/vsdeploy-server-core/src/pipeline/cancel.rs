//! The cancel signal a worker's running commands look at: the cancel request
//! a Cancel recorded on the operation, read through a connection of its own.
use super::{Missing, PipelineError};
use crate::{
    process::CancelSignal,
    store::{Store, StoresDir, operations as journal},
};
use vsdeploy_domain::{OperationId, StoreName};

pub struct StoredCancel {
    store: Store,
    operation: OperationId,
}
impl StoredCancel {
    /// The signal of a stored operation. A worker opens it first, so one
    /// started with an unknown ID leaves no log and no workspace behind.
    pub fn open(
        stores: &StoresDir,
        name: &StoreName,
        operation: OperationId,
    ) -> Result<Self, PipelineError> {
        let store = Store::open(stores, name)?;
        if journal::get(&*store.read()?, store.info().id, operation)?.is_none() {
            return Err(PipelineError::NotFound(Missing::Operation(operation)));
        }
        Ok(Self { store, operation })
    }
}
impl CancelSignal for StoredCancel {
    /// A Store that cannot be read raises no signal: the worker's next step
    /// reads it again and stops there if it must.
    fn requested(&self) -> bool {
        let id = self.store.info().id;
        self.store
            .read()
            .ok()
            .and_then(|db| journal::get(&db, id, self.operation).ok().flatten())
            .is_some_and(|operation| operation.cancel_request().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{Fixture, name};

    #[test]
    fn an_unknown_operation_has_no_cancel_signal_and_leaves_nothing() {
        let fixture = Fixture::new();
        let id = OperationId::generate();
        let opened = StoredCancel::open(&fixture.stores(), &name(), id);
        assert!(matches!(
            opened.err(),
            Some(PipelineError::NotFound(Missing::Operation(missing))) if missing == id
        ));
        let root = fixture.store.root();
        assert!(!root.log(id).exists() && !root.workspace(id).exists());
    }
}
