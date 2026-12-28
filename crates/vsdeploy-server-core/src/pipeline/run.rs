//! A worker runs one accepted operation to its outcome (D5). It holds the
//! operation's workspace lock throughout, refuses to run an operation accepted
//! by another server version, and turns every way a handler can stop into
//! exactly one stored outcome.
use super::{Missing, Pipeline, PipelineError, StepError, WorkspaceLock, steps::load};
use crate::{
    operations,
    store::{StoreError, Tx, installations, operations as journal, payloads},
};
use vsdeploy_backend::{Artifacts, Definitions, Lifecycle, Plans, Quiescence, Resources, Work};
use vsdeploy_domain::{
    OperationId, Reason, RuleError, Timestamp,
    installation::Attention,
    operation::{Operation, OperationState, Phase},
};

/// The backend capabilities and the `Work` of one run.
pub struct Ports<'a> {
    pub artifacts: &'a dyn Artifacts,
    pub definitions: &'a dyn Definitions,
    /// Ends what a run that stopped early left at work.
    pub quiescence: &'a dyn Quiescence,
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
            // Taking the lock made the workspace again.
            payloads::remove_workspace(self.store.root(), id)?;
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
            let settled = ports.quiescence.settle(id, ports.work);
            settled.map_err(PipelineError::Unsettled)?;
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
        if operation.cancel_request().is_some() {
            return self.settle(id, &StepError::Cancelled, ports.work);
        }
        let Err(error) = operations::dispatch(self, operation, ports) else {
            return Ok(());
        };
        // A refusal started nothing. After anything else the outcome waits
        // until nothing of the operation runs; if that fails, the outcome is
        // stored all the same, and the workspace that stays makes the next
        // recovery try again.
        let settled = match error {
            StepError::Refused(_) | StepError::Rule(_) => Ok(()),
            StepError::Cancelled
            | StepError::Failed(_)
            | StepError::Shown(..)
            | StepError::Store(_) => ports.quiescence.settle(id, ports.work),
        };
        self.settle(id, &error, ports.work)?;
        settled.map_err(PipelineError::Unsettled)
    }

    /// Store the outcome of a handler that stopped: unknown after a failed
    /// commit (invariant 9), failed otherwise.
    fn settle(
        &mut self,
        id: OperationId,
        error: &StepError,
        work: &mut dyn Work,
    ) -> Result<(), PipelineError> {
        work.note(&format!("operation stopped: {error}"));
        self.end(id, |operation, now| match error {
            StepError::Store(StoreError::OutcomeUnknown(_)) => operation.mark_unknown(now),
            StepError::Cancelled
            | StepError::Refused(_)
            | StepError::Rule(_)
            | StepError::Failed(_)
            | StepError::Shown(..)
            | StepError::Store(_) => {
                let reason = match (error, operation.cancel_request()) {
                    (StepError::Cancelled, Some(cancel)) => {
                        format!("cancelled by operation {}", cancel.by)
                    }
                    _ => error.to_string(),
                };
                operation.fail(
                    Reason::lossy(&reason),
                    error.remedy(),
                    error.symptoms(),
                    now,
                )
            }
        })
    }

    /// Fail an accepted operation whose worker could not be started, and
    /// remove its workspace; the caller holds its lock. It needs no log: that
    /// one cannot be opened is a reason too.
    pub fn fail_unlaunched(&mut self, id: OperationId, reason: &str) -> Result<(), PipelineError> {
        self.end(id, |operation, now| {
            operation.fail(Reason::lossy(reason), None, Vec::new(), now)
        })?;
        payloads::remove_workspace(self.store.root(), id)?;
        Ok(())
    }

    /// Mark an unfinished operation interrupted.
    pub(super) fn interrupt(&mut self, id: OperationId) -> Result<(), PipelineError> {
        self.end(id, Operation::interrupt)
    }

    /// Store an outcome other than success, and in the same transaction what
    /// it means for the Installation ([`explain`]). An operation that already
    /// has an outcome keeps it: another process may have finished it, and a
    /// commit reported as failed may be durable.
    fn end(
        &mut self,
        id: OperationId,
        outcome: impl FnOnce(&mut Operation, Timestamp) -> Result<(), RuleError>,
    ) -> Result<(), PipelineError> {
        let now = self.clock.now();
        let store = self.store.info().id;
        let mut tx = self.store.write()?;
        let mut operation = load(&tx, store, id)?;
        if operation.is_finished() {
            return Ok(());
        }
        outcome(&mut operation, now)?;
        explain(&mut tx, &operation)?;
        journal::save_state(&mut tx, &operation)?;
        tx.commit()?;
        Ok(())
    }
}

/// Say in the attention a Promote set when it began in which phase it ended
/// and why.
fn explain(tx: &mut Tx<'_>, operation: &Operation) -> Result<(), StoreError> {
    let because =
        |phase: &Phase, reason: &str| Attention::new(operation.id(), *phase, Reason::lossy(reason));
    let attention = match operation.state() {
        OperationState::Failed {
            phase: Some(phase),
            error,
            symptoms,
            ..
        } => Attention::new(operation.id(), *phase, error.clone()).with_symptoms(symptoms.clone()),
        OperationState::Interrupted { phase: Some(phase) } => {
            because(phase, "the server stopped while it ran")
        }
        OperationState::Unknown { phase: Some(phase) } => because(phase, "its outcome is unknown"),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Failed { phase: None, .. }
        | OperationState::Interrupted { phase: None }
        | OperationState::Unknown { phase: None } => return Ok(()),
    };
    let Some(id) = operation.scope().installation_id() else {
        return Ok(());
    };
    let found = match installations::get(tx, id) {
        // An Installation that cannot be read must not keep its operation
        // from an outcome.
        Err(StoreError::Record { .. }) => return Ok(()),
        found => found?,
    };
    if let Some(mut installation) = found
        && installation.explain_attention(attention)
    {
        installations::update(tx, &installation)?;
    }
    Ok(())
}
