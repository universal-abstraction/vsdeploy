//! What a handler of command `C` may do with its operation: enter `C`'s
//! phases and record `C`'s output together with its Store effects. Each step
//! is one transaction that reloads the operation, so a cancel request written
//! by another process is seen, and an outcome is never overwritten.
use super::Pipeline;
use crate::store::{Snapshot, StoreError, Tx, operations};
use std::marker::PhantomData;
use vsdeploy_backend::BackendError;
use vsdeploy_domain::{
    OperationId, RuleError,
    operation::{Command, Operation},
};

/// Why a handler stopped before its outcome.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StepError {
    #[error("cancelled by operation {0}")]
    Cancelled(OperationId),
    /// A rule refuses the operation; nothing changed.
    #[error("{0}")]
    Refused(String),
    /// A native step failed; details are in the operation log.
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}
impl From<RuleError> for StepError {
    fn from(error: RuleError) -> Self {
        Self::Refused(error.to_string())
    }
}
impl StepError {
    /// A backend error during operation `of`: a cancellation names the
    /// Cancel that asked for it when the Store has one.
    pub(crate) fn backend(error: BackendError, cancel: Option<OperationId>) -> Self {
        match error {
            BackendError::Refused { reason } => Self::Refused(reason),
            BackendError::Failed { .. } => Self::Failed(format!("{error}; see the operation log")),
            BackendError::NotReady { reason } => Self::Failed(reason),
            BackendError::Cancelled => {
                cancel.map_or_else(|| Self::Failed("cancelled".to_owned()), Self::Cancelled)
            }
        }
    }
}

/// The steps of one running operation of command `C`.
pub(crate) struct Steps<'p, 'a, C> {
    pipeline: &'p mut Pipeline<'a>,
    operation: OperationId,
    command: PhantomData<C>,
}
impl<'p, 'a, C: Command> Steps<'p, 'a, C> {
    pub(crate) fn new(pipeline: &'p mut Pipeline<'a>, operation: OperationId) -> Self {
        Self {
            pipeline,
            operation,
            command: PhantomData,
        }
    }

    pub(crate) fn operation(&self) -> OperationId {
        self.operation
    }

    /// The Store's directory layout, for payloads and the workspace.
    pub(crate) fn root(&self) -> &crate::store::StoreRoot {
        self.pipeline.store.root()
    }

    /// The private workspace of this operation; it exists while the worker
    /// holds its lock and is removed after the outcome.
    pub(crate) fn workspace(&self) -> std::path::PathBuf {
        self.pipeline.store.root().workspace(self.operation)
    }

    pub(crate) fn now(&self) -> vsdeploy_domain::Timestamp {
        self.pipeline.clock.now()
    }

    /// The Store's key of names that must not reveal their content.
    pub(crate) fn key(&self) -> vsdeploy_domain::StoreKey {
        self.pipeline.store.key()
    }

    /// Read the Store as it is now.
    pub(crate) fn read<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StepError> {
        let snapshot = self.pipeline.store.read()?;
        Ok(read(&snapshot)?)
    }

    /// The phase the operation is in now, if it entered one.
    pub(crate) fn phase(&self) -> Result<Option<vsdeploy_domain::operation::Phase>, StepError> {
        let operation = self.read(|db| load(db, self.pipeline.store.info().id, self.operation))?;
        Ok(match operation.state() {
            vsdeploy_domain::operation::OperationState::Running { phase } => Some(*phase),
            vsdeploy_domain::operation::OperationState::Accepted
            | vsdeploy_domain::operation::OperationState::Succeeded { .. }
            | vsdeploy_domain::operation::OperationState::Failed { .. }
            | vsdeploy_domain::operation::OperationState::Interrupted { .. }
            | vsdeploy_domain::operation::OperationState::Unknown { .. } => None,
        })
    }

    /// The Cancel that asked to stop this operation, if any.
    pub(crate) fn cancel_requested(&self) -> Result<Option<OperationId>, StepError> {
        let operation = self.read(|db| load(db, self.pipeline.store.info().id, self.operation))?;
        Ok(operation.cancel_request().map(|cancel| cancel.by))
    }

