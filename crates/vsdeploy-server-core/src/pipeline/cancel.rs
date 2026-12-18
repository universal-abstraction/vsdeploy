//! The cancel signal a worker's running commands look at: the cancel request
//! a Cancel recorded on the operation, read through a connection of its own.
use crate::{
    process::CancelSignal,
    store::{Store, StoreError, StoresDir, operations as journal},
};
use vsdeploy_domain::{OperationId, StoreName};

pub struct StoredCancel {
    store: Store,
    operation: OperationId,
}
impl StoredCancel {
    pub fn open(
        stores: &StoresDir,
        name: &StoreName,
        operation: OperationId,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            store: Store::open(stores, name)?,
            operation,
        })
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
