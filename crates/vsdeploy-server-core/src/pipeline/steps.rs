//! What a handler of command `C` may do with its operation: enter `C`'s
//! phases and record `C`'s output together with its Store effects. Each step
//! is one transaction that reloads the operation, so a cancel request written
//! by another process is seen, and an outcome is never overwritten.
use super::Pipeline;
use crate::store::{Snapshot, StoreError, Tx, operations};
use std::marker::PhantomData;
use vsdeploy_backend::BackendError;
use vsdeploy_domain::{
    Notice, OperationId, Remedy, RuleError, Symptom,
    operation::{Command, Operation},
};

/// Why a handler stopped before its outcome.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StepError {
    /// A cancel request stopped it; the outcome names who asked.
    #[error("cancelled")]
    Cancelled,
    /// A rule refuses the operation; nothing changed.
    #[error("{0}")]
    Refused(String),
    /// A rule of the domain refuses it; nothing changed.
    #[error(transparent)]
    Rule(#[from] RuleError),
    /// A native step failed; details are in the operation log.
    #[error("{0}")]
    Failed(String),
    /// The application did not start or become ready, or an image was not
    /// built: the reason, and what was seen.
    #[error("{0}")]
    Shown(String, Vec<Symptom>),
    #[error(transparent)]
    Store(#[from] StoreError),
}
impl StepError {
    /// What a person can do about it.
    pub(crate) fn remedy(&self) -> Option<Remedy> {
        match self {
            Self::Rule(rule) | Self::Store(StoreError::Rule(rule)) => rule.remedy(),
            Self::Cancelled
            | Self::Refused(_)
            | Self::Failed(_)
            | Self::Shown(..)
            | Self::Store(_) => None,
        }
    }

    /// What was seen of the services or the artifact it stopped at.
    pub(crate) fn symptoms(&self) -> Vec<Symptom> {
        match self {
            Self::Shown(_, symptoms) => symptoms.clone(),
            Self::Cancelled
            | Self::Refused(_)
            | Self::Rule(_)
            | Self::Failed(_)
            | Self::Store(_) => Vec::new(),
        }
    }
}
impl From<BackendError> for StepError {
    fn from(error: BackendError) -> Self {
        match error {
            BackendError::Refused { reason } => Self::Refused(reason),
            BackendError::Failed { .. } => Self::Failed(format!("{error}; see the operation log")),
            BackendError::NotReady { reason, symptoms }
            | BackendError::NotBuilt { reason, symptoms } => Self::Shown(reason, symptoms),
            BackendError::Cancelled => Self::Cancelled,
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

    /// Stop here if a cancel was requested, for a command that repeats a step
    /// within one phase.
    pub(crate) fn stop_if_cancelled(&self) -> Result<(), StepError> {
        let operation = self.read(|db| load(db, self.pipeline.store.info().id, self.operation))?;
        if operation.cancel_request().is_some() {
            return Err(StepError::Cancelled);
        }
        Ok(())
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

    /// Keep what the operation came across that is no failure; a cancel
    /// request does not stop it, as with [`Self::progress`].
    pub(crate) fn notice(&mut self, notices: Vec<Notice>) -> Result<(), StepError> {
        if notices.is_empty() {
            return Ok(());
        }
        self.transition(false, |operation| operation.notice(notices))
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
        if operation.cancel_request().is_some() {
            return Err(StepError::Cancelled);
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
        if stop_on_cancel && operation.cancel_request().is_some() {
            return Err(StepError::Cancelled);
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
