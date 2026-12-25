//! The write transaction: one per mutation step (invariant 4). Repositories
//! register what they write; the transaction appends the change records itself
//! when it commits, so no handler can forget or misorder them
//! (docs/contracts/store.md, "Changes").
use super::{StoreError, encoding, schema};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::ops::Deref;
use vsdeploy_domain::{OperationId, ProjectId, StoreId};
use vsdeploy_protocol::ChangedObject;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Change {
    /// `None` for an object of the Store itself.
    project: Option<ProjectId>,
    object: ChangedObject,
    operation: OperationId,
}

/// A write transaction; dropped without [`Tx::commit`] it rolls back.
pub(crate) struct Tx<'a> {
    inner: Transaction<'a>,
    store: StoreId,
    changes: Vec<Change>,
    #[cfg(test)]
    faults: &'a mut super::testing::Faults,
}
impl<'a> Tx<'a> {
    /// `BEGIN IMMEDIATE`: take the write lock now, so a transaction never
    /// fails halfway because another process wrote first. A Store that a
    /// newer server migrated while this process had it open is refused.
    pub(super) fn begin(
        db: &'a mut Connection,
        store: StoreId,
        #[cfg(test)] faults: &'a mut super::testing::Faults,
    ) -> Result<Self, StoreError> {
        let inner = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        schema::current(&inner)?;
        Ok(Self {
            inner,
            store,
            changes: Vec::new(),
            #[cfg(test)]
            faults,
        })
    }

    pub(crate) fn store_id(&self) -> StoreId {
        self.store
    }

    /// Record that this transaction wrote `object` on behalf of `operation`.
    /// The same object is recorded once per transaction.
    pub(crate) fn changed(
        &mut self,
        project: impl Into<Option<ProjectId>>,
        object: ChangedObject,
        operation: OperationId,
    ) {
        let change = Change {
            project: project.into(),
            object,
            operation,
        };
        if !self.changes.contains(&change) {
            self.changes.push(change);
        }
    }

    /// Append the change records (domain objects first, operations last, so a
    /// client that sees an operation's new state also sees what it wrote) and
    /// commit. A failure of `COMMIT` itself leaves the outcome unknown
    /// (invariant 9); any earlier failure rolls back.
    pub(crate) fn commit(self) -> Result<(), StoreError> {
        let (operations, objects): (Vec<Change>, Vec<Change>) = self
            .changes
            .iter()
            .partition(|change| matches!(change.object, ChangedObject::Operation(_)));
        let mut insert = self.inner.prepare_cached(
            "INSERT INTO changes (project_id, object, operation_id) VALUES (?1, ?2, ?3)",
        )?;
        for change in objects.iter().chain(&operations) {
            insert.execute((
                change.project.map(|id| id.to_string()),
                encoding::to_json("change", &change.object)?,
                change.operation.to_string(),
            ))?;
        }
        drop(insert);
        #[cfg(test)]
        match self.faults.next_commit() {
            super::testing::Fault::None => {}
            super::testing::Fault::Fail => return Err(super::testing::injected()),
            super::testing::Fault::Unknown { durable } => {
                if durable {
                    self.inner.commit()?;
                }
                return Err(StoreError::OutcomeUnknown(super::testing::injected_error()));
            }
        }
        self.inner.commit().map_err(StoreError::OutcomeUnknown)
    }
}
impl Deref for Tx<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.inner
    }
}
