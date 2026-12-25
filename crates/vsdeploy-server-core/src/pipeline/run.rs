//! A worker runs one accepted operation to its outcome (D5). It holds the
//! operation's workspace lock throughout, refuses to run an operation accepted
//! by another server version, and turns every way a handler can stop into
//! exactly one stored outcome.
use super::{Missing, Pipeline, PipelineError, StepError, WorkspaceLock, steps::load};
use crate::{
    operations,
    store::{StoreError, operations as journal, payloads},
};
use vsdeploy_backend::{Artifacts, Definitions, Lifecycle, Plans, Resources, Work};
use vsdeploy_domain::{
    OperationId, Reason,
    operation::{Operation, OperationState},
};

/// The backend capabilities and the `Work` of one run.
pub struct Ports<'a> {
    pub artifacts: &'a dyn Artifacts,
    pub definitions: &'a dyn Definitions,
    /// The deploy capabilities (B8); `None` for a backend without them, whose
    /// deploy commands are refused before any effect (B1).
    pub deploy: Option<Deploy<'a>>,
    pub work: &'a mut dyn Work,
}

/// The capabilities the deploy family runs on.
#[derive(Clone, Copy)]
pub struct Deploy<'a> {
    pub plans: &'a dyn Plans,
    pub resources: &'a dyn Resources,
    pub lifecycle: &'a dyn Lifecycle,
}

/// How a run ended for the caller.
#[derive(Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// The operation now has this outcome.
    Finished(OperationState),
    /// It had an outcome before this run started; nothing was done.
    AlreadyFinished(OperationState),
}

impl Pipeline<'_> {
    /// Run operation `id`: the body of `vsd-server worker`.
    pub fn run(
        &mut self,
        id: OperationId,
        ports: &mut Ports<'_>,
    ) -> Result<RunOutcome, PipelineError> {
        let lock = WorkspaceLock::acquire(self.store.root(), id)?;
        let operation = journal::get(&*self.store.read()?, self.store.info().id, id)?
            .ok_or(PipelineError::NotFound(Missing::Operation(id)))?;
        if operation.is_finished() {
            drop(lock);
            return Ok(RunOutcome::AlreadyFinished(operation.state().clone()));
        }
        self.run_unfinished(&operation, ports)?;
        payloads::remove_workspace(self.store.root(), id)?;
        drop(lock);
        let finished = load(&*self.store.read()?, self.store.info().id, id)?;
        Ok(RunOutcome::Finished(finished.state().clone()))
    }

    fn run_unfinished(
        &mut self,
        operation: &Operation,
        ports: &mut Ports<'_>,
    ) -> Result<(), PipelineError> {
        let id = operation.id();
        if !matches!(operation.state(), OperationState::Accepted) {
            ports
                .work
                .note("the previous worker of this operation stopped before its outcome");
            return self.interrupt(id);
        }
        if operation.server_version() != &self.version {
            let refused = StepError::Refused(format!(
                "accepted by vsd-server {}, this worker is {}; nothing was run, run the command again",
                operation.server_version(),
                self.version
            ));
            return self.settle(id, &refused, ports.work);
        }
        if let Some(cancel) = operation.cancel_request() {
            return self.settle(id, &StepError::Cancelled(cancel.by), ports.work);
        }
        match operations::dispatch(self, operation, ports) {
            Ok(()) => Ok(()),
            Err(error) => self.settle(id, &error, ports.work),
        }
    }

    /// Store the outcome of a handler that stopped: unknown after a failed
    /// commit (invariant 9), failed otherwise. An operation that already has
    /// an outcome keeps it: a commit reported as failed may be durable.
    fn settle(
        &mut self,
        id: OperationId,
        error: &StepError,
        work: &mut dyn Work,
    ) -> Result<(), PipelineError> {
        work.note(&format!("operation stopped: {error}"));
        let now = self.clock.now();
        let store = self.store.info().id;
        let mut tx = self.store.write()?;
        let mut operation = load(&tx, store, id)?;
        if operation.is_finished() {
            return Ok(());
        }
        match error {
            StepError::Store(StoreError::OutcomeUnknown(_)) => operation.mark_unknown(now)?,
            StepError::Cancelled(_)
            | StepError::Refused(_)
            | StepError::Failed(_)
            | StepError::Store(_) => operation.fail(Reason::lossy(&error.to_string()), now)?,
        }
        journal::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }

    /// Fail an accepted operation whose worker could not be started.
    pub fn fail_unlaunched(
        &mut self,
        id: OperationId,
        reason: &str,
        work: &mut dyn Work,
    ) -> Result<(), PipelineError> {
        self.settle(id, &StepError::Failed(reason.to_owned()), work)
    }

    /// Mark an unfinished operation interrupted; one finished meanwhile keeps
    /// its outcome. An interrupted Promote also sets the Installation's
    /// attention.
    pub(super) fn interrupt(&mut self, id: OperationId) -> Result<(), PipelineError> {
        let now = self.clock.now();
        let store = self.store.info().id;
        let mut tx = self.store.write()?;
        let mut operation = load(&tx, store, id)?;
        if operation.is_finished() {
            return Ok(());
        }
        let _attention = operation.interrupt(now)?;
        journal::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }
}
