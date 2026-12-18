//! Recovery of operations whose worker is gone (D5, invariant 10): an
//! unfinished operation whose workspace lock is free and whose launcher sees
//! nothing running is interrupted, never resumed. Sessions and workers run it
//! when they start; it is safe to run in several processes at once.
use super::{Pipeline, PipelineError, WorkFor, WorkspaceLock};
use crate::store::{operations as journal, payloads};
use vsdeploy_backend::Launcher;
use vsdeploy_domain::OperationId;

impl Pipeline<'_> {
    /// Interrupt every abandoned operation; returns their IDs. What the
    /// launcher runs is logged to each operation's own log (`work_for`).
    pub fn recover(
        &mut self,
        launcher: &dyn Launcher,
        work_for: WorkFor<'_>,
    ) -> Result<Vec<OperationId>, PipelineError> {
        let unfinished = journal::unfinished(&*self.store.read()?, self.store.info().id)?;
        let mut interrupted = Vec::new();
        for operation in unfinished {
            let id = operation.id();
            let Some(lock) = WorkspaceLock::try_acquire(self.store.root(), id)? else {
                continue;
            };
            let mut work = work_for(id)?;
            let running = launcher
                .running(id, work.as_mut())
                .map_err(PipelineError::Launcher)?;
            if running {
                continue;
            }
            self.interrupt(id)?;
            payloads::remove_workspace(self.store.root(), id)?;
            drop(lock);
            interrupted.push(id);
        }
        Ok(interrupted)
    }
}