    /// Enter a phase: a commit point, and the place a cancel request stops
    /// the operation.
    pub(crate) fn enter(&mut self, phase: C::Phase) -> Result<(), StepError> {
        self.transition(true, |operation| operation.running::<C>()?.enter(phase))
    }

    /// Enter a phase and write Store effects in the same transaction: a
    /// durable intent (such as `Deleting`) recorded before the native step
    /// it announces (invariant 6).
    pub(crate) fn enter_with(
        &mut self,
        phase: C::Phase,
        effects: impl FnOnce(&mut Tx<'_>) -> Result<(), StepError>,
    ) -> Result<(), StepError> {
        self.commit_step(Some(phase), effects)
    }

    /// Write what the operation learned while it runs, such as a check's
    /// run (D40), in a transaction of its own; a cancel request does not stop
    /// it, so what ran is kept.
    pub(crate) fn progress(
        &mut self,
        effects: impl FnOnce(&mut Tx<'_>) -> Result<(), StepError>,
    ) -> Result<(), StepError> {
        let store = self.pipeline.store.info().id;
        let mut tx = self.pipeline.store.write()?;
        let operation = load(&tx, store, self.operation)?;
        if operation.finished_at().is_some() {
            return Err(StepError::Failed(format!(
                "operation {} already finished",
                self.operation
            )));
        }
        effects(&mut tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Write Store effects as a commit point of their own, for a command
    /// without phases; a cancel request stops the operation before them.
    pub(crate) fn intend(
        &mut self,
        effects: impl FnOnce(&mut Tx<'_>) -> Result<(), StepError>,
    ) -> Result<(), StepError> {
        self.commit_step(None, effects)
    }

    fn commit_step(
        &mut self,
        phase: Option<C::Phase>,
        effects: impl FnOnce(&mut Tx<'_>) -> Result<(), StepError>,
    ) -> Result<(), StepError> {
        let store = self.pipeline.store.info().id;
        let mut tx = self.pipeline.store.write()?;
        let mut operation = load(&tx, store, self.operation)?;
        if let Some(cancel) = operation.cancel_request() {
            return Err(StepError::Cancelled(cancel.by));
        }
        if let Some(phase) = phase {
            operation.running::<C>()?.enter(phase)?;
        }
        effects(&mut tx)?;
        operations::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }

    /// Enter `Recording`, then write the Store effects and the output in one
    /// transaction (invariant 4). A cancel request after the native effects
    /// no longer stops the operation: what was done is recorded.
    pub(crate) fn record(
        mut self,
        effects: impl FnOnce(&mut Tx<'_>) -> Result<C::Output, StepError>,
    ) -> Result<(), StepError> {
        self.transition(false, |operation| operation.running::<C>()?.record())?;
        let now = self.pipeline.clock.now();
        let store = self.pipeline.store.info().id;
        let mut tx = self.pipeline.store.write()?;
        let mut operation = load(&tx, store, self.operation)?;
        let output = effects(&mut tx)?;
        operation.running::<C>()?.succeed(output, now)?;
        operations::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }

    fn transition(
        &mut self,
        stop_on_cancel: bool,
        change: impl FnOnce(&mut Operation) -> Result<(), RuleError>,
    ) -> Result<(), StepError> {
        let store = self.pipeline.store.info().id;
        let mut tx = self.pipeline.store.write()?;
        let mut operation = load(&tx, store, self.operation)?;
        if let Some(cancel) = operation.cancel_request().filter(|_| stop_on_cancel) {
            return Err(StepError::Cancelled(cancel.by));
        }
        change(&mut operation)?;
        operations::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn load(
    db: &rusqlite::Connection,
    store: vsdeploy_domain::StoreId,
    id: OperationId,
) -> Result<Operation, StoreError> {
    operations::get(db, store, id)?.ok_or_else(|| StoreError::Record {
        record: "operation",
        reason: format!("operation {id} disappeared"),
    })
}
